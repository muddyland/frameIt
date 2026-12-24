//! SQLite: one write connection, a pool of read-only connections.
//!
//! SQLite allows one writer at a time. With several pooled connections that
//! may write, two requests that both start a write race for the lock, and the
//! loser either waits out `busy_timeout` or, inside a deferred transaction that
//! started as a read, fails at once with "database is locked". So every write
//! goes through [`Db::write`], a pool of exactly one connection: writers queue
//! in the pool (async, no lock held) instead of inside SQLite. Reads go through
//! [`Db::read`], opened read-only so an accidental write there fails loudly in
//! the tests instead of quietly reintroducing the race. WAL lets those readers
//! run alongside the writer.
//!
//! Keep slow work (password hashing, file I/O, network) outside a write
//! transaction: while one is open, every other writer waits.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// v2's own database file. Not the legacy `frameit.db`: #14 imports that one
/// on first boot, so the two must be able to sit side by side.
pub const DB_FILE: &str = "frameit-v2.db";

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const READ_CONNECTIONS: u32 = 8;

#[derive(Clone, Debug)]
pub struct Db {
    pub read: SqlitePool,
    pub write: SqlitePool,
    pub path: PathBuf,
}

impl Db {
    /// Opens (creating if needed) the database at `path` and applies pending
    /// migrations. Safe to call on an existing database: applied migrations
    /// are recorded in `_sqlx_migrations` and skipped.
    ///
    /// Not safe in two processes at once while the database is new or has
    /// migrations to run: `serve` holds the
    /// [`StartupLock`](crate::startup_lock::StartupLock) around this.
    pub async fn open(path: &Path) -> Result<Self, sqlx::Error> {
        let base = SqliteConnectOptions::from_str("sqlite:")?
            .filename(path)
            .busy_timeout(BUSY_TIMEOUT)
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Normal);

        let write = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            // Writers queue here. A request that cannot get the writer within
            // this long fails with a 500 rather than hanging forever.
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(
                base.clone()
                    .create_if_missing(true)
                    .journal_mode(SqliteJournalMode::Wal),
            )
            .await?;
        MIGRATOR.run(&write).await?;

        // journal_mode is a property of the file, already WAL; a read-only
        // connection can't set it, so it is left alone here.
        let read = SqlitePoolOptions::new()
            .max_connections(READ_CONNECTIONS)
            .connect_with(base.read_only(true))
            .await?;

        Ok(Self {
            read,
            write,
            path: path.to_owned(),
        })
    }

    pub async fn close(&self) {
        self.read.close().await;
        self.write.close().await;
    }
}
