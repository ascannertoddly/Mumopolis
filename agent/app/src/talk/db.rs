//! CHT-11: the chat database, encrypted with SQLCipher under a random key that
//! is itself protected like the other private keys.

use std::path::Path;

use anyhow::Context;
use rusqlite::Connection;
use zeroize::Zeroizing;

/// `grp` is the group a row belongs to; groups never see each other's rows
/// (SEC-25).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS setting(name TEXT PRIMARY KEY, value INTEGER NOT NULL);
-- What is shown: one row per message, also while it waits to be sent (id NULL).
CREATE TABLE IF NOT EXISTS message(
    row INTEGER PRIMARY KEY AUTOINCREMENT, grp BLOB NOT NULL, conv BLOB NOT NULL,
    id BLOB, sender BLOB NOT NULL, sent INTEGER NOT NULL, arrived INTEGER NOT NULL,
    post BLOB NOT NULL, state INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0,
    picture BLOB, UNIQUE(grp, id));
CREATE INDEX IF NOT EXISTS message_conv ON message(grp, conv, sent, row);
-- Edits, deletions and reactions, which may arrive before what they change.
CREATE TABLE IF NOT EXISTS effect(
    grp BLOB NOT NULL, conv BLOB NOT NULL, id BLOB NOT NULL, target BLOB NOT NULL,
    actor BLOB NOT NULL, sent INTEGER NOT NULL, by_admin INTEGER NOT NULL,
    post BLOB NOT NULL, PRIMARY KEY(grp, id));
CREATE INDEX IF NOT EXISTS effect_target ON effect(grp, target);
-- Posts not yet signed and sealed, because the host is out of reach.
CREATE TABLE IF NOT EXISTS queued(
    row INTEGER PRIMARY KEY AUTOINCREMENT, grp BLOB NOT NULL, conv BLOB NOT NULL,
    post BLOB NOT NULL, sent INTEGER NOT NULL, message INTEGER);
-- Channel messages as sent, to pass on (CHT-4), and the newest of each stream.
CREATE TABLE IF NOT EXISTS wire(
    grp BLOB NOT NULL, channel BLOB NOT NULL, device BLOB NOT NULL, seq INTEGER NOT NULL,
    id BLOB NOT NULL, key BLOB NOT NULL, sent INTEGER NOT NULL, bytes BLOB NOT NULL,
    picture BLOB, PRIMARY KEY(grp, channel, device, seq));
CREATE TABLE IF NOT EXISTS head(
    grp BLOB NOT NULL, channel BLOB NOT NULL, device BLOB NOT NULL, seq INTEGER NOT NULL,
    id BLOB NOT NULL, PRIMARY KEY(grp, channel, device));
-- CHT-15: every message ID ever accepted. Never expires.
CREATE TABLE IF NOT EXISTS seen(grp BLOB NOT NULL, id BLOB NOT NULL, PRIMARY KEY(grp, id));
-- Our envelopes without a receipt yet.
CREATE TABLE IF NOT EXISTS unsent(
    grp BLOB NOT NULL, envelope BLOB NOT NULL, message INTEGER NOT NULL,
    recipient BLOB NOT NULL, bytes BLOB NOT NULL, picture BLOB,
    PRIMARY KEY(grp, envelope));
-- Envelopes kept for others until delivered, whoever hosts, and the receipts
-- that say which were (CHT-13). `owner` of a receipt is when it was kept.
CREATE TABLE IF NOT EXISTS held(
    grp BLOB NOT NULL, envelope BLOB NOT NULL, recipient BLOB NOT NULL,
    bytes BLOB NOT NULL, size INTEGER NOT NULL, picture BLOB,
    PRIMARY KEY(grp, envelope));
CREATE TABLE IF NOT EXISTS receipt(
    grp BLOB NOT NULL, envelope BLOB NOT NULL, owner BLOB NOT NULL, bytes BLOB NOT NULL,
    PRIMARY KEY(grp, envelope));
