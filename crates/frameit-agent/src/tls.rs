//! TLS for the WebSocket and HTTP clients: rustls on ring with the webpki
//! root set, plus the certificates from `SSL_CERT_FILE` when it is set, so a
//! frame can trust a server behind a private CA. No OpenSSL, no native-tls,
//! and no system trust store: a Pi image's CA bundle can be years old.

use std::path::Path;
use std::sync::Arc;

use rustls::RootCertStore;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;

/// The environment variable naming an extra CA bundle (PEM).
pub const EXTRA_CA_ENV: &str = "SSL_CERT_FILE";

/// One client config for every connection the agent makes.
///
/// `extra_ca` is a PEM file whose certificates are trusted in addition to the
/// webpki roots. A file that is set but unreadable or holds no certificate is
/// an error: silently falling back would turn a typo into "TLS handshake
/// failed" forever, with no hint why.
pub fn client_config(extra_ca: Option<&Path>) -> Result<Arc<rustls::ClientConfig>, String> {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    if let Some(path) = extra_ca {
        let mut added = 0usize;
        let certs =
            CertificateDer::pem_file_iter(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for cert in certs {
            let cert = cert.map_err(|e| format!("{}: {e}", path.display()))?;
            roots
                .add(cert)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            added += 1;
        }
        if added == 0 {
            return Err(format!("{}: no certificates found", path.display()));
        }
        tracing::info!(path = %path.display(), certificates = added, "trusting extra CA certificates");
    }
    // ring, not aws-lc-rs: ring's C cross-compiles with zig for all three musl
    // targets, aws-lc-sys is a large C/asm build that hasn't been tried on the
    // armv7 target here. rustls 0.23.48 deprecated ring's provider because it
    // has no post-quantum key exchange; classical X25519/P-256 is what this
    // gives up, and moving to aws-lc-rs is a follow-up once its cross build is
    // proven in CI.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The extra CA path from the environment, if set and non-empty.
pub fn extra_ca_from_env() -> Option<std::path::PathBuf> {
    std::env::var_os(EXTRA_CA_ENV)
        .filter(|v| !v.is_empty())
        .map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::client_config;

    #[test]
    fn default_and_bad_extra_ca() {
        assert!(client_config(None).is_ok());
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pem");
        assert!(client_config(Some(&missing)).is_err());
        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "not a certificate\n").unwrap();
        assert!(
            client_config(Some(&empty))
                .unwrap_err()
                .contains("no certificates")
        );
    }
}
