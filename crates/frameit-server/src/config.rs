//! Configuration from the environment, validated once at start.
//!
//! `frameit-server serve` exits with code 2 and a message naming the variable
//! when anything here is wrong, so a typo in a compose file fails the deploy
//! loudly instead of running with a default nobody asked for. Every variable
//! is documented in `crates/frameit-server/README.md`.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::fcntl::{Flock, FlockArg};

use crate::upload::TempFile;

pub const DEFAULT_BIND: &str = "0.0.0.0:5000";
const DEFAULT_DATA_DIR: &str = "./config";

/// Shortest `SECRET_KEY` accepted. The key signs admin sessions and derives
/// every frame token, so a short one is a guessable one.
pub const MIN_SECRET_KEY_LEN: usize = 16;

/// A configuration problem, reported verbatim before exit code 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err(msg: impl Into<String>) -> ConfigError {
    ConfigError(msg.into())
}

#[derive(Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub images_dir: PathBuf,
    pub videos_dir: PathBuf,
    /// The bundled agent binaries. Not created, and allowed to be missing.
    pub agent_bin_dir: PathBuf,
    /// `SECRET_KEY`, or the contents of `DATA_DIR/secret.key`. Used as the
    /// HMAC key as UTF-8 bytes, exactly as the legacy app did, so frame
    /// tokens derived from it carry over.
    pub secret_key: String,
    pub trusted_proxy_hops: usize,
    pub force_https: bool,
    pub max_upload_bytes: usize,
    pub max_download_bytes: u64,
    pub maintenance_interval: Duration,
    pub disable_workers: bool,
    /// yt-dlp, deno and ffmpeg for trailer downloads. Absolute, but allowed to
    /// be missing: without yt-dlp trailers play from YouTube, without ffmpeg
    /// only pre-merged streams are fetched.
    pub ytdlp_bin: PathBuf,
    pub deno_bin: PathBuf,
    pub ffmpeg_bin: PathBuf,
    /// `SSL_CERT_FILE`: certificates to trust besides the public ones, for a
    /// sign-in provider behind a private CA. Read by [`crate::oidc`], which also
    /// reports a bad file: nothing else needs it.
    pub extra_ca: Option<PathBuf>,
}

// Never print the secret key, not even in a debug dump.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("bind", &self.bind)
            .field("data_dir", &self.data_dir)
            .field("images_dir", &self.images_dir)
            .field("videos_dir", &self.videos_dir)
            .field("agent_bin_dir", &self.agent_bin_dir)
            .field("secret_key", &"<redacted>")
            .field("trusted_proxy_hops", &self.trusted_proxy_hops)
            .field("force_https", &self.force_https)
            .field("max_upload_bytes", &self.max_upload_bytes)
            .field("max_download_bytes", &self.max_download_bytes)
            .field("maintenance_interval", &self.maintenance_interval)
            .field("disable_workers", &self.disable_workers)
            .field("ytdlp_bin", &self.ytdlp_bin)
            .field("deno_bin", &self.deno_bin)
            .field("ffmpeg_bin", &self.ffmpeg_bin)
            .field("extra_ca", &self.extra_ca)
            .finish()
    }
}

impl Config {
    /// Reads the process environment, creates the data directories and loads
    /// (or creates) the secret key.
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(|k| std::env::var(k).ok())
    }

    /// [`Config::load`] with the environment supplied by `get`, for tests.
    pub fn load_from(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let dir = |k: &str, default: &str| PathBuf::from(get(k).unwrap_or_else(|| default.into()));

        let bind = parse_bind(get("FRAMEIT_BIND").as_deref()).map_err(err)?;
        let data_dir = dir("DATA_DIR", DEFAULT_DATA_DIR);
        let images_dir = dir("IMAGES_DIR", "./images");
        let videos_dir = dir("VIDEOS_DIR", "./videos");
        let agent_bin_dir = dir("AGENT_BIN_DIR", "/app/agent-bin");
        let trusted_proxy_hops = int(&get, "TRUSTED_PROXY_HOPS", 1, 0, 16)?;
        let force_https = flag(&get, "FORCE_HTTPS")?;
        let max_upload_mb = int(&get, "MAX_UPLOAD_MB", 16, 1, 4096)?;
        let max_download_mb = int(&get, "MAX_DOWNLOAD_MB", 600, 1, 65536)?;
        let maintenance = int(&get, "MAINTENANCE_INTERVAL_SECONDS", 900, 10, 7 * 86400)?;
        let disable_workers = flag(&get, "FRAMEIT_DISABLE_WORKERS")?;
        let ytdlp_bin = binary(&get, "YTDLP_BIN", "/usr/local/bin/yt-dlp")?;
        let deno_bin = binary(&get, "DENO_BIN", "/usr/local/bin/deno")?;
        let ffmpeg_bin = binary(&get, "FFMPEG_BIN", "/usr/bin/ffmpeg")?;
        let extra_ca = get("SSL_CERT_FILE").map(PathBuf::from);

        for (name, path) in [
            ("DATA_DIR", &data_dir),
            ("IMAGES_DIR", &images_dir),
            ("VIDEOS_DIR", &videos_dir),
        ] {
            fs::create_dir_all(path)
                .map_err(|e| err(format!("{name}={}: cannot create: {e}", path.display())))?;
        }

        let secret_key = match get("SECRET_KEY") {
            Some(k) if k.len() < MIN_SECRET_KEY_LEN => {
                return Err(err(format!(
                    "SECRET_KEY is {} characters; use at least {MIN_SECRET_KEY_LEN} (or unset it to use DATA_DIR/secret.key)",
                    k.len()
                )));
            }
            Some(k) => k,
            None => {
                let path = data_dir.join("secret.key");
                read_or_create_secret_key(&path)
                    .map_err(|e| err(format!("{}: {e}", path.display())))?
            }
        };

        Ok(Self {
            bind,
            data_dir,
            images_dir,
            videos_dir,
            agent_bin_dir,
            secret_key,
            trusted_proxy_hops,
            force_https,
            max_upload_bytes: max_upload_mb * 1024 * 1024,
            max_download_bytes: max_download_mb as u64 * 1024 * 1024,
            maintenance_interval: Duration::from_secs(maintenance as u64),
            disable_workers,
            ytdlp_bin,
            deno_bin,
            ffmpeg_bin,
            extra_ca,
        })
    }
}

