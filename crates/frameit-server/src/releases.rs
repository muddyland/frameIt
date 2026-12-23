//! The agent binaries baked into the image, and the manifest that describes
//! them (`GET /api/agents/releases/...`, Contract 1).
//!
//! Read once at start and kept in memory (about 4 MiB each): the manifest's
//! size and sha256 then always describe exactly the bytes that are served,
//! whatever happens to the files afterwards. A build that doesn't match
//! `SHA256SUMS`, or that no agent would accept, is left out with an error in
//! the log rather than offered to the Pis.
//!
//! The routes are public: the installer fetches the binary before the Pi has a
//! credential, and there is nothing secret in it. No signature either; the
//! trust root is this server (Contract 1).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use axum::body::Bytes;
use frameit_proto::{
    AgentUpdateParams, Arch, MAX_AGENT_SIZE, Params, ReleaseFile, ReleaseManifest,
};
use sha2::{Digest, Sha256};

use crate::config::hex;

/// The manifest's version when there are no binaries.
const NO_VERSION: &str = "unknown";

struct Build {
    params: AgentUpdateParams,
    bytes: Bytes,
}

/// The builds this server offers, by [`Arch::platform`].
#[derive(Default)]
pub struct Releases {
    version: Option<String>,
    builds: BTreeMap<&'static str, Build>,
}

impl Releases {
    /// Reads `VERSION`, `SHA256SUMS` and `frameit-agent-linux-<arch>` in
    /// `dir`. Never fails: a server without binaries (a local build) still has
    /// to start, it just has no agent to offer.
    pub fn load(dir: &Path) -> Self {
        let read = |name: &str| fs::read_to_string(dir.join(name));
        let (version, sums) = match (read("VERSION"), read("SHA256SUMS")) {
            (Ok(v), Ok(s)) => (v.trim().to_owned(), s),
            (Err(e), _) | (_, Err(e)) => {
                if dir.exists() {
                    tracing::error!("[releases] {}: {e}; no agent builds", dir.display());
                } else {
                    tracing::info!("[releases] no {}: no agent builds", dir.display());
                }
                return Self::default();
            }
        };
        let mut builds = BTreeMap::new();
        for arch in Arch::ALL {
            match load_build(dir, arch, &version, &sums) {
                Ok(Some(b)) => {
                    builds.insert(arch.platform(), b);
                }
                Ok(None) => {}
                Err(e) => tracing::error!("[releases] {}: left out: {e}", arch.platform()),
            }
        }
        tracing::info!(
            "[releases] agent {version} for {:?}",
            builds.keys().collect::<Vec<_>>()
        );
        Self {
            version: (!builds.is_empty()).then_some(version),
            builds,
        }
    }

    pub fn manifest(&self) -> ReleaseManifest {
        ReleaseManifest {
            version: self.version.clone().unwrap_or_else(|| NO_VERSION.into()),
            files: self
                .builds
                .iter()
                .map(|(platform, b)| {
                    let file = ReleaseFile {
                        url: b.params.url.clone(),
                        sha256: b.params.sha256.clone(),
                        size: b.params.size,
                    };
                    ((*platform).to_owned(), file)
                })
                .collect(),
        }
    }

    /// The binary for `arch` as it appears in the URL (`amd64`).
    pub fn binary(&self, arch: &str) -> Option<Bytes> {
        self.build(arch).map(|b| b.bytes.clone())
    }

    /// `agent.update` params for this server's build.
    pub fn update_params(&self, arch: Arch) -> Option<AgentUpdateParams> {
        self.build(arch.as_str()).map(|b| b.params.clone())
    }

    /// Whether an agent that runs `version` on `arch` can be updated from here.
    pub fn update_available(&self, version: &str, arch: &str) -> bool {
        self.build(arch)
            .is_some_and(|b| b.params.version != version)
    }

    fn build(&self, arch: &str) -> Option<&Build> {
        let arch = Arch::ALL.into_iter().find(|a| a.as_str() == arch)?;
        self.builds.get(arch.platform())
    }
}

