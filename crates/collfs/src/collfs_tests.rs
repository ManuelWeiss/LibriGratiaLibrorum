//! Filesystem port tests.

use crate::*;
use std::io::{Seek as _, Write as _};

fn testdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn rel(raw: &str) -> RelativePath {
    RelativePath {
        raw: raw.to_string(),
        norm: raw.to_string(),
    }
}

fn write_file(dir: &std::path::Path, name: &str, content: &[u8]) {
    let mut f = std::fs::File::create(dir.join(name)).unwrap();
    f.write_all(content).unwrap();
}

#[test]
fn traversal_is_rejected() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    for bad in [
        "", "/", "/abs", "..", "../x", "a/../b", "a//b", ".", "a/./b", "a\0b",
    ] {
        assert!(fs.open_read(&rel(bad)).is_err(), "accepted {bad:?}");
        assert!(fs.stat(&rel(bad)).is_err(), "stat accepted {bad:?}");
    }
}

#[test]
fn roundtrip_read_and_stat() {
    let dir = testdir();
    write_file(dir.path(), "book.epub", b"PK fake");
    let fs = open_collection(dir.path(), false).unwrap();
    let st = fs.stat(&rel("book.epub")).unwrap();
    assert_eq!(st.len, 7);
    assert!(st.is_regular_file);
    assert!(st.mtime_ns > 0);
    let mut opened = fs.open_read(&rel("book.epub")).unwrap();
    assert_eq!(opened.len(), 7);
    assert_eq!(opened.read_all_limited(1024).unwrap(), b"PK fake");
    opened.seek(std::io::SeekFrom::Start(0)).unwrap();
    assert!(matches!(
        opened.read_all_limited(2),
        Err(FsError::LimitExceeded)
    ));
}

#[test]
fn missing_is_not_found() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    assert!(matches!(
        fs.open_read(&rel("nope.epub")),
        Err(FsError::NotFound)
    ));
}

#[test]
#[cfg(unix)]
fn symlinks_rejected_by_default() {
    use std::os::unix::fs::symlink;
    let dir = testdir();
    write_file(dir.path(), "real.epub", b"data");
    symlink("real.epub", dir.path().join("inner.epub")).unwrap();
    symlink("/etc/hostname", dir.path().join("outer.epub")).unwrap();
    let fs = open_collection(dir.path(), false).unwrap();
    assert!(matches!(
        fs.open_read(&rel("inner.epub")),
        Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
    ));
    assert!(matches!(
        fs.open_read(&rel("outer.epub")),
        Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
    ));
}

#[test]
#[cfg(unix)]
fn symlink_follow_stays_beneath_root() {
    use std::os::unix::fs::symlink;
    let dir = testdir();
    write_file(dir.path(), "real.epub", b"data");
    symlink("real.epub", dir.path().join("inner.epub")).unwrap();
    symlink("/etc/hostname", dir.path().join("outer.epub")).unwrap();
    let fs = open_collection(dir.path(), true).unwrap();
    let mut opened = fs.open_read(&rel("inner.epub")).unwrap();
    assert_eq!(opened.read_all_limited(1024).unwrap(), b"data");
    assert!(matches!(
        fs.open_read(&rel("outer.epub")),
        Err(FsError::UnsafePath) | Err(FsError::NotRegularFile)
    ));
}

#[test]
#[cfg(target_os = "linux")]
fn fifo_is_rejected() {
    let dir = testdir();
    let mk = std::process::Command::new("mkfifo")
        .arg(dir.path().join("pipe.epub"))
        .status();
    let Ok(st) = mk else {
        eprintln!("mkfifo unavailable, skipping fifo test");
        return;
    };
    if !st.success() {
        eprintln!("mkfifo failed, skipping fifo test");
        return;
    }
    let fs = open_collection(dir.path(), false).unwrap();
    assert!(matches!(
        fs.open_read(&rel("pipe.epub")),
        Err(FsError::NotRegularFile)
    ));
}