fn int(
    get: &impl Fn(&str) -> Option<String>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, ConfigError> {
    let Some(raw) = get(key) else {
        return Ok(default);
    };
    match raw.parse::<usize>() {
        Ok(v) if (min..=max).contains(&v) => Ok(v),
        _ => Err(err(format!(
            "{key}={raw:?} must be a whole number from {min} to {max}"
        ))),
    }
}

/// A program to run. Absolute, so neither `PATH` nor the working directory
/// decides which file that is. It may be missing: `cargo run` on a machine
/// without yt-dlp is a supported setup.
fn binary(
    get: &impl Fn(&str) -> Option<String>,
    key: &str,
    default: &str,
) -> Result<PathBuf, ConfigError> {
    let raw = get(key).unwrap_or_else(|| default.into());
    if !Path::new(&raw).is_absolute() {
        return Err(err(format!("{key}={raw:?} must be an absolute path")));
    }
    Ok(raw.into())
}

/// Same truthy words as the legacy app, but anything unrecognised is an
/// error rather than a silent "off".
fn flag(get: &impl Fn(&str) -> Option<String>, key: &str) -> Result<bool, ConfigError> {
    let Some(raw) = get(key) else {
        return Ok(false);
    };
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(err(format!(
            "{key}={raw:?} must be one of 1/0, true/false, yes/no"
        ))),
    }
}

/// Loads the persisted key, creating it 0600 if absent. Port of the legacy
/// `_read_or_create_secret_key`: older releases wrote the file with the
/// default umask, so an existing key is tightened in place rather than
/// regenerated (rotating it would log every admin out and change every frame
/// token on upgrade).
///
/// Servers that start together all get the key that is on disk. This runs
/// before [`StartupLock`](crate::startup_lock::StartupLock) is taken, so it
/// has to settle that by itself: a key never replaces a file that has one.
pub fn read_or_create_secret_key(path: &Path) -> io::Result<String> {
    if let Some(key) = existing_key(path)? {
        return Ok(key);
    }
    let value = random_hex::<32>()?;
    if link_new_key(path, &value)? {
        return Ok(value);
    }

    // The name is taken: by the key of a server that was faster, by an empty
    // file, or by a link to a file that doesn't exist yet. Or the file system
    // has no hard links. The first to get the lock fills the file, the others
    // find its key. Filled in place: a file that is a mount of its own can't be
    // renamed over, and removing it could remove another server's key.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    let mut file = lock(file, FlockArg::LockExclusive)?;
    if let Some(key) = read_key(&mut file)? {
        return Ok(key);
    }
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(value.as_bytes())?;
    file.sync_all()?;
    Ok(value)
}

/// The key in the file at `path`, whose permissions are tightened. `None` if
/// there is no file or no key in it.
fn existing_key(path: &Path) -> io::Result<Option<String>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mode = file.metadata()?.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        tracing::warn!(
            "[security] tightened permissions on {} (was {mode:o})",
            path.display()
        );
    }
    // Shared, so that it works on a key file that is read-only. Another server
    // may be filling an empty one: without the lock, half a key can be read.
    let mut file = lock(file, FlockArg::LockShared)?;
    read_key(&mut file)
}

