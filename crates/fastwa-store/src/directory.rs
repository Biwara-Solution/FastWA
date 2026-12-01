use async_trait::async_trait;
use fastwa_core::directory::{ChatRow, ContactRow, Directory, DirectoryChange, LabelRow};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{Redacted, StoreError};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Store};

pub(crate) const CHAT_HASH: &str = "chats.chat";
const CHAT_SEAL: &str = "chats.chat_sealed";
const CONTACT_HASH: &str = "contacts.contact";
const CONTACT_SEAL: &str = "contacts.contact_sealed";
const NAME_SEAL: &str = "contacts.name_sealed";
const PUSH_SEAL: &str = "contacts.push_name_sealed";
const PN_SEAL: &str = "contacts.pn_sealed";
const LABEL_SEAL: &str = "labels.name_sealed";
const LABEL_CHAT_SEAL: &str = "chat_labels.chat_sealed";

pub(crate) type SealedChat = (Vec<u8>, Vec<u8>);

fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn chat_of(bytes: &[u8]) -> Result<ChatId, Error> {
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| Error::CryptoFailed)?;
    Ok(ChatId::try_from(text)?)
}

impl Store {
    pub(crate) fn chat_keys(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<SealedChat, Error> {
        Ok((
            self.keyed_hash(CHAT_HASH, chat.as_str())?,
            self.seal_secret(CHAT_SEAL, session.as_str(), chat.as_str().as_bytes())?,
        ))
    }

    fn contact_keys(&self, session: &SessionName, id: &ChatId) -> Result<SealedChat, Error> {
        Ok((
            self.keyed_hash(CONTACT_HASH, id.as_str())?,
            self.seal_secret(CONTACT_SEAL, session.as_str(), id.as_str().as_bytes())?,
        ))
    }

    fn open_text(&self, column: &str, session: &str, sealed: &[u8]) -> Result<String, Error> {
        let plain = self.open_secret(column, session, sealed)?;
        String::from_utf8(plain.to_vec()).map_err(|_| Error::CryptoFailed)
    }
}

pub(crate) fn note_chat(
    conn: &Connection,
    session: &str,
    keys: &SealedChat,
    at_secs: u64,
    unread: u32,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO chats (session, chat, chat_sealed, last_at_secs, unread) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (session, chat) DO UPDATE SET \
         last_at_secs = max(last_at_secs, excluded.last_at_secs), unread = unread + excluded.unread",
        params![session, keys.0, keys.1, int(at_secs), unread],
    )?;
    Ok(())
}

fn set_chat_column(
    conn: &Connection,
    session: &str,
    keys: &SealedChat,
    column: &'static str,
    value: i64,
) -> Result<(), Error> {
    let sql = format!(
        "INSERT INTO chats (session, chat, chat_sealed, {column}) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (session, chat) DO UPDATE SET {column} = excluded.{column}"
    );
    conn.execute(&sql, params![session, keys.0, keys.1, value])?;
    Ok(())
}

fn label_row(store: &Store, session: &str, row: (String, Vec<u8>, i32)) -> Result<LabelRow, Error> {
    Ok(LabelRow {
        id: row.0,
        name: Redacted::new(store.open_text(LABEL_SEAL, session, &row.1)?),
        color: row.2,
    })
}