fn write(fs: &dyn SecureCollectionFs, raw: &str, content: &[u8]) -> u64 {
    fs.write_stream(&rel(raw), &mut &content[..]).unwrap()
}

#[test]
fn write_roundtrip_and_stat() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    fs.create_dir_all(&rel("sub/dir")).unwrap();
    let n = write(&*fs, "sub/dir/book.epub", b"content-here");
    assert_eq!(n, 12);
    let st = fs.stat(&rel("sub/dir/book.epub")).unwrap();
    assert_eq!(st.len, 12);
    let mut opened = fs.open_read(&rel("sub/dir/book.epub")).unwrap();
    assert_eq!(opened.read_all_limited(1024).unwrap(), b"content-here");
}

#[test]
fn write_is_no_clobber() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    write(&*fs, "a.epub", b"first");
    let err = fs.write_stream(&rel("a.epub"), &mut &b"second"[..]);
    assert!(matches!(err, Err(FsError::AlreadyExists)));
    let mut opened = fs.open_read(&rel("a.epub")).unwrap();
    assert_eq!(opened.read_all_limited(1024).unwrap(), b"first");
}

struct FailRead;
impl std::io::Read for FailRead {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("boom"))
    }
}

#[test]
fn write_failure_leaves_no_temp() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    let err = fs.write_stream(&rel("x.epub"), &mut FailRead);
    assert!(err.is_err());
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
}

#[test]
fn remove_and_rename() {
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    write(&*fs, "gone.epub", b"bye");
    fs.remove_file(&rel("gone.epub")).unwrap();
    assert!(matches!(fs.stat(&rel("gone.epub")), Err(FsError::NotFound)));
    assert!(matches!(
        fs.remove_file(&rel("gone.epub")),
        Err(FsError::NotFound)
    ));
    write(&*fs, "a.epub", b"data");
    write(&*fs, "b.epub", b"other");
    assert!(matches!(
        fs.rename_within(&rel("a.epub"), &rel("b.epub")),
        Err(FsError::AlreadyExists)
    ));
    fs.rename_within(&rel("a.epub"), &rel("c.epub")).unwrap();
    assert!(matches!(fs.stat(&rel("a.epub")), Err(FsError::NotFound)));
    let mut opened = fs.open_read(&rel("c.epub")).unwrap();
    assert_eq!(opened.read_all_limited(1024).unwrap(), b"data");
}

#[test]
#[cfg(unix)]
fn write_rejects_symlinked_ancestor() {
    use std::os::unix::fs::symlink;
    let dir = testdir();
    std::fs::create_dir_all(dir.path().join("real")).unwrap();
    symlink("real", dir.path().join("link")).unwrap();
    let fs = open_collection(dir.path(), false).unwrap();
    assert!(fs.create_dir_all(&rel("link/sub")).is_err());
}

#[test]
fn check_components_hostiles_are_deterministic() {
    // `check_components` is path validation, not text cleaning: it
    // rejects traversal/absolute/empty segments but must never
    // panic. Control/whitespace/backslash/overlong are valid POSIX
    // components here; the scanner rejects controls at discover and
    // normalizes title fallbacks via `clean_text_field` (see report).
    for bad in [
        "", "/", "/abs", "..", "../x", "a/../b", "a//b", ".", "a/./b", "a\0b",
    ] {
        assert!(check_components(bad).is_err(), "accepted {bad:?}");
    }
    for ok in [
        "book.epub",
        "a/b/c.epub",
        "a b.epub",
        "a\x01b.epub",
        "a\nb.epub",
        "a\\b.epub",
        "   .epub",
    ] {
        assert!(check_components(ok).is_ok(), "rejected {ok:?}");
    }
    // Overlong single component: components parse, open fails closed.
    let long = format!("{}.epub", "a".repeat(300));
    assert!(check_components(&long).is_ok());
    let dir = testdir();
    let fs = open_collection(dir.path(), false).unwrap();
    assert!(fs.open_read(&rel(&long)).is_err());
    assert!(fs.stat(&rel(&long)).is_err());
}