fn lock(file: File, how: FlockArg) -> io::Result<Flock<File>> {
    Flock::lock(file, how).map_err(|(_, e)| e.into())
}

fn read_key(file: &mut File) -> io::Result<Option<String>> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let key = text.trim();
    Ok((!key.is_empty()).then(|| key.to_owned()))
}

/// Puts `value` at `path` unless something has that name, complete from the
/// moment it is visible. False if it couldn't be linked, for whatever reason.
fn link_new_key(path: &Path, value: &str) -> io::Result<bool> {
    // Not the process id: servers in two containers can have the same one.
    let tmp = path.with_file_name(format!(".secret.key.{}", random_hex::<8>()?));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let tmp = TempFile::new(tmp);
    file.write_all(value.as_bytes())?;
    file.sync_all()?;
    if fs::hard_link(tmp.path(), path).is_err() {
        return Ok(false);
    }
    // The sync above was before the file had this name.
    let dir = path.parent().unwrap_or(Path::new("."));
    if let Err(e) = File::open(dir).and_then(|dir| dir.sync_all()) {
        tracing::warn!("could not sync {}: {e}", dir.display());
    }
    Ok(true)
}

fn random_hex<const N: usize>() -> io::Result<String> {
    let mut raw = [0u8; N];
    getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex(&raw))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The listen address alone: `FRAMEIT_BIND`, default `0.0.0.0:5000`. The
/// `healthcheck` subcommand uses this so it never touches the data dirs.
pub fn bind_addr() -> Result<SocketAddr, String> {
    parse_bind(std::env::var("FRAMEIT_BIND").ok().as_deref())
}

/// `DATA_DIR` alone, for `import-legacy --dry-run`: [`Config::load`] creates the
/// directories and the secret key.
pub fn data_dir() -> PathBuf {
    let set = std::env::var("DATA_DIR").unwrap_or_default();
    match set.trim() {
        "" => DEFAULT_DATA_DIR.into(),
        dir => dir.into(),
    }
}

