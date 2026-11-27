use std::fmt::Write;

use argon2::Argon2;
use fastwa_core::domain::SessionName;
use fastwa_core::port::Redacted;
use rusqlite::OptionalExtension;
use subtle::ConstantTimeEq;
use tokio::task::spawn_blocking;

use crate::crypto::random;
use crate::{Error, Store};

pub const ADMIN_SCOPE: &str = "*";
const ADMIN_ID: &str = "admin";
const TOKEN_PREFIX: &str = "fwk_";
const ID_BYTES: usize = 8;
const SECRET_BYTES: usize = 32;
const SALT_BYTES: usize = 16;
const HASH_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyInfo {
    pub id: String,
    pub scopes: Vec<String>,
    pub sessions: Vec<SessionName>,
}

type KeyColumns = (Vec<u8>, Vec<u8>, String, String);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn split_token(token: &str) -> Option<(&str, &str)> {
    let (id, secret) = token.strip_prefix(TOKEN_PREFIX)?.split_once('.')?;
    let is_hex = |text: &str, bytes: usize| {
        text.len() == bytes * 2 && text.bytes().all(|b| b.is_ascii_hexdigit())
    };
    (is_hex(id, ID_BYTES) && is_hex(secret, SECRET_BYTES)).then_some((id, secret))
}

fn argon2_hash(secret: &str, salt: &[u8]) -> Result<[u8; HASH_BYTES], Error> {
    let mut hash = [0_u8; HASH_BYTES];
    Argon2::default()
        .hash_password_into(secret.as_bytes(), salt, &mut hash)
        .map_err(|_| Error::CryptoFailed)?;
    Ok(hash)
}

async fn hash_off_thread(secret: String, salt: Vec<u8>) -> Result<[u8; HASH_BYTES], Error> {
    spawn_blocking(move || argon2_hash(&secret, &salt))
        .await
        .map_err(|_| Error::CryptoFailed)?
}

fn info_from(id: String, scopes: &str, sessions: &str) -> Result<ApiKeyInfo, Error> {
    Ok(ApiKeyInfo {
        id,
        scopes: serde_json::from_str(scopes)?,
        sessions: serde_json::from_str(sessions)?,
    })
}

impl Store {
    pub async fn create_api_key(
        &self,
        scopes: Vec<String>,
        sessions: Vec<SessionName>,
    ) -> Result<(ApiKeyInfo, Redacted), Error> {
        let id = hex(&random::<ID_BYTES>()?);
        let secret = hex(&random::<SECRET_BYTES>()?);
        let salt = random::<SALT_BYTES>()?;
        let hash = hash_off_thread(secret.clone(), salt.to_vec()).await?;
        let scopes_json = serde_json::to_string(&scopes)?;
        let sessions_json = serde_json::to_string(&sessions)?;
        let row_id = id.clone();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys (id, salt, hash, scopes, sessions) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                (
                    row_id,
                    salt.as_slice(),
                    hash.as_slice(),
                    scopes_json,
                    sessions_json,
                ),
            )?;
            Ok(())
        })
        .await?;
        let token = Redacted::new(format!("{TOKEN_PREFIX}{id}.{secret}"));
        let info = ApiKeyInfo {
            id,
            scopes,
            sessions,
        };
        Ok((info, token))
    }

    pub async fn bootstrap_admin_key(&self, key: &Redacted) -> Result<(), Error> {
        let salt = random::<SALT_BYTES>()?;
        let hash = hash_off_thread(key.expose().to_owned(), salt.to_vec()).await?;
        let scopes_json = serde_json::to_string(&[ADMIN_SCOPE])?;
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys (id, salt, hash, scopes, sessions) \
                 VALUES (?1, ?2, ?3, ?4, '[]') \
                 ON CONFLICT(id) DO UPDATE SET salt = excluded.salt, hash = excluded.hash, \
                 scopes = excluded.scopes, sessions = excluded.sessions",
                (ADMIN_ID, salt.as_slice(), hash.as_slice(), scopes_json),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn verify_api_key(&self, token: &str) -> Result<Option<ApiKeyInfo>, Error> {
        let (id, secret) = split_token(token).unwrap_or((ADMIN_ID, token));
        let row: Option<KeyColumns> = self
            .reader()
            .query_row(
                "SELECT salt, hash, scopes, sessions FROM api_keys WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let found = row.is_some();
        let (salt, stored, scopes, sessions) = row.unwrap_or_else(|| {
            (
                vec![0; SALT_BYTES],
                vec![0; HASH_BYTES],
                String::new(),
                String::new(),
            )
        });
        let computed = hash_off_thread(secret.to_owned(), salt).await?;
        let matches = bool::from(computed.as_slice().ct_eq(&stored));
        if found && matches {
            Ok(Some(info_from(id.to_owned(), &scopes, &sessions)?))
        } else {
            Ok(None)
        }
    }

    pub fn list_api_keys(&self) -> Result<Vec<ApiKeyInfo>, Error> {
        let rows = {
            let conn = self.reader();
            let mut statement =
                conn.prepare("SELECT id, scopes, sessions FROM api_keys ORDER BY id")?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?
        };
        rows.into_iter()
            .map(|(id, scopes, sessions)| info_from(id, &scopes, &sessions))
            .collect()
    }

    pub async fn revoke_api_key(&self, id: &str) -> Result<bool, Error> {
        let id = id.to_owned();
        self.write(move |conn| Ok(conn.execute("DELETE FROM api_keys WHERE id = ?1", [id])? > 0))
            .await
    }
}