/// `None` if there is no build for `arch`.
fn load_build(dir: &Path, arch: Arch, version: &str, sums: &str) -> Result<Option<Build>, String> {
    let name = format!("frameit-agent-linux-{}", arch.as_str());
    let path = dir.join(&name);
    let size = match fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if size > MAX_AGENT_SIZE {
        return Err(format!("{size} bytes, over the {MAX_AGENT_SIZE} limit"));
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    let sha256 = hex(&Sha256::digest(&bytes));
    // `<hash>  <name>`, or `<hash> *<name>` in binary mode.
    let listed = sums
        .lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(_, n)| n.trim_start_matches([' ', '*']) == name)
        .map(|(sum, _)| sum);
    if listed != Some(sha256.as_str()) {
        return Err("the file doesn't match SHA256SUMS".into());
    }
    let params = AgentUpdateParams {
        version: version.to_owned(),
        url: format!("/api/agents/releases/{}", arch.platform()),
        sha256,
        size: bytes.len() as u64,
    };
    // The agent runs the same check, so a VERSION it would refuse shows up
    // here and not on every Pi.
    params.validate().map_err(|e| e.0)?;
    Ok(Some(Build {
        params,
        bytes: bytes.into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(version: &str, files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let mut sums = String::new();
        for (name, body) in files {
            fs::write(tmp.path().join(name), body).unwrap();
            sums += &format!("{}  {name}\n", hex(&Sha256::digest(body)));
        }
        fs::write(tmp.path().join("VERSION"), version).unwrap();
        fs::write(tmp.path().join("SHA256SUMS"), sums).unwrap();
        tmp
    }

    #[test]
    fn offers_what_is_there() {
        let d = dir(
            "2.0.0+abc1234\n",
            &[
                ("frameit-agent-linux-amd64", b"amd64 build"),
                ("frameit-agent-linux-arm", b"arm build"),
            ],
        );
        let r = Releases::load(d.path());
        let m = r.manifest();
        assert_eq!(m.version, "2.0.0+abc1234");
        assert_eq!(
            m.files.keys().collect::<Vec<_>>(),
            ["linux/amd64", "linux/arm"]
        );
        assert_eq!(m.files["linux/arm"].size, 9);
        assert_eq!(m.files["linux/arm"].url, "/api/agents/releases/linux/arm");
        assert_eq!(r.binary("arm").unwrap(), "arm build");
        assert!(r.binary("arm64").is_none() && r.binary("../VERSION").is_none());
        assert!(r.update_params(Arch::Arm64).is_none());
        r.update_params(Arch::Amd64).unwrap().validate().unwrap();

        assert!(r.update_available("1.9.0+old", "arm"));
        assert!(!r.update_available("2.0.0+abc1234", "arm"));
        assert!(
            !r.update_available("1.9.0+old", "arm64"),
            "nothing to offer"
        );
    }

    #[test]
    fn a_missing_directory_is_an_empty_manifest() {
        let r = Releases::load(Path::new("/nonexistent/agent-bin"));
        assert_eq!(
            serde_json::to_value(r.manifest()).unwrap(),
            serde_json::json!({"version": "unknown", "files": {}})
        );
        assert!(!r.update_available("1.0.0", "amd64"));
    }

    #[test]
    fn a_build_that_fails_a_check_is_left_out() {
        let d = dir(
            "2.0.0+abc1234",
            &[
                ("frameit-agent-linux-amd64", b"good"),
                ("frameit-agent-linux-arm64", b"good"),
                ("frameit-agent-linux-arm", b""),
            ],
        );
        fs::write(d.path().join("frameit-agent-linux-arm64"), b"tampered").unwrap();
        let m = Releases::load(d.path()).manifest();
        assert_eq!(m.files.keys().collect::<Vec<_>>(), ["linux/amd64"]);

        let d = dir("not a version", &[("frameit-agent-linux-amd64", b"good")]);
        assert!(Releases::load(d.path()).manifest().files.is_empty());
    }
}