#[test]
#[cfg(unix)]
fn control_and_case_paths_open_distinctly() {
    let dir = testdir();
    // Control chars are valid POSIX names: collfs opens them (the
    // scanner is the layer that rejects them, never stored truthy).
    std::fs::write(dir.path().join("bad\x01.epub"), b"ctrl").unwrap();
    std::fs::write(dir.path().join("UPPER.epub"), b"upper").unwrap();
    std::fs::write(dir.path().join("upper.epub"), b"lower").unwrap();
    std::fs::write(dir.path().join("a\\b.epub"), b"bs").unwrap();
    let fs = open_collection(dir.path(), false).unwrap();
    let mut o = fs.open_read(&rel("bad\x01.epub")).unwrap();
    assert_eq!(o.read_all_limited(16).unwrap(), b"ctrl");
    let mut o = fs.open_read(&rel("UPPER.epub")).unwrap();
    assert_eq!(o.read_all_limited(16).unwrap(), b"upper");
    let mut o = fs.open_read(&rel("upper.epub")).unwrap();
    assert_eq!(o.read_all_limited(16).unwrap(), b"lower");
    let mut o = fs.open_read(&rel("a\\b.epub")).unwrap();
    assert_eq!(o.read_all_limited(16).unwrap(), b"bs");
}

#[test]
#[cfg(unix)]
fn zero_byte_socket_and_perms_are_bounded() {
    use std::os::unix::fs::PermissionsExt;
    let dir = testdir();
    std::fs::write(dir.path().join("empty.epub"), b"").unwrap();
    let _sock = std::os::unix::net::UnixListener::bind(dir.path().join("sock.epub")).unwrap();
    std::fs::write(dir.path().join("secret.epub"), b"secret").unwrap();
    std::fs::set_permissions(
        dir.path().join("secret.epub"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let fs = open_collection(dir.path(), false).unwrap();
    let st = fs.stat(&rel("empty.epub")).unwrap();
    assert_eq!(st.len, 0);
    let mut o = fs.open_read(&rel("empty.epub")).unwrap();
    assert_eq!(o.len(), 0);
    assert!(o.read_all_limited(16).unwrap().is_empty());
    // Socket `open` fails at the syscall (`ENXIO` -> `Io`) while
    // `stat` (O_PATH) reaches the `is_file` check -> `NotRegularFile`.
    // Either is a fast, non-hanging rejection; both are pinned here
    // as "not Ok, not a hang".
    assert!(matches!(
        fs.open_read(&rel("sock.epub")),
        Err(FsError::NotRegularFile) | Err(FsError::Io(_))
    ));
    assert!(matches!(
        fs.stat(&rel("sock.epub")),
        Err(FsError::NotRegularFile)
    ));
    // `stat` (O_PATH) needs no read perm; `open` fails closed as `Io`.
    assert!(fs.stat(&rel("secret.epub")).is_ok());
    assert!(matches!(
        fs.open_read(&rel("secret.epub")),
        Err(FsError::Io(_))
    ));
    std::fs::set_permissions(
        dir.path().join("secret.epub"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
}

#[test]
fn deeply_nested_open_is_bounded() {
    let dir = testdir();
    let mut rel_path = String::new();
    for i in 0..40 {
        if i > 0 {
            rel_path.push('/');
        }
        rel_path.push_str(&format!("d{i}"));
    }
    rel_path.push_str("/book.epub");
    let full = dir.path().join(&rel_path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(&full, b"deep").unwrap();
    let fs = open_collection(dir.path(), false).unwrap();
    let st = fs.stat(&rel(&rel_path)).unwrap();
    assert_eq!(st.len, 4);
    let mut o = fs.open_read(&rel(&rel_path)).unwrap();
    assert_eq!(o.read_all_limited(16).unwrap(), b"deep");
}
