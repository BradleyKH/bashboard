//! The OS-dependent basics other modules share: the user's home folder, the `PATH` separator,
//! executable file names, and the OS name the front end reads once at startup to hide features
//! that have no implementation on it.

use std::path::PathBuf;

use serde::Serialize;

/// The separator between `PATH` entries.
pub const PATH_LIST_SEP: char = if cfg!(windows) { ';' } else { ':' };

/// `name` as an executable file name: `bash` becomes `bash.exe` on Windows.
pub fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// The user's home folder. On Windows `USERPROFILE` comes first: Git Bash sets `HOME` for its
/// own children, and an app started from a pane would otherwise inherit that.
pub fn user_home() -> Option<PathBuf> {
    let vars: &[&str] = if cfg!(windows) { &["USERPROFILE", "HOME"] } else { &["HOME"] };
    vars.iter()
        .filter_map(|v| std::env::var_os(v))
        .find(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// The folder holding `bb`, which is the app's own folder: the install folder on Windows, the
/// bundle's `Contents/MacOS`, the AppImage's `usr/bin`, and `/usr/lib/bashboard` for a `.deb` or
/// `.rpm`. There `/usr/bin/bashboard` is a symlink, but `current_exe` reads `/proc/self/exe`,
/// which names the target, so the pane `PATH` never gains `/usr/bin` (docs/design/app.md
/// section 3.13).
pub fn bb_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    /// `std::env::consts::OS`: "windows", "macos", "linux".
    pub os: &'static str,
    /// The machine's host name, which an OSC 7 `file://host/path` report must name (or leave
    /// empty) for the front end to take the path as local. None on Windows, which ignores it.
    pub hostname: Option<String>,
}

#[tauri::command]
pub fn platform_info() -> PlatformInfo {
    PlatformInfo { os: std::env::consts::OS, hostname: hostname() }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length, and gethostname writes at most that many bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).into_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_name_matches_the_build_os() {
        let expected = if cfg!(windows) { "bash.exe" } else { "bash" };
        assert_eq!(exe_name("bash"), expected);
    }
}