impl Store {
    async fn apply_chat(
        &self,
        session: &SessionName,
        change: &DirectoryChange,
    ) -> Result<(), Error> {
        let name = session.as_str().to_owned();
        match change {
            DirectoryChange::ChatArchived(chat, on) => {
                let keys = self.chat_keys(session, chat)?;
                let value = i64::from(*on);
                self.write(move |conn| set_chat_column(conn, &name, &keys, "archived", value))
                    .await?;
            }
            DirectoryChange::ChatPinned(chat, on) => {
                let keys = self.chat_keys(session, chat)?;
                let value = i64::from(*on);
                self.write(move |conn| set_chat_column(conn, &name, &keys, "pinned", value))
                    .await?;
            }
            DirectoryChange::ChatRead(chat, read) => {
                let keys = self.chat_keys(session, chat)?;
                let unread = i64::from(!*read);
                self.write(move |conn| set_chat_column(conn, &name, &keys, "unread", unread))
                    .await?;
            }
            DirectoryChange::ChatDeleted(chat) => {
                let hash = self.keyed_hash(CHAT_HASH, chat.as_str())?;
                self.write(move |conn| {
                    conn.execute(
                        "DELETE FROM chats WHERE session = ?1 AND chat = ?2",
                        params![name, hash],
                    )?;
                    conn.execute(
                        "DELETE FROM chat_labels WHERE session = ?1 AND chat = ?2",
                        params![name, hash],
                    )?;
                    Ok(())
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    async fn apply_contact(
        &self,
        session: &SessionName,
        change: &DirectoryChange,
    ) -> Result<(), Error> {
        let name = session.as_str().to_owned();
        match change {
            DirectoryChange::ContactNamed {
                id,
                name: contact_name,
                pn,
            } => {
                let keys = self.contact_keys(session, id)?;
                let sealed_name =
                    self.seal_secret(NAME_SEAL, &name, contact_name.expose().as_bytes())?;
                let sealed_pn = pn
                    .as_ref()
                    .map(|pn| self.seal_secret(PN_SEAL, &name, pn.as_str().as_bytes()))
                    .transpose()?;
                self.write(move |conn| {
                    conn.execute(
                        "INSERT INTO contacts (session, contact, contact_sealed, name_sealed, pn_sealed) \
                         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (session, contact) DO UPDATE SET \
                         name_sealed = excluded.name_sealed, \
                         pn_sealed = coalesce(excluded.pn_sealed, pn_sealed)",
                        params![name, keys.0, keys.1, sealed_name, sealed_pn],
                    )?;
                    Ok(())
                })
                .await?;
            }
            DirectoryChange::PushName { id, name: push } => {
                let keys = self.contact_keys(session, id)?;
                let sealed = self.seal_secret(PUSH_SEAL, &name, push.expose().as_bytes())?;
                self.write(move |conn| {
                    conn.execute(
                        "INSERT INTO contacts (session, contact, contact_sealed, push_name_sealed) \
                         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (session, contact) DO UPDATE SET \
                         push_name_sealed = excluded.push_name_sealed",
                        params![name, keys.0, keys.1, sealed],
                    )?;
                    Ok(())
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    async fn apply_label(
        &self,
        session: &SessionName,
        change: &DirectoryChange,
    ) -> Result<(), Error> {
        let name = session.as_str().to_owned();
        match change {
            DirectoryChange::LabelSaved(label) => {
                let sealed = self.seal_secret(LABEL_SEAL, &name, label.name.expose().as_bytes())?;
                let (id, color) = (label.id.clone(), label.color);
                self.write(move |conn| {
                    conn.execute(
                        "INSERT INTO labels (session, id, name_sealed, color) VALUES (?1, ?2, ?3, ?4) \
                         ON CONFLICT (session, id) DO UPDATE SET \
                         name_sealed = excluded.name_sealed, color = excluded.color",
                        params![name, id, sealed, color],
                    )?;
                    Ok(())
                })
                .await?;
            }
            DirectoryChange::LabelDeleted(label) => {
                let id = label.id.clone();
                self.write(move |conn| {
                    conn.execute(
                        "DELETE FROM labels WHERE session = ?1 AND id = ?2",
                        params![name, id],
                    )?;
                    conn.execute(
                        "DELETE FROM chat_labels WHERE session = ?1 AND label = ?2",
                        params![name, id],
                    )?;
                    Ok(())
                })
                .await?;
            }
            DirectoryChange::ChatLabeled { chat, label, on } => {
                let hash = self.keyed_hash(CHAT_HASH, chat.as_str())?;
                let sealed = self.seal_secret(LABEL_CHAT_SEAL, &name, chat.as_str().as_bytes())?;
                let (label, on) = (label.clone(), *on);
                self.write(move |conn| {
                    if on {
                        conn.execute(
                            "INSERT OR IGNORE INTO chat_labels (session, chat, chat_sealed, label) \
                             VALUES (?1, ?2, ?3, ?4)",
                            params![name, hash, sealed, label],
                        )?;
                    } else {
                        conn.execute(
                            "DELETE FROM chat_labels WHERE session = ?1 AND chat = ?2 AND label = ?3",
                            params![name, hash, label],
                        )?;
                    }
                    Ok(())
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[async_trait]
impl Directory for Store {
    async fn apply(
        &self,
        session: &SessionName,
        change: &DirectoryChange,
    ) -> Result<(), StoreError> {
        match change {
            DirectoryChange::ChatArchived(..)
            | DirectoryChange::ChatPinned(..)
            | DirectoryChange::ChatRead(..)
            | DirectoryChange::ChatDeleted(..) => self.apply_chat(session, change).await?,
            DirectoryChange::ContactNamed { .. } | DirectoryChange::PushName { .. } => {
                self.apply_contact(session, change).await?;
            }
            _ => self.apply_label(session, change).await?,
        }
        Ok(())
    }

    async fn chats(
        &self,
        session: &SessionName,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ChatRow>, StoreError> {
        let name = session.as_str().to_owned();
        let (limit, offset) = (int(limit as u64), int(offset as u64));
        let rows: Vec<(Vec<u8>, i64, bool, bool, u32)> = self
            .read({
                let name = name.clone();
                move |conn| {
                    let mut statement = conn.prepare(
                        "SELECT chat_sealed, last_at_secs, archived, pinned, unread FROM chats \
                         WHERE session = ?1 ORDER BY pinned DESC, last_at_secs DESC, chat LIMIT ?2 OFFSET ?3",
                    )?;
                    let rows = statement
                        .query_map(params![name, limit, offset], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                        })?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(rows)
                }
            })
            .await?;
        rows.into_iter()
            .map(|(sealed, last, archived, pinned, unread)| {
                Ok(ChatRow {
                    id: chat_of(&self.open_secret(CHAT_SEAL, &name, &sealed)?)?,
                    last_at_secs: u64::try_from(last).unwrap_or_default(),
                    archived,
                    pinned,
                    unread,
                })
            })
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }

    async fn contacts(
        &self,
        session: &SessionName,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ContactRow>, StoreError> {
        let name = session.as_str().to_owned();
        let (limit, offset) = (int(limit as u64), int(offset as u64));
        let rows = self
            .read({
                let name = name.clone();
                move |conn| {
                    let mut statement = conn.prepare(
                        "SELECT contact_sealed, name_sealed, push_name_sealed, pn_sealed \
                         FROM contacts WHERE session = ?1 ORDER BY contact LIMIT ?2 OFFSET ?3",
                    )?;
                    let rows = statement
                        .query_map(params![name, limit, offset], contact_columns)?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                }
            })
            .await?;
        rows.into_iter()
            .map(|row| self.contact_row(&name, row))
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }

    async fn contact(
        &self,
        session: &SessionName,
        id: &ChatId,
    ) -> Result<Option<ContactRow>, StoreError> {
        let name = session.as_str().to_owned();
        let hash = self.keyed_hash(CONTACT_HASH, id.as_str())?;
        let row = self
            .read({
                let name = name.clone();
                move |conn| {
                    Ok(conn
                        .query_row(
                            "SELECT contact_sealed, name_sealed, push_name_sealed, pn_sealed \
                             FROM contacts WHERE session = ?1 AND contact = ?2",
                            params![name, hash],
                            contact_columns,
                        )
                        .optional()?)
                }
            })
            .await?;
        row.map(|row| self.contact_row(&name, row))
            .transpose()
            .map_err(Into::into)
    }

    async fn lids(&self, session: &SessionName) -> Result<Vec<(ChatId, ChatId)>, StoreError> {
        let contacts = self.contacts(session, usize::MAX >> 1, 0).await?;
        Ok(contacts
            .into_iter()
            .filter_map(|contact| contact.pn.map(|pn| (contact.id, pn)))
            .filter(|(id, _)| id.as_str().ends_with("@lid"))
            .collect())
    }

    async fn labels(&self, session: &SessionName) -> Result<Vec<LabelRow>, StoreError> {
        let name = session.as_str().to_owned();
        let rows = self
            .read({
                let name = name.clone();
                move |conn| {
                    let mut statement = conn.prepare(
                        "SELECT id, name_sealed, color FROM labels WHERE session = ?1 ORDER BY id",
                    )?;
                    let rows = statement
                        .query_map([name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                }
            })
            .await?;
        rows.into_iter()
            .map(|row| label_row(self, &name, row))
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }

    async fn chat_labels(
        &self,
        session: &SessionName,
        chat: &ChatId,
    ) -> Result<Vec<LabelRow>, StoreError> {
        let name = session.as_str().to_owned();
        let hash = self.keyed_hash(CHAT_HASH, chat.as_str())?;
        let rows = self
            .read({
                let name = name.clone();
                move |conn| {
                    let mut statement = conn.prepare(
                        "SELECT labels.id, labels.name_sealed, labels.color FROM chat_labels \
                         JOIN labels ON labels.session = chat_labels.session \
                         AND labels.id = chat_labels.label \
                         WHERE chat_labels.session = ?1 AND chat_labels.chat = ?2 ORDER BY labels.id",
                    )?;
                    let rows = statement
                        .query_map(params![name, hash], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                }
            })
            .await?;
        rows.into_iter()
            .map(|row| label_row(self, &name, row))
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }

    async fn label_chats(
        &self,
        session: &SessionName,
        label: &str,
    ) -> Result<Vec<ChatId>, StoreError> {
        let name = session.as_str().to_owned();
        let label = label.to_owned();
        let rows: Vec<Vec<u8>> = self
            .read({
                let name = name.clone();
                move |conn| {
                    let mut statement = conn.prepare(
                        "SELECT chat_sealed FROM chat_labels WHERE session = ?1 AND label = ?2 \
                         ORDER BY chat",
                    )?;
                    let rows = statement
                        .query_map(params![name, label], |row| row.get(0))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(rows)
                }
            })
            .await?;
        rows.iter()
            .map(|sealed| chat_of(&self.open_secret(LABEL_CHAT_SEAL, &name, sealed)?))
            .collect::<Result<_, Error>>()
            .map_err(Into::into)
    }
}

type ContactColumns = (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>);

fn contact_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<ContactColumns> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

impl Store {
    fn contact_row(&self, session: &str, row: ContactColumns) -> Result<ContactRow, Error> {
        let text = |column: &str, sealed: Option<Vec<u8>>| {
            sealed
                .map(|sealed| self.open_text(column, session, &sealed).map(Redacted::new))
                .transpose()
        };
        Ok(ContactRow {
            id: chat_of(&self.open_secret(CONTACT_SEAL, session, &row.0)?)?,
            name: text(NAME_SEAL, row.1)?,
            push_name: text(PUSH_SEAL, row.2)?,
            pn: row
                .3
                .map(|sealed| self.open_secret(PN_SEAL, session, &sealed))
                .transpose()?
                .map(|plain| chat_of(&plain))
                .transpose()?,
        })
    }
}
