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
