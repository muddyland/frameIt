//! Configuration from the environment, validated once at start.
//!
//! `frameit-server serve` exits with code 2 and a message naming the variable
//! when anything here is wrong, so a typo in a compose file fails the deploy
//! loudly instead of running with a default nobody asked for. Every variable
//! is documented in `crates/frameit-server/README.md`.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
pub fn read_or_create_secret_key(path: &Path) -> io::Result<String> {
    if path.exists() {
        let mode = fs::metadata(path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            tracing::warn!(
                "[security] tightened permissions on {} (was {mode:o})",
                path.display()
            );
        }
        let existing = fs::read_to_string(path)?;
        let existing = existing.trim();
        if !existing.is_empty() {
            return Ok(existing.to_owned());
        }
    }
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| io::Error::other(e.to_string()))?;
    let value = hex(&raw);
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies when the file is created; an empty file that
    // already existed keeps its old mode unless it is set explicitly.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(value.as_bytes())?;
    file.sync_all()?;
    Ok(value)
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
}