pub fn parse_bind(value: Option<&str>) -> Result<SocketAddr, String> {
    let raw = match value {
        Some(v) if !v.trim().is_empty() => v.trim(),
        _ => DEFAULT_BIND,
    };
    raw.parse()
        .map_err(|_| format!("FRAMEIT_BIND={raw:?} is not an address like 0.0.0.0:5000"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Barrier;
    use std::thread;

    fn load(dir: &Path, vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let mut env: HashMap<String, String> = [
            ("DATA_DIR", dir.join("config")),
            ("IMAGES_DIR", dir.join("images")),
            ("VIDEOS_DIR", dir.join("videos")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.display().to_string()))
        .collect();
        for (k, v) in vars {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        Config::load_from(|k| env.get(k).cloned())
    }

    #[test]
    fn default_and_explicit_bind() {
        assert_eq!(parse_bind(None).unwrap().to_string(), "0.0.0.0:5000");
        assert_eq!(parse_bind(Some(" ")).unwrap().to_string(), "0.0.0.0:5000");
        assert_eq!(
            parse_bind(Some("[::1]:8080")).unwrap().to_string(),
            "[::1]:8080"
        );
        assert!(parse_bind(Some("localhost")).is_err());
    }

    #[test]
    fn defaults_match_the_legacy_app() {
        let tmp = tempfile::tempdir().unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(c.trusted_proxy_hops, 1);
        assert!(!c.force_https);
        assert_eq!(c.max_upload_bytes, 16 * 1024 * 1024);
        assert_eq!(c.max_download_bytes, 600 * 1024 * 1024);
        assert_eq!(c.maintenance_interval, Duration::from_secs(900));
        assert!(!c.disable_workers);
        assert_eq!(c.ytdlp_bin, Path::new("/usr/local/bin/yt-dlp"));
        assert_eq!(c.deno_bin, Path::new("/usr/local/bin/deno"));
        assert_eq!(c.ffmpeg_bin, Path::new("/usr/bin/ffmpeg"));
        assert!(c.images_dir.is_dir() && c.videos_dir.is_dir());
        assert_eq!(c.agent_bin_dir, Path::new("/app/agent-bin"));
        assert!(
            !format!("{c:?}").contains(&c.secret_key),
            "Debug leaks the key"
        );
    }

    #[test]
    fn bad_values_name_the_variable() {
        let tmp = tempfile::tempdir().unwrap();
        for (k, v) in [
            ("TRUSTED_PROXY_HOPS", "-1"),
            ("TRUSTED_PROXY_HOPS", "one"),
            ("MAX_UPLOAD_MB", "0"),
            ("MAX_DOWNLOAD_MB", "lots"),
            ("MAINTENANCE_INTERVAL_SECONDS", "1"),
            ("FORCE_HTTPS", "maybe"),
            ("FRAMEIT_DISABLE_WORKERS", "2"),
            ("FRAMEIT_BIND", "nowhere"),
            ("SECRET_KEY", "short"),
            ("YTDLP_BIN", "yt-dlp"),
            ("DENO_BIN", "./deno"),
            ("FFMPEG_BIN", "bin/ffmpeg"),
        ] {
            let e = load(tmp.path(), &[(k, v)]).unwrap_err();
            assert!(e.0.contains(k), "{k}={v}: {e}");
        }
    }

    #[test]
    fn flags_and_numbers_parse() {
        let tmp = tempfile::tempdir().unwrap();
        let c = load(
            tmp.path(),
            &[
                ("FORCE_HTTPS", "Yes"),
                ("FRAMEIT_DISABLE_WORKERS", "1"),
                ("TRUSTED_PROXY_HOPS", "0"),
                ("MAX_UPLOAD_MB", "2"),
                ("SECRET_KEY", "0123456789abcdef-env"),
            ],
        )
        .unwrap();
        assert!(c.force_https && c.disable_workers);
        assert_eq!(c.trusted_proxy_hops, 0);
        assert_eq!(c.max_upload_bytes, 2 * 1024 * 1024);
        assert_eq!(c.secret_key, "0123456789abcdef-env");
        assert!(
            !tmp.path().join("config/secret.key").exists(),
            "SECRET_KEY set: no key file is written"
        );
    }

    // Ported: tests/test_security.py::TestSecretKeyPermissions.
    #[test]
    fn key_file_is_created_owner_only_and_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let first = load(tmp.path(), &[]).unwrap().secret_key;
        let path = tmp.path().join("config/secret.key");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(first.len(), 64);
        assert_eq!(load(tmp.path(), &[]).unwrap().secret_key, first);
    }

    #[test]
    fn existing_loose_key_is_tightened_not_rotated() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret.key");
        fs::write(&path, "deadbeef\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_or_create_secret_key(&path).unwrap(), "deadbeef");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn empty_key_file_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret.key");
        fs::write(&path, "  \n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let k = read_or_create_secret_key(&path).unwrap();
        assert_eq!(k.len(), 64);
        assert_eq!(fs::read_to_string(&path).unwrap(), k);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }

    /// Two servers that call it at the same moment, 200 times, with `before` as
    /// the key file's content.
    fn two_servers_get_one_key(before: Option<&str>) {
        let mut differ = 0;
        for _ in 0..200 {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("secret.key");
            if let Some(text) = before {
                fs::write(&path, text).unwrap();
            }
            let barrier = Barrier::new(2);
            let server = || {
                barrier.wait();
                read_or_create_secret_key(&path).unwrap()
            };
            let (a, b) = thread::scope(|s| {
                let (a, b) = (s.spawn(server), s.spawn(server));
                (a.join().unwrap(), b.join().unwrap())
            });
            let on_disk = fs::read_to_string(&path).unwrap();
            assert_eq!(on_disk.len(), 64, "{on_disk:?}");
            differ += usize::from(a != on_disk || b != on_disk);
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
            let files = fs::read_dir(tmp.path()).unwrap().count();
            assert_eq!(files, 1, "left a temporary file");
        }
        assert_eq!(differ, 0, "rounds with a key that isn't on disk, of 200");
    }

    #[test]
    fn servers_started_together_use_one_key() {
        two_servers_get_one_key(None);
    }

    #[test]
    fn servers_started_together_fill_an_empty_key_file_once() {
        two_servers_get_one_key(Some(""));
        two_servers_get_one_key(Some("  \n"));
    }

    #[test]
    fn a_key_that_is_being_written_is_read_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret.key");
        // The other server, halfway through filling an empty file.
        let mut file = lock(File::create(&path).unwrap(), FlockArg::LockExclusive).unwrap();
        file.write_all(b"dead").unwrap();
        let key = thread::scope(|s| {
            let server = s.spawn(|| read_or_create_secret_key(&path).unwrap());
            thread::sleep(Duration::from_millis(200));
            file.write_all(b"beef").unwrap();
            drop(file);
            server.join().unwrap()
        });
        assert_eq!(key, "deadbeef");
    }

    #[test]
    fn a_key_after_blanks_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret.key");
        fs::write(&path, "\n deadbeef\n").unwrap();
        assert_eq!(read_or_create_secret_key(&path).unwrap(), "deadbeef");
        assert_eq!(fs::read_to_string(&path).unwrap(), "\n deadbeef\n");
    }

    #[test]
    fn a_link_to_a_missing_key_file_is_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let (path, target) = (tmp.path().join("secret.key"), tmp.path().join("elsewhere"));
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let k = read_or_create_secret_key(&path).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), k);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(read_or_create_secret_key(&path).unwrap(), k);
    }
}
