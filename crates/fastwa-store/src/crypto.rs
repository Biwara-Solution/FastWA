use std::fmt;
use std::sync::{PoisonError, RwLock};

use aes_gcm::aead::{Aead, Nonce, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::Error;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const WRAPPED_KEY_ROW: &str = "wrapped_data_key";
const WRAP_CONTEXT: &[u8] = b"fastwa.data_key";

pub struct MasterKey(pub(crate) Zeroizing<[u8; KEY_LEN]>);

impl MasterKey {
    #[must_use]
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

pub fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::CryptoFailed)?;
    Ok(bytes)
}

pub(crate) fn encrypt(key: &[u8], context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::CryptoFailed)?;
    let nonce_bytes = random::<NONCE_LEN>()?;
    let body = cipher
        .encrypt(
            &Nonce::<Aes256Gcm>::from(nonce_bytes),
            Payload {
                msg: plaintext,
                aad: context,
            },
        )
        .map_err(|_| Error::CryptoFailed)?;
    let mut sealed = nonce_bytes.to_vec();
    sealed.extend(body);
    Ok(sealed)
}

pub(crate) fn decrypt(
    key: &[u8],
    context: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Error::CryptoFailed)?;
    let (nonce, body) = sealed.split_at_checked(NONCE_LEN).ok_or(Error::Tampered)?;
    let nonce = <&Nonce<Aes256Gcm>>::try_from(nonce).map_err(|_| Error::Tampered)?;
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: body,
                aad: context,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| Error::Tampered)
}

fn column_context(column: &str, row_id: &str) -> Vec<u8> {
    format!("{column}\0{row_id}").into_bytes()
}

const SEALED_ROWS_EXIST: &str = "SELECT EXISTS(SELECT 1 FROM signal_state)      OR EXISTS(SELECT 1 FROM outbox)      OR EXISTS(SELECT 1 FROM dead_letters)      OR EXISTS(SELECT 1 FROM inbound_files)      OR EXISTS(SELECT 1 FROM sends WHERE request IS NOT NULL)      OR EXISTS(SELECT 1 FROM sessions WHERE proxy IS NOT NULL         OR webhook_hmac_key IS NOT NULL OR webhook_hmac_previous IS NOT NULL)";

pub type DataKey = Zeroizing<[u8; KEY_LEN]>;

pub fn load_or_create_data_key(conn: &Connection, master: &MasterKey) -> Result<DataKey, Error> {
    let stored: Option<Vec<u8>> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [WRAPPED_KEY_ROW],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(wrapped) = stored {
        let bytes = decrypt(master.0.as_slice(), WRAP_CONTEXT, &wrapped)
            .map_err(|_| Error::WrongMasterKey)?;
        let mut key = Zeroizing::new([0_u8; KEY_LEN]);
        if bytes.len() != KEY_LEN {
            return Err(Error::StoreCorrupt("data key has the wrong length".into()));
        }
        key.copy_from_slice(&bytes);
        Ok(key)
    } else {
        if conn.query_row(SEALED_ROWS_EXIST, [], |row| row.get::<_, bool>(0))? {
            return Err(Error::StoreCorrupt(
                "the wrapped data key is missing but sealed rows exist".into(),
            ));
        }
        let key = Zeroizing::new(random::<KEY_LEN>()?);
        let wrapped = encrypt(master.0.as_slice(), WRAP_CONTEXT, key.as_slice())?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            (WRAPPED_KEY_ROW, wrapped),
        )?;
        Ok(key)
    }
}

#[derive(Default)]
pub struct Keyring {
    data_key: RwLock<Option<DataKey>>,
}

impl Keyring {
    pub fn is_sealed(&self) -> bool {
        self.data_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    }

    pub fn install(&self, key: DataKey) {
        *self
            .data_key
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(key);
    }

    pub fn rewrap(&self, conn: &Connection, new_master: &MasterKey) -> Result<(), Error> {
        let guard = self.data_key.read().unwrap_or_else(PoisonError::into_inner);
        let data_key = guard.as_ref().ok_or(Error::Sealed)?;
        let wrapped = encrypt(new_master.0.as_slice(), WRAP_CONTEXT, data_key.as_slice())?;
        conn.execute(
            "UPDATE meta SET value = ?2 WHERE key = ?1",
            (WRAPPED_KEY_ROW, wrapped),
        )?;
        Ok(())
    }

    pub fn seal(&self, column: &str, row_id: &str, plaintext: &[u8]) -> Result<Vec<u8>, Error> {
        let guard = self.data_key.read().unwrap_or_else(PoisonError::into_inner);
        let data_key = guard.as_ref().ok_or(Error::Sealed)?;
        encrypt(
            data_key.as_slice(),
            &column_context(column, row_id),
            plaintext,
        )
    }

    pub fn mac(&self, label: &str, value: &str) -> Result<Vec<u8>, Error> {
        let guard = self.data_key.read().unwrap_or_else(PoisonError::into_inner);
        let data_key = guard.as_ref().ok_or(Error::Sealed)?;
        let mut mac =
            Hmac::<Sha256>::new_from_slice(data_key.as_slice()).map_err(|_| Error::CryptoFailed)?;
        mac.update(&column_context(label, value));
        Ok(mac.finalize().into_bytes().to_vec())
    }

    pub fn open(
        &self,
        column: &str,
        row_id: &str,
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let guard = self.data_key.read().unwrap_or_else(PoisonError::into_inner);
        let data_key = guard.as_ref().ok_or(Error::Sealed)?;
        decrypt(data_key.as_slice(), &column_context(column, row_id), sealed)
    }
}
