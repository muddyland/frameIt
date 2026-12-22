//! FrameIT Pi agent. Only `version` for now; #3 adds `enroll` and `run`.
#![forbid(unsafe_code)]

use std::process::ExitCode;

/// `<crate version>+<git short sha>`. The sha is the last commit touching the
/// agent or the protocol crate (CI passes it in as `FRAMEIT_AGENT_GIT_SHA`), not
/// the repo HEAD, so a server-only deploy doesn't flag every agent as outdated.
fn version() -> String {
    let sha = option_env!("FRAMEIT_AGENT_GIT_SHA")
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    format!("{}+{sha}", env!("CARGO_PKG_VERSION"))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["version"] => {
            println!("{}", version());
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: frameit-agent version");
            ExitCode::from(2)
        }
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