-- Encrypted pictures. `waiting` ones count against what a host holds (CHT-14).
-- `fresh` is when a member gave a host a picture that no message there shows
-- yet, else 0. Such a picture is kept a while for its message to follow.
CREATE TABLE IF NOT EXISTS blob(
    grp BLOB NOT NULL, id BLOB NOT NULL, data BLOB NOT NULL, waiting INTEGER NOT NULL,
    fresh INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(grp, id));
CREATE TABLE IF NOT EXISTS partial(
    grp BLOB NOT NULL, id BLOB NOT NULL, data BLOB NOT NULL, waiting INTEGER NOT NULL,
    fresh INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(grp, id));
CREATE TABLE IF NOT EXISTS wanted(grp BLOB NOT NULL, id BLOB NOT NULL, PRIMARY KEY(grp, id));
CREATE TABLE IF NOT EXISTS upload(
    grp BLOB NOT NULL, id BLOB NOT NULL, waiting INTEGER NOT NULL, PRIMARY KEY(grp, id));
-- Private chats and direct messages this PC knows of, and how far each
-- conversation has been read.
CREATE TABLE IF NOT EXISTS chat(
    grp BLOB NOT NULL, conv BLOB NOT NULL, name TEXT NOT NULL, members BLOB NOT NULL,
    PRIMARY KEY(grp, conv));
CREATE TABLE IF NOT EXISTS read(
    grp BLOB NOT NULL, conv BLOB NOT NULL, row INTEGER NOT NULL, PRIMARY KEY(grp, conv));
CREATE TABLE IF NOT EXISTS avatar(
    grp BLOB NOT NULL, person BLOB NOT NULL, sent INTEGER NOT NULL, picture BLOB,
    PRIMARY KEY(grp, person));
-- CHT-12: this person's own picture: for one group, or under an all-zero
-- group for all of them.
CREATE TABLE IF NOT EXISTS profile(grp BLOB PRIMARY KEY, data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS sticker(
    grp BLOB NOT NULL, id BLOB NOT NULL, name TEXT NOT NULL, adder BLOB NOT NULL,
    picture BLOB NOT NULL, removed INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(grp, id));
";

pub struct Db(pub(crate) Connection);

impl Db {
    pub fn open(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        let db = Connection::open(path).context("could not open the chat database")?;
        // A raw key, so no password is stretched or stored.
        let pragma = Zeroizing::new(format!("x'{}'", hex::encode(key)));
        db.pragma_update(None, "key", pragma.as_str())?;
        // The library's own log goes to the screen; our errors are enough.
        db.pragma_update(None, "cipher_log_level", "NONE")?;
        Self::prepare(db).context("the chat database is damaged, or its key is not this one")
    }

    #[cfg(test)]
    pub fn in_memory() -> anyhow::Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(db: Connection) -> anyhow::Result<Self> {
        // Deleted messages are overwritten, not just unlinked (CHT-10).
        db.pragma_update(None, "secure_delete", true)?;
        db.pragma_update(None, "journal_mode", "wal")?;
        db.pragma_update(None, "synchronous", "normal")?;
        db.execute_batch(SCHEMA)?;
        // Databases from M2 kept who handed over a held envelope.
        if db.prepare("SELECT uploader FROM held").is_ok() {
            db.execute_batch("ALTER TABLE held DROP COLUMN uploader")?;
        }
        Ok(Self(db))
    }

    /// Forget a group altogether.
    pub fn delete_group(&self, group: &[u8; 32]) -> anyhow::Result<()> {
        for table in [
            "message", "effect", "queued", "wire", "head", "seen", "unsent", "held", "receipt",
            "blob", "partial", "wanted", "upload", "chat", "read", "avatar", "sticker", "profile",
        ] {
            self.0
                .execute(&format!("DELETE FROM {table} WHERE grp = ?1"), [group])?;
        }
        Ok(())
    }
}
