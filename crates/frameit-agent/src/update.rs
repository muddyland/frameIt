//! `agent.update`: replace the running binary with the server's build.
//!
//! Threat: whoever can answer for the server, or inject a request, gets to
//! choose what runs on the Pi next. The guard, in order:
//!
//! 1. the params passed the shared checks (path-only URL, 64-hex sha256,
//!    size 1..=32 MiB, version shape);
//! 2. the URL is joined onto the enrolled `server_url` and the result must
//!    still have that origin (scheme, host, port); redirects are off in the
//!    HTTP client, so the response can't move it elsewhere;
//! 3. the body is streamed into `<exe>.new` next to the binary, and refused
//!    as soon as it passes the announced size (a lying `Content-Length` or an
//!    endless body can't fill the disk);
//! 4. the sha256 and the exact size are checked before anything is renamed;
//! 5. mode 0755, fsync, then `rename(<exe>.new, <exe>)` within the exe's own
//!    directory (atomic; a power cut leaves the old binary or the new one) and
//!    an fsync of the directory.
//!
//! Not covered: the trust root is the server the agent enrolled with (no
//! release signing, Muddy 2026-12-21). A compromised server can ship any
//! binary with a matching hash, same as legacy.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use frameit_proto::{AgentUpdateParams, ErrorBody, MAX_AGENT_SIZE, MessageResult};
use sha2::{Digest, Sha256};
use url::Url;

use super::methods::{APT_SLOT_HELD, Ctx, busy, failed};

/// The whole download, start to end.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub async fn apply(ctx: &Arc<Ctx>, p: &AgentUpdateParams) -> Result<MessageResult, ErrorBody> {
    let Some(_slot) = ctx.try_update() else {
        return Err(busy("an update is already running"));
    };
    // The update ends with the process exiting, which would take a running
    // apt with it; killing apt mid-upgrade is what the contract avoids. Holding
    // the apt slot for the whole update also keeps a new apt from starting.
    let Some(apt) = ctx.try_block_apt() else {
        return Err(busy(format!(
            "{APT_SLOT_HELD}. Try the update again once it has cleared"
        )));
    };
    let url = same_origin(&ctx.server, &p.url)?;
    if p.size > MAX_AGENT_SIZE {
        return Err(failed("update is larger than 32 MiB"));
    }
    let (new, target) = staging_paths(&ctx.exe)?;
    tracing::info!(version = %p.version, url = %url, size = p.size, "downloading agent update");
    let result = tokio::time::timeout(
        DOWNLOAD_TIMEOUT,
        download(&ctx.http, url, &new, p.size, &p.sha256),
    )
    .await;
    let result = match result {
        Ok(r) => r,
        Err(_) => Err(failed("download timed out")),
    };
    if let Err(e) = result {
        let _ = fs::remove_file(&new);
        tracing::warn!(error = %e.message, "agent update refused");
        return Err(e);
    }
    install(&new, &target).map_err(|e| {
        let _ = fs::remove_file(&new);
        failed(format!("cannot install the update: {e}"))
    })?;
    // From here the process is bound to exit, but only once the connection has
    // handled the response. Kept here rather than handed on with the result:
    // that is dropped if the connection dies first, which would let an apt in.
    apt.keep();
    tracing::info!(version = %p.version, "agent updated; exiting so systemd starts the new version");
    Ok(MessageResult {
        message: format!("updated to {}; restarting", p.version),
    })
}

/// `path` on the enrolled server, refused unless it stays on that origin.
pub fn same_origin(server: &Url, path: &str) -> Result<Url, ErrorBody> {
    // The shared check again: apply() may be reached without Call::parse.
    let probe = AgentUpdateParams {
        version: "0".into(),
        url: path.into(),
        sha256: "0".repeat(64),
        size: 1,
    };
    frameit_proto::Params::validate(&probe).map_err(|e| failed(e.0))?;
    let url = crate::config::server_endpoint(server, path);
    if url.origin() != server.origin() {
        return Err(failed("update URL is not on the enrolled server"));
    }
    Ok(url)
}

/// `<exe>.new` in the exe's directory, and the exe itself with symlinks
/// resolved, so the rename replaces the real file and stays in its directory.
fn staging_paths(exe: &Path) -> Result<(PathBuf, PathBuf), ErrorBody> {
    let target = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_owned());
    let name = target
        .file_name()
        .ok_or_else(|| failed("cannot tell the agent's file name"))?;
    let dir = target
        .parent()
        .ok_or_else(|| failed("cannot tell the agent's directory"))?;
    let mut new_name = name.to_os_string();
    new_name.push(".new");
    Ok((dir.join(new_name), target))
}

