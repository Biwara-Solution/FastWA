use fastwa_core::domain::SessionName;
use rusqlite::OptionalExtension;
use zeroize::Zeroizing;

use crate::{Error, Store};

const KEY_COLUMN: &str = "inbound_files.key";
const TOKEN_LABEL: &str = "inbound_files.token";
const CHAT_LABEL: &str = "inbound_files.chat";

pub struct NewInboundFile<'a> {
    pub token: &'a str,
    pub session: &'a SessionName,
    pub chat: &'a str,
    pub spool_id: u64,
    pub key: &'a [u8],
    pub mimetype: &'a str,
    pub length: u64,
    pub expires_at: u64,
}

pub struct InboundFile {
    pub session: SessionName,
    pub chat_hash: Vec<u8>,
    pub spool_id: u64,
    pub key: Zeroizing<Vec<u8>>,
    pub mimetype: String,
    pub length: u64,
}

type FileColumns = (String, Vec<u8>, i64, Vec<u8>, String, i64);

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn key_row_id(spool_id: u64) -> String {
    spool_id.to_string()
}

fn chat_local_part(chat: &str) -> &str {
    match chat.split_once('@') {
        Some((local, "c.us" | "s.whatsapp.net")) => local,
        _ => chat,
    }
}

impl Store {
    pub fn inbound_chat_hash(&self, local_part: &str) -> Result<Vec<u8>, Error> {
        self.keyed_hash(CHAT_LABEL, local_part)
    }

    pub async fn put_inbound_file(&self, file: NewInboundFile<'_>) -> Result<(), Error> {
        let token_hash = self.keyed_hash(TOKEN_LABEL, file.token)?;
        let chat_hash = self.inbound_chat_hash(chat_local_part(file.chat))?;
        let sealed_key = self.seal_secret(KEY_COLUMN, &key_row_id(file.spool_id), file.key)?;
        let row = (
            token_hash,
            file.session.as_str().to_owned(),
            chat_hash,
            signed(file.spool_id),
            sealed_key,
            file.mimetype.to_owned(),
            signed(file.length),
            signed(file.expires_at),
        );
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO inbound_files (token_hash, session, chat_hash, spool_id, \
                 sealed_key, mimetype, length, expires_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                row,
            )?;
            Ok(())
        })
        .await
    }

    pub async fn inbound_file(&self, token: &str, now: u64) -> Result<Option<InboundFile>, Error> {
        let token_hash = self.keyed_hash(TOKEN_LABEL, token)?;
        let row: Option<FileColumns> = self
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "SELECT session, chat_hash, spool_id, sealed_key, mimetype, length \
                         FROM inbound_files WHERE token_hash = ?1 AND expires_at_ms > ?2",
                        (token_hash, signed(now)),
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                                row.get(5)?,
                            ))
                        },
                    )
                    .optional()?)
            })
            .await?;
        row.map(
            |(session, chat_hash, spool_id, sealed_key, mimetype, length)| {
                let spool_id = unsigned(spool_id);
                Ok(InboundFile {
                    session: SessionName::try_from(session)?,
                    chat_hash,
                    spool_id,
                    key: self.open_secret(KEY_COLUMN, &key_row_id(spool_id), &sealed_key)?,
                    mimetype,
                    length: unsigned(length),
                })
            },
        )
        .transpose()
    }

    pub fn live_inbound_file_ids(&self, now: u64) -> Result<Vec<u64>, Error> {
        let reader = self.reader();
        let mut statement =
            reader.prepare("SELECT spool_id FROM inbound_files WHERE expires_at_ms > ?1")?;
        let ids = statement
            .query_map([signed(now)], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(ids.into_iter().map(unsigned).collect())
    }

    pub async fn expire_inbound_files(&self, now: u64) -> Result<Vec<u64>, Error> {
        self.write(move |conn| {
            let mut statement = conn.prepare(
                "DELETE FROM inbound_files WHERE expires_at_ms <= ?1 RETURNING spool_id",
            )?;
            let ids = statement
                .query_map([signed(now)], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            Ok(ids.into_iter().map(unsigned).collect())
        })
        .await
    }

    pub async fn shorten_inbound_file(&self, token: &str, expires_at: u64) -> Result<(), Error> {
        let token_hash = self.keyed_hash(TOKEN_LABEL, token)?;
        self.write(move |conn| {
            conn.execute(
                "UPDATE inbound_files SET expires_at_ms = MIN(expires_at_ms, ?2) WHERE token_hash = ?1",
                (token_hash, signed(expires_at)),
            )?;
            Ok(())
        })
        .await
    }

    pub fn inbound_file_count(&self) -> Result<u64, Error> {
        let count: i64 =
            self.reader()
                .query_row("SELECT COUNT(*) FROM inbound_files", [], |row| row.get(0))?;
        Ok(unsigned(count))
    }
}
