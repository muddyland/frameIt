//! Where the web UI's files come from.
//!
//! In the binary they are the Vite build in `web/dist`, embedded at compile
//! time; tests swap in an in-memory map so they don't depend on a web build.

use std::borrow::Cow;

use rust_embed::RustEmbed;

/// A read-only tree of files keyed by `/`-separated relative path, for example
/// `admin/index.html`.
pub trait AssetSource: Send + Sync + 'static {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>>;
}

/// `web/dist`, baked into the binary.
///
/// `allow_missing`: `cargo test` and clippy run without a web build, and the
/// server then simply has no UI to serve. `debug-embed` makes debug builds
/// embed too, so no build ever reads UI files from disk at request time
/// (there is no filesystem path for a request to traverse).
#[derive(RustEmbed)]
#[folder = "../../web/dist/"]
#[allow_missing = true]
pub struct Embedded;

impl AssetSource for Embedded {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>> {
        <Embedded as RustEmbed>::get(path).map(|f| f.data)
    }
}

/// In-memory files, for tests.
#[derive(Debug, Default, Clone)]
pub struct Memory(pub Vec<(String, Vec<u8>)>);

impl Memory {
    pub fn with(mut self, path: &str, body: &str) -> Self {
        self.0.push((path.to_owned(), body.as_bytes().to_vec()));
        self
    }
}

impl AssetSource for Memory {
    fn get(&self, path: &str) -> Option<Cow<'static, [u8]>> {
        self.0
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, b)| Cow::Owned(b.clone()))
    }
}