async fn download(
    http: &reqwest::Client,
    url: Url,
    dest: &Path,
    size: u64,
    sha256: &str,
) -> Result<(), ErrorBody> {
    let mut resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| failed(format!("download failed: {}", without_url(&e))))?;
    if !resp.status().is_success() {
        return Err(failed(format!(
            "download failed: HTTP {}",
            resp.status().as_u16()
        )));
    }
    if resp.content_length().is_some_and(|n| n != size) {
        return Err(failed("download size does not match the announced size"));
    }
    // A stale .new from an interrupted update is replaced; create_new after
    // removing it means a planted symlink is never followed.
    let _ = fs::remove_file(dest);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .map_err(|e| failed(format!("cannot write {}: {e}", dest.display())))?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| failed(format!("download failed: {}", without_url(&e))))?
    {
        written += chunk.len() as u64;
        if written > size {
            return Err(failed("download is larger than the announced size"));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| failed(format!("cannot write {}: {e}", dest.display())))?;
    }
    if written != size {
        return Err(failed("download is smaller than the announced size"));
    }
    let got = hex(&hasher.finalize());
    if !got.eq_ignore_ascii_case(sha256) {
        return Err(failed("sha256 mismatch"));
    }
    file.sync_all()
        .map_err(|e| failed(format!("cannot write {}: {e}", dest.display())))?;
    Ok(())
}

/// 0755, fsync, rename into place, fsync the directory.
fn install(new: &Path, target: &Path) -> std::io::Result<()> {
    let f = fs::File::open(new)?;
    f.set_permissions(fs::Permissions::from_mode(0o755))?;
    f.sync_all()?;
    drop(f);
    fs::rename(new, target)?;
    if let Some(dir) = target.parent() {
        crate::config::sync_dir(dir)?;
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// reqwest errors include the URL; the URL is ours, but keep messages short.
fn without_url(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    if let Some(u) = e.url() {
        s = s
            .replace(&format!(" ({u})"), "")
            .replace(u.as_str(), "<url>");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_checks() {
        let server = Url::parse("https://frames.example:8443/frameit").unwrap();
        let ok = same_origin(&server, "/api/agents/releases/linux/arm").unwrap();
        assert_eq!(
            ok.as_str(),
            "https://frames.example:8443/frameit/api/agents/releases/linux/arm"
        );
        for bad in [
            "https://evil.example/x",
            "//evil.example/x",
            "/\\evil/x",
            "/a/../../x",
            "x",
        ] {
            assert!(same_origin(&server, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn staging_stays_next_to_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("frameit-agent");
        fs::write(&real, b"old").unwrap();
        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("agent-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (new, target) = staging_paths(&link).unwrap();
        let canon = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(new, canon.join("frameit-agent.new"));
        assert_eq!(target, canon.join("frameit-agent"));
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex(&[0, 0xab, 0xff]), "00abff");
    }

    #[tokio::test]
    async fn busy_while_apt_runs() {
        let (c, _log, dir) = crate::methods::testing::ctx(|_| crate::exec::FakeReply::default());
        std::fs::write(&c.exe, b"old").unwrap();
        let apt = c.try_apt().unwrap();
        let p = AgentUpdateParams {
            version: "2.0.1+abc".into(),
            url: "/api/agents/releases/linux/amd64".into(),
            sha256: "0".repeat(64),
            size: 3,
        };
        let e = apply(&c, &p).await.unwrap_err();
        assert_eq!(e.code, frameit_proto::ErrorCode::Busy);
        assert_eq!(fs::read(&c.exe).unwrap(), b"old");
        drop(apt);
        // The update slot was released: the next attempt gets as far as the
        // (unreachable) download.
        assert_eq!(
            apply(&c, &p).await.unwrap_err().code,
            frameit_proto::ErrorCode::Failed
        );
        assert!(c.try_apt().is_some(), "a failed update frees apt");
        drop(dir);
    }

    #[tokio::test]
    async fn a_successful_update_keeps_apt_out_for_good() {
        let body = b"new";
        let app =
            axum::Router::new().route("/agent", axum::routing::get(move || async { &body[..] }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (mut c, _log, _dir) =
            crate::methods::testing::ctx(|_| crate::exec::FakeReply::default());
        Arc::get_mut(&mut c).unwrap().server = Url::parse(&format!("http://{addr}")).unwrap();
        fs::write(&c.exe, b"old").unwrap();
        let p = AgentUpdateParams {
            version: "2.0.1+abc".into(),
            url: "/agent".into(),
            sha256: hex(&Sha256::digest(body)),
            size: body.len() as u64,
        };
        let done = crate::methods::call(&c, frameit_proto::Call::AgentUpdate(p), None).await;
        assert!(done.result.is_ok(), "{done:?}");
        assert_eq!(done.after, crate::methods::After::Exit);
        assert_eq!(fs::read(&c.exe).unwrap(), body);
        assert!(c.try_apt().is_none(), "the process is about to exit");
        // The connection died before it handled the response.
        drop(done);
        assert!(c.try_apt().is_none(), "the process still exits");
    }
}
