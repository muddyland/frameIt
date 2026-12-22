//! Files on the Pi: `config.toml` (installer-written, read-only to the agent)
//! and the state directory (`state.json`, `kiosk-url`).
//!
//! Every write is atomic (temp file in the same directory, fsync, rename,
//! fsync of the directory), so a power cut on a Pi never leaves a half-written
//! credential or kiosk URL: the kiosk reads either the old file or the new one.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

pub const DEFAULT_CONFIG_DIR: &str = "/etc/frameit-agent";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/frameit-agent";

/// Where the agent's files live. Tests point both at temp dirs.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl Paths {
    pub fn new(config_dir: impl Into<PathBuf>, state_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
            state_dir: state_dir.into(),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }

    pub fn kiosk_url_file(&self) -> PathBuf {
        self.state_dir.join("kiosk-url")
    }
}

impl Default for Paths {
    fn default() -> Self {
        Self::new(DEFAULT_CONFIG_DIR, DEFAULT_STATE_DIR)
    }
}

/// `config.toml`. Both keys are optional: the enrolled server comes from
/// `state.json`, and the kiosk user defaults to the user the agent runs as.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Config {
    pub server_url: Option<String>,
    pub kiosk_user: Option<String>,
}

impl Config {
    /// A missing file is an empty config; an unreadable or invalid one is an
    /// error, because silently ignoring it would hide an installer bug.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// `state.json`: the credential the server issued at enroll.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub agent_id: Uuid,
    pub frame_id: i64,
    pub secret: String,
    pub server_url: String,
}

impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("agent_id", &self.agent_id)
            .field("frame_id", &self.frame_id)
            .field("secret", &"<redacted>")
            .field("server_url", &self.server_url)
            .finish()
    }
}

impl State {
    /// Reads `state.json`. If the file is readable by anyone but its owner (a
    /// restore from backup, a hand copy), it is tightened back to 0600 first.
    pub fn load(path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(path = %path.display(), "state file was readable by others; setting mode 0600");
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let state: State = serde_json::from_str(&text)
            .map_err(|e| format!("{}: not a valid state file: {e}", path.display()))?;
        if !frameit_proto::is_secret(&state.secret) {
            return Err(format!(
                "{}: the stored secret is malformed; re-enroll this frame",
                path.display()
            ));
        }
        parse_server_url(&state.server_url).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        bytes.push(b'\n');
        write_atomic(path, &bytes, 0o600)
    }

    pub fn server(&self) -> Result<Url, String> {
        parse_server_url(&self.server_url)
    }
}

/// The server URL as the agent stores and uses it: http(s), a host, no
/// credentials, query or fragment, and no trailing slash. A path prefix is
/// kept for a server behind a reverse proxy at `/frameit`.
pub fn parse_server_url(raw: &str) -> Result<Url, String> {
    let mut url = Url::parse(raw.trim()).map_err(|e| format!("server URL {raw:?}: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("server URL {raw:?}: must be http:// or https://"));
    }
    if url.host().is_none() {
        return Err(format!("server URL {raw:?}: has no host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("server URL {raw:?}: must not carry credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "server URL {raw:?}: must not have a query or fragment"
        ));
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

/// `<server><path>`, keeping the server's path prefix. `path` starts with `/`.
pub fn server_endpoint(server: &Url, path: &str) -> Url {
    let mut url = server.clone();
    let joined = format!("{}{path}", server.path().trim_end_matches('/'));
    url.set_path(&joined);
    url
}

/// Writes `bytes` to `path` atomically with `mode`.
///
/// The temp file is created with `O_EXCL` (never follows a planted symlink)
/// and its mode set explicitly (the umask can't widen it), then fsynced and
/// renamed over the target. The directory is fsynced too, so the rename
/// survives a power cut.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy()
        .into_owned();
    let tmp = dir.join(format!(".{name}.tmp-{}", Uuid::new_v4().simple()));
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        f.set_permissions(fs::Permissions::from_mode(mode))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// fsync a directory so a rename in it is durable.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Creates the state directory (0700) if it doesn't exist yet.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Writes `kiosk-url` (one line, 0600) if its content differs. Returns whether
/// it changed, which decides whether the kiosk restarts.
pub fn update_kiosk_url(path: &Path, url: &str) -> io::Result<bool> {
    let want = format!("{url}\n");
    match fs::read_to_string(path) {
        Ok(current) if current == want => Ok(false),
        Ok(_) => write_atomic(path, want.as_bytes(), 0o600).map(|()| true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            write_atomic(path, want.as_bytes(), 0o600).map(|()| true)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn atomic_write_sets_mode_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.json");
        write_atomic(&p, b"one", 0o600).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"one");
        assert_eq!(mode(&p), 0o600);
        write_atomic(&p, b"two", 0o644).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(mode(&p), 0o644);
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("state.json")]);
    }

    #[test]
    fn atomic_write_replaces_a_symlink_instead_of_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        fs::write(&victim, b"keep").unwrap();
        let p = dir.path().join("kiosk-url");
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        write_atomic(&p, b"new", 0o600).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(!fs::symlink_metadata(&p).unwrap().file_type().is_symlink());
    }

    #[test]
    fn state_round_trip_and_mode_repair() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.json");
        let s = State {
            agent_id: Uuid::new_v4(),
            frame_id: 7,
            secret: "S".repeat(43),
            server_url: "https://frames.example".into(),
        };
        s.save(&p).unwrap();
        assert_eq!(mode(&p), 0o600);
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(State::load(&p).unwrap(), s);
        assert_eq!(mode(&p), 0o600);
        assert!(!format!("{s:?}").contains("SSSS"));
    }

    #[test]
    fn server_urls() {
        assert_eq!(
            parse_server_url("https://frames.example/")
                .unwrap()
                .as_str(),
            "https://frames.example/"
        );
        let u = parse_server_url("http://10.0.0.5:5000/frameit/").unwrap();
        assert_eq!(
            server_endpoint(&u, "/api/agents/ws").as_str(),
            "http://10.0.0.5:5000/frameit/api/agents/ws"
        );
        let u = parse_server_url("https://frames.example").unwrap();
        assert_eq!(
            server_endpoint(&u, "/api/agents/enroll").as_str(),
            "https://frames.example/api/agents/enroll"
        );
        for bad in [
            "ftp://x",
            "https://u:p@x",
            "https://x/?q=1",
            "https://x/#f",
            "not a url",
            "file:///etc",
        ] {
            assert!(parse_server_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn kiosk_url_changes_only_when_different() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("kiosk-url");
        assert!(update_kiosk_url(&p, "https://x/kiosk/?frame=1#t=a").unwrap());
        assert!(!update_kiosk_url(&p, "https://x/kiosk/?frame=1#t=a").unwrap());
        assert!(update_kiosk_url(&p, "https://x/kiosk/?frame=1#t=b").unwrap());
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "https://x/kiosk/?frame=1#t=b\n"
        );
        assert_eq!(mode(&p), 0o600);
    }

    #[test]
    fn config_is_optional() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        assert!(Config::load(&p).unwrap().kiosk_user.is_none());
        fs::write(&p, "server_url = \"https://x\"\nkiosk_user = \"pi\"\n").unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!(c.kiosk_user.as_deref(), Some("pi"));
        fs::write(&p, "kiosk_user = [").unwrap();
        assert!(Config::load(&p).is_err());
    }
}
