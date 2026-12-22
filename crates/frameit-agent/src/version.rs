//! The agent's version and architecture, as `hello` and `enroll` report them.

use frameit_proto::Arch;

/// `<crate version>+<git short sha>`. The sha is the last commit touching the
/// agent or the protocol crate (CI passes it in as `FRAMEIT_AGENT_GIT_SHA`), not
/// the repo HEAD, so a server-only deploy doesn't flag every agent as outdated.
/// Dockerfile.v2 writes the same string to the `VERSION` file the server
/// publishes, and the image smoke test checks the two agree.
pub fn version() -> String {
    let sha = option_env!("FRAMEIT_AGENT_GIT_SHA")
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    format!("{}+{sha}", env!("CARGO_PKG_VERSION"))
}

/// The architecture this binary was built for, in the release manifest's terms.
pub const fn arch() -> Arch {
    #[cfg(target_arch = "aarch64")]
    {
        Arch::Arm64
    }
    #[cfg(target_arch = "arm")]
    {
        Arch::Arm
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
    {
        Arch::Amd64
    }
}

#[cfg(test)]
mod tests {
    use super::version;

    #[test]
    fn version_is_crate_version_plus_build_metadata() {
        let v = version();
        let (semver, sha) = v.split_once('+').expect("has build metadata");
        assert_eq!(semver, env!("CARGO_PKG_VERSION"));
        assert!(!sha.is_empty());
    }
}
