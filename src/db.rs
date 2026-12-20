//! SQLite storage: one `sessions` row per connection, with its `messages` as children.

use std::{path::Path, time::Duration};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, Result, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at  TEXT    NOT NULL,
    ended_at    TEXT,
    port        TEXT    NOT NULL,
    baud_rate   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id  INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    received_at TEXT    NOT NULL,
    content     TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, id);
";

pub struct LoggedMessage {
    pub received_at: DateTime<Utc>,
    pub content: String,
}

/// An open session row, plus the connection used to add messages to it.
pub struct SessionLog {
    conn: Connection,
    session_id: i64,
}

impl SessionLog {
    pub fn start(path: &Path, port: &str, baud_rate: u32) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // WAL lets other tools read the file while a session is being logged.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.execute_batch(SCHEMA)?;
        conn.execute(
            "INSERT INTO sessions (started_at, port, baud_rate) VALUES (?1, ?2, ?3)",
            params![timestamp(Utc::now()), port, baud_rate],
        )?;
        let session_id = conn.last_insert_rowid();
        Ok(Self { conn, session_id })
    }

    pub fn session_id(&self) -> i64 {
        self.session_id
    }

    /// Writes a batch in a single transaction.
    pub fn append(&mut self, messages: &[LoggedMessage]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO messages (session_id, received_at, content) VALUES (?1, ?2, ?3)",
            )?;
            for message in messages {
                insert.execute(params![
                    self.session_id,
                    timestamp(message.received_at),
                    message.content
                ])?;
            }
        }
        tx.commit()
    }

    pub fn finish(self) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?1 WHERE id = ?2",
            params![timestamp(Utc::now()), self.session_id],
        )?;
        Ok(())
    }
}

/// UTC in ISO 8601, which sorts correctly and works with SQLite's date functions.
fn timestamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}
