//! Crash-safe file writes (docs/design/app.md section 3.22).

use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

/// Writes `<name>.tmp`, flushes it to disk, then renames it over the target. The rename alone
/// keeps a crash of this process from leaving a torn file, but after a power cut or a Windows
/// crash NTFS can keep the rename while losing the unflushed data, which leaves the target
/// empty or zero-filled; `sync_all` before the rename closes that window.
///
/// On Unix the replacement keeps the mode of the file it replaces, so a `0600` file holding
/// secrets stays private and a script keeps its executable bits. A new file gets the umask
/// default.
pub(crate) fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    write_replacing(path, bytes.as_ref(), existing_mode(path))
}

/// `write_atomic` for app-owned files that can hold secrets (saved scrollback, scratch pads,
/// the workspace files). On Unix the file is `0600` whatever it was before, and the folder
/// holding it is created `0700` or tightened to it.
pub(crate) fn write_atomic_private(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    write_replacing(path, bytes.as_ref(), Some(PRIVATE_FILE_MODE))
}

/// A plain (not crash-safe) write with `write_atomic_private`'s permissions, for copies such as
/// `.bak` files that a torn write cannot hurt.
pub(crate) fn write_private(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    let mut f = open_tmp(path, Some(PRIVATE_FILE_MODE)).map_err(|e| e.to_string())?;
    f.write_all(bytes.as_ref()).map_err(|e| e.to_string())
}

/// Creates `dir` and any missing parents as `0700` on Unix, and tightens `dir` itself to `0700`
/// when it already exists with group or other access. Only for folders the app owns.
pub(crate) fn private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| e.to_string())?;
        let meta = std::fs::metadata(dir).map_err(|e| e.to_string())?;
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())
    }
}

#[cfg(unix)]
const PRIVATE_FILE_MODE: u32 = 0o600;
// Windows files take the folder's inherited ACL, which for the app's folders is already per-user.
#[cfg(not(unix))]
const PRIVATE_FILE_MODE: u32 = 0;

/// The target's permission bits, or `None` when it does not exist yet (or on Windows).
fn existing_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Opens `path` for writing, truncating it. With a `mode` on Unix it is created `0600` and then
/// set to `mode` before any byte is written, so the contents are never readable at a wider mode;
/// the explicit set also covers a leftover file whose own mode `O_CREAT` would keep.
fn open_tmp(path: &Path, mode: Option<u32>) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let Some(mode) = mode else { return File::create(path) };
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        Ok(f)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        File::create(path)
    }
}

fn write_replacing(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), String> {
    let tmp = with_suffix(path, ".tmp");
    let written = open_tmp(&tmp, mode).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// `path` with `suffix` appended to its file name (`a.json` to `a.json.bak`).
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bashboard-atomic-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn writes_replaces_and_leaves_no_tmp() {
        let dir = temp_dir("rt");
        let path = dir.join("nested").join("a.txt");
        write_atomic(&path, "one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert!(!with_suffix(&path, ".tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_writes_round_trip_and_overwrite_a_leftover_tmp() {
        let dir = temp_dir("private");
        let path = dir.join("sub").join("a.txt");
        write_atomic_private(&path, "one").unwrap();
        std::fs::write(with_suffix(&path, ".tmp"), "stale and longer").unwrap();
        write_atomic_private(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert!(!with_suffix(&path, ".tmp").exists());
        write_private(&with_suffix(&path, ".bak"), "bak").unwrap();
        assert_eq!(std::fs::read_to_string(with_suffix(&path, ".bak")).unwrap(), "bak");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_rewrite_keeps_the_replaced_files_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode");
        let path = dir.join("a.txt");
        for keep in [0o600, 0o755, 0o640] {
            write_atomic(&path, "x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(keep)).unwrap();
            write_atomic(&path, "y").unwrap();
            assert_eq!(mode(&path), keep, "{keep:o}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn private_writes_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("owner");
        let sub = dir.join("scrollback");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = sub.join("a.txt");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic_private(&path, "new").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&sub), 0o700);
        let bak = sub.join("a.bak");
        write_private(&bak, "b").unwrap();
        assert_eq!(mode(&bak), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
