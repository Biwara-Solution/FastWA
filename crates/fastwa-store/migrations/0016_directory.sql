CREATE TABLE IF NOT EXISTS chats (
    session TEXT NOT NULL,
    chat BLOB NOT NULL,
    chat_sealed BLOB NOT NULL,
    last_at INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session, chat)
) STRICT, WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS chats_by_time ON chats (session, last_at);

CREATE TABLE IF NOT EXISTS contacts (
    session TEXT NOT NULL,
    contact BLOB NOT NULL,
    contact_sealed BLOB NOT NULL,
    name_sealed BLOB,
    push_name_sealed BLOB,
    pn_sealed BLOB,
    PRIMARY KEY (session, contact)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS labels (
    session TEXT NOT NULL,
    id TEXT NOT NULL,
    name_sealed BLOB NOT NULL,
    color INTEGER NOT NULL,
    PRIMARY KEY (session, id)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS chat_labels (
    session TEXT NOT NULL,
    chat BLOB NOT NULL,
    chat_sealed BLOB NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (session, chat, label)
) STRICT, WITHOUT ROWID;
