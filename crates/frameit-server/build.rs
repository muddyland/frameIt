//! Rebuild the server when the web build changes. rust-embed lists
//! `web/dist` when the crate compiles, and Vite's hashed file names are new
//! files each build, which cargo wouldn't otherwise notice.

fn main() {
    println!("cargo:rerun-if-changed=../../web/dist");
}
