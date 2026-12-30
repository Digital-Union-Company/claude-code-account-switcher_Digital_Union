//! Test-only scratch directories for the `sessions --json` tests.
//!
//! A scratch directory is allocated **create-new**: `fs::create_dir` on a
//! fresh, collision-resistant name (process id, a clock reading and a
//! per-process counter), trying another name on `AlreadyExists`. Nothing
//! that already exists is ever deleted, reused or followed to get one.
//!
//! Dropping a [`Scratch`] removes only the directory it created, and only if
//! that path is still a real directory — never a symlink, junction or other
//! reparse point that replaced it. `fs::remove_dir_all` does not follow links
//! inside the tree.
//!
//! Shared by the unit tests (`#[cfg(test)] mod test_scratch` in `main.rs`)
//! and the binary tests (`#[path]`-included by `tests/sessions_json.rs`), so
//! it uses `std` only.

#![allow(dead_code)]

use std::fs;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT: AtomicU64 = AtomicU64::new(0);

const ATTEMPTS: u32 = 64;

/// A directory this test created, removed again when dropped.
#[derive(Debug)]
pub struct Scratch {
    path: PathBuf,
}

impl Scratch {
    /// A new directory under the platform temp directory.
    pub fn new(tag: &str) -> Scratch {
        Scratch::new_in(&base(), tag)
    }

    /// A new directory under `parent`, which must already exist.
    pub fn new_in(parent: &Path, tag: &str) -> Scratch {
        Scratch::try_new_in(parent, tag).unwrap_or_else(|e| panic!("no scratch directory: {e}"))
    }

    /// As [`Scratch::new_in`], reporting failure instead of panicking.
    pub fn try_new_in(parent: &Path, tag: &str) -> io::Result<Scratch> {
        let pid = std::process::id();
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let names = (0..ATTEMPTS).map(|_| {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            format!("cc-{tag}-{pid}-{clock:x}-{n}")
        });
        allocate(parent, names)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Create the first of `names` under `parent` that does not exist yet.
fn allocate(parent: &Path, names: impl IntoIterator<Item = String>) -> io::Result<Scratch> {
    for name in names {
        let candidate = parent.join(name);
        // `create_dir` is exclusive: it fails on anything already at that
        // name — directory, file or dangling link — and never follows it.
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(Scratch { path: candidate }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every candidate scratch name was taken",
    ))
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if is_plain_directory(&self.path) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// A real directory, not a symlink, junction or other reparse point.
pub fn is_plain_directory(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.file_type().is_dir()
}

/// The platform temp directory in the spelling a process cwd would have:
/// canonical, because macOS reaches its temp directory through the `/var` →
/// `/private/var` symlink and the code under test refuses a link anywhere in
/// a path, minus Windows's `\\?\` verbatim prefix. Canonicalizing is only
/// the test choosing where to put its own fixtures; the code under test never
/// canonicalizes.
fn base() -> PathBuf {
    let temp = std::env::temp_dir();
    let canonical = fs::canonicalize(&temp).unwrap_or(temp);
    let text = canonical.to_string_lossy().to_string();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occupy(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("sentinel"), b"keep me").unwrap();
        dir
    }

    #[test]
    fn a_pre_existing_directory_and_its_sentinel_are_left_untouched() {
        let parent = Scratch::new("scratch-parent");
        let taken = occupy(&parent, "first");
        let got = allocate(&parent, ["first".to_string(), "second".to_string()]).unwrap();
        assert_eq!(got.path(), parent.join("second"), "the next name was used");
        drop(got);
        assert_eq!(fs::read(taken.join("sentinel")).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&taken).unwrap().count(), 1);
    }

    #[test]
    fn when_every_name_is_taken_it_fails_and_deletes_nothing() {
        let parent = Scratch::new("scratch-full");
        let a = occupy(&parent, "a");
        let b = occupy(&parent, "b");
        let err = allocate(&parent, ["a".to_string(), "b".to_string()]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        for dir in [a, b] {
            assert_eq!(fs::read(dir.join("sentinel")).unwrap(), b"keep me");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_at_a_candidate_name_is_neither_followed_nor_removed() {
        let parent = Scratch::new("scratch-dangling");
        let link = parent.join("first");
        std::os::unix::fs::symlink(parent.join("nowhere"), &link).unwrap();
        let got = allocate(&parent, ["first".to_string(), "second".to_string()]).unwrap();
        assert_eq!(got.path(), parent.join("second"));
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            !parent.join("nowhere").exists(),
            "the link was not followed"
        );
    }

    #[test]
    fn dropping_removes_only_the_directory_it_created() {
        let parent = Scratch::new("scratch-drop");
        let neighbour = parent.join("neighbour");
        fs::create_dir(&neighbour).unwrap();
        fs::write(neighbour.join("sentinel"), b"keep me").unwrap();
        let path = {
            let s = Scratch::new_in(&parent, "owned");
            fs::write(s.join("file"), b"x").unwrap();
            s.path().to_path_buf()
        };
        assert!(!path.exists(), "the owned directory was removed");
        assert_eq!(fs::read(neighbour.join("sentinel")).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn a_scratch_path_replaced_by_a_link_is_not_followed_on_drop() {
        let parent = Scratch::new("scratch-link");
        let target = parent.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("sentinel"), b"keep me").unwrap();
        let s = Scratch::new_in(&parent, "swapped");
        let path = s.path().to_path_buf();
        fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        drop(s);
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(target.join("sentinel")).unwrap(), b"keep me");
    }

    #[cfg(windows)]
    #[test]
    fn a_scratch_path_replaced_by_a_junction_is_not_followed_on_drop() {
        let parent = Scratch::new("scratch-junction");
        let target = parent.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("sentinel"), b"keep me").unwrap();
        let s = Scratch::new_in(&parent, "swapped");
        let path = s.path().to_path_buf();
        fs::remove_dir(&path).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&path)
            .arg(&target)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(made, "mklink /J failed");
        drop(s);
        assert!(!is_plain_directory(&path), "the junction is still there");
        assert_eq!(fs::read(target.join("sentinel")).unwrap(), b"keep me");
        // The junction itself is this test's own; remove the link, not the target.
        fs::remove_dir(&path).unwrap();
    }
}
