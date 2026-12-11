//! Build script: keep `frontend/dist/` usable without a JS toolchain.
//!
//! `cargo build` must stay green from a clean checkout, even when Node
//! is absent. This script never invokes npm. It only guarantees that
//! `frontend/dist/index.html` exists so `rust-embed` has something to
//! embed: when `dist/` is missing (fresh checkout, no frontend build
//! yet) it copies the committed placeholder page from
//! `frontend/placeholder/` and prints a `cargo:warning` with the exact
//! steps to build the real app.
//!
//! Build the real UI with the documented two-step (see
//! `frontend/README.md`):
//!
//! ```sh
//! npm --prefix frontend ci
//! npm --prefix frontend run build
//! ```
//!
//! then `cargo build` again so the embedded bundle is refreshed.
use std::fs;
use std::path::PathBuf;

fn main() {
    // Runtime env, NOT env!(): the compiled build script is reused
    // across worktrees sharing a target dir, and env!() would bake in
    // whichever checkout compiled it first (stale absolute paths).
    let manifest =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let dist = manifest.join("../../frontend/dist");
    let placeholder = manifest.join("../../frontend/placeholder");
    println!("cargo:rerun-if-changed={}", placeholder.display());
    println!("cargo:rerun-if-changed={}", dist.display());

    let index = dist.join("index.html");
    if index.exists() {
        return;
    }
    if let Err(e) = fs::create_dir_all(&dist) {
        panic!("cannot create {}: {e}", dist.display());
    }
    for name in ["index.html", "robots.txt"] {
        let from = placeholder.join(name);
        let to = dist.join(name);
        if to.exists() {
            continue;
        }
        fs::copy(&from, &to).unwrap_or_else(|e| {
            panic!(
                "cannot copy placeholder {} to {}: {e}",
                from.display(),
                to.display()
            )
        });
    }
    println!(
        "cargo:warning=frontend/dist was missing: embedded the placeholder page. \
         Run `npm --prefix frontend ci && npm --prefix frontend run build && cargo build` \
         to embed the real app."
    );
}
