//! Checked-in OpenAPI export + drift check.
//!
//! `docs/openapi.json` is the canonical export of `ApiDoc::openapi()` —
//! the same document served live at `GET /openapi.json`, rendered
//! canonically (`contract_spec::canonical_spec_json`: sorted keys,
//! pretty-printed, newline-terminated). It is the spec source of
//! truth for SDK/client generation and for the upcoming Schemathesis
//! slice; never hand-edit it.
//!
//! Regenerate (one command):
//!
//! ```sh
//! LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export
//! ```
//!
//! With `LGL_WRITE_SPEC=1` the `spec_export` test writes the canonical
//! bytes to `docs/openapi.json` (or to `$LGL_SPEC_OUT` when set, e.g.
//! a temp file for the CI drift check). Without the flag the same
//! test is the drift check: it reads `docs/openapi.json` and asserts
//! byte equality with the canonical rendering, failing with a
//! regenerate hint on any drift.
//!
//! Byte stability: key order is normalized by rebuilding every object
//! in sorted order (see `canonical_spec_json`), so diffs are
//! reviewable and independent of `utoipa`/derive reordering. The live
//! handler serves `ApiDoc::openapi().to_json()` bytes; the checked-in
//! file is semantically identical (compact vs. pretty differ only in
//! whitespace/key order), which `openapi_spec_contract` locks by
//! comparing the served value against `ApiDoc::openapi()`.

use crate::contract_spec::canonical_spec_json;
use std::path::PathBuf;

/// Repo-root `docs/openapi.json` for this crate (`crates/server`).
fn checked_in_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/openapi.json")
}

#[test]
fn spec_export() {
    let canonical = canonical_spec_json();
    if std::env::var("LGL_WRITE_SPEC").as_deref() == Ok("1") {
        let target = std::env::var("LGL_SPEC_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| checked_in_path());
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|e| panic!("spec export: create parent {}: {e}", parent.display()));
        }
        std::fs::write(&target, canonical.as_bytes())
            .unwrap_or_else(|e| panic!("spec export: write {}: {e}", target.display()));
        return;
    }
    let path = checked_in_path();
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "docs/openapi.json is missing ({}: {e}); generate it with \
             `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`",
            path.display()
        )
    });
    // `assert!` (not `assert_eq!`): the spec is ~170 KB, so printing
    // both documents on drift would flood the log; lengths suffice
    // (the drift itself is shown by `git diff` after regenerating).
    if on_disk != canonical {
        panic!(
            "docs/openapi.json is stale ({} bytes on disk vs {} canonical); \
             regenerate with `LGL_WRITE_SPEC=1 cargo test -p lgl-server spec_export`",
            on_disk.len(),
            canonical.len()
        );
    }
}
