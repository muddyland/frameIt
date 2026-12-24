//! One server at a time from the look for v1's database until v2's is open.
//!
//! Two servers overlap when a container is replaced. On a new database they
//! race: switching it to WAL needs a lock the other one may hold ("database is
//! locked"), and both run the first migration ("table poster already exists").
//! During an import, one of them takes the other for a v1 that is still running.
//! Each of these ends a server.
//!
//! The lock is on a file of its own. On the database file, closing any other
//! descriptor of it would drop SQLite's own locks in this process. v1 locks the
//! same file while it starts, so a starting v1 and v2 wait for each other too.
//!
//! Not covered: a network file system without locks between machines.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};

/// v1's name for it.
const FILE: &str = ".startup.lock";

/// Held until dropped. The kernel releases it when the process ends, however
/// that happens, so a file that is left behind blocks nobody.
#[derive(Debug)]
pub struct StartupLock {
    data_dir: PathBuf,
    _file: Flock<File>,
}

impl StartupLock {
    /// Blocks the thread while another server holds the lock. Taking it twice in
    /// one process waits forever: the second descriptor waits for the first.
    pub fn take(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.join(FILE);
        let file = OpenOptions::new().append(true).create(true).open(&path)?;
        let file = match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Err((file, Errno::EWOULDBLOCK)) => {
                // An import can take a while. Say why nothing else happens.
                tracing::info!(
                    "waiting for another server that is starting ({} is locked)",
                    path.display()
                );
                Flock::lock(file, FlockArg::LockExclusive)
            }
            result => result,
        }
        .map_err(|(_, e)| io::Error::from(e))?;
        Ok(Self {
            data_dir: data_dir.to_owned(),
            _file: file,
        })
    }

    /// The directory it was taken for.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}
