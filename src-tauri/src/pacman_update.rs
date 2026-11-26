//! Updates an Arch package install with pacman (docs/design/app.md section 3.16).
//!
//! The updater plugin installs only `.deb`, `.rpm`, and AppImage updates, picking one by the
//! package type the bundler stamped into the binary. The Arch package carries the `.rpm`'s binary,
//! so left to the plugin it would look up the `.rpm` entry and run `rpm -U` on Arch. Instead the
//! front end asks `update_target` first: on a pacman install it checks `linux-x86_64-arch`, and
//! installs through `update_install_pacman`, which downloads with the plugin (so the signature is
//! still verified) and hands the package to `pkexec pacman -U`.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use serde::Serialize;
use tauri::ipc::Channel;

/// The `latest.json` key the release workflow gives the Arch package.
const ARCH_TARGET: &str = "linux-x86_64-arch";

/// The plugin's own download event shape, so `updateNotice.ts` handles both the same way.
#[derive(Clone, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum DownloadEvent {
    #[serde(rename_all = "camelCase")]
    Started {
        content_length: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Progress {
        chunk_length: usize,
    },
    Finished,
}

/// The update target to check instead of the plugin's own, or `None` to let it choose.
#[tauri::command]
pub fn update_target() -> Option<&'static str> {
    installed_by_pacman().then_some(ARCH_TARGET)
}

/// Downloads the Arch package update and installs it with pacman. The front end relaunches after.
#[tauri::command]
pub async fn update_install_pacman(
    app: tauri::AppHandle,
    on_event: Channel<DownloadEvent>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        install(app, on_event).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (app, on_event);
        Err("pacman updates are Linux only".into())
    }
}

#[cfg(target_os = "linux")]
async fn install(app: tauri::AppHandle, on_event: Channel<DownloadEvent>) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;

    let updater = app
        .updater_builder()
        .target(ARCH_TARGET)
        .build()
        .map_err(|e| e.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no update is available")?;
    let mut started = false;
    // `download` verifies the signature against the public key in tauri.conf.json.
    let bytes = update
        .download(
            |chunk_length, content_length| {
                if !started {
                    started = true;
                    let _ = on_event.send(DownloadEvent::Started { content_length });
                }
                let _ = on_event.send(DownloadEvent::Progress { chunk_length });
            },
            || {
                let _ = on_event.send(DownloadEvent::Finished);
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    let version = update.version.clone();
    tauri::async_runtime::spawn_blocking(move || install_bytes(&bytes, &version))
        .await
        .map_err(|e| e.to_string())?
}

/// Writes the package where root can read it and runs pacman through polkit.
#[cfg(target_os = "linux")]
fn install_bytes(bytes: &[u8], version: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Command;

    let stage_err = |e: String| format!("could not stage the update: {e}");
    let dir = make_staging_dir().map_err(stage_err)?;
    // pacman -U reads the compression from the file name.
    let pkg = dir.join(format!(
        "bashboard-{}-1-x86_64.pkg.tar.zst",
        version.replace('-', "_")
    ));
    let result = (|| {
        // create_new never follows or reuses a path; the folder is ours alone, so the file root
        // installs is the one written here from the signature-checked bytes.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&pkg)
            .map_err(|e| stage_err(e.to_string()))?;
        f.write_all(bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| stage_err(e.to_string()))?;
        drop(f);
        let mut cmd = Command::new("pkexec");
        cmd.args(["pacman", "-U", "--noconfirm"]).arg(&pkg);
        let out = crate::child_process::prepare(&mut cmd)
            .output()
            .map_err(|e| {
                format!("could not run pkexec ({e}); install polkit, or update with pacman")
            })?;
        pacman_result(out.status.code(), &String::from_utf8_lossy(&out.stderr))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// A fresh `0700` folder with an unguessable name, under `$XDG_RUNTIME_DIR` when that is the
/// user's own private folder, else the temp folder. In a shared `/tmp`, a folder another user
/// made first would let them swap the package before root reads it, so the folder must be new
/// (plain `mkdir`, never reused) and is checked to be ours and owner-only before use. Root reads
/// it regardless of the mode.
#[cfg(target_os = "linux")]
fn make_staging_dir() -> Result<std::path::PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let uid = unsafe { libc::geteuid() };
    let owned_private = |p: &std::path::Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| {
            is_private_dir(m.file_type().is_dir(), m.uid(), m.mode(), uid)
        })
    };
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && owned_private(p.as_path()))
        .unwrap_or_else(std::env::temp_dir);
    let mut last = String::new();
    for _ in 0..8 {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
        let dir = base.join(staging_name(&nonce));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) if owned_private(dir.as_path()) => return Ok(dir),
            Ok(()) => {
                let _ = std::fs::remove_dir(&dir);
                return Err(format!("{} is not private", dir.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = e.to_string(),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last)
}

fn staging_name(nonce: &[u8]) -> String {
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    format!("bashboard-update-{hex}")
}

/// A real folder (not a symlink to one), owned by `uid`, with no group or other access.
fn is_private_dir(is_dir: bool, owner: u32, mode: u32, uid: u32) -> bool {
    is_dir && owner == uid && mode & 0o077 == 0
}

/// pkexec exits 126 when the prompt is dismissed and 127 when authentication fails. The wording
/// of both errors matches the plugin's, which `updateErrorModel.ts` recognizes.
fn pacman_result(code: Option<i32>, stderr: &str) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(126 | 127) => Err("Authentication failed or was cancelled".into()),
        _ => {
            let detail = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            Err(format!("Failed to install package: {detail}"))
        }
    }
}

/// Whether pacman owns the running binary. Asked once, before an update could replace it.
fn installed_by_pacman() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::sync::OnceLock;
        static OWNED: OnceLock<bool> = OnceLock::new();
        *OWNED.get_or_init(|| {
            if std::env::var_os("APPIMAGE").is_some() {
                return false;
            }
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let mut cmd = std::process::Command::new("pacman");
            cmd.arg("-Qqo").arg(&exe);
            crate::child_process::prepare(&mut cmd)
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).trim() == "bashboard"
                })
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkexec_refusals_read_as_cancelled() {
        for code in [126, 127] {
            assert_eq!(
                pacman_result(Some(code), ""),
                Err("Authentication failed or was cancelled".into())
            );
        }
    }

    #[test]
    fn pacman_failure_keeps_its_last_line() {
        let err = pacman_result(
            Some(1),
            "loading packages...\nerror: failed to commit transaction\n\n",
        )
        .unwrap_err();
        assert_eq!(
            err,
            "Failed to install package: error: failed to commit transaction"
        );
        assert_eq!(pacman_result(Some(0), "warning"), Ok(()));
    }

    #[test]
    fn staging_folder_must_be_ours_and_owner_only() {
        assert!(is_private_dir(true, 1000, 0o40700, 1000));
        assert!(!is_private_dir(true, 1001, 0o40700, 1000));
        assert!(!is_private_dir(true, 1000, 0o40777, 1000));
        assert!(!is_private_dir(true, 1000, 0o40750, 1000));
        assert!(!is_private_dir(false, 1000, 0o120700, 1000));
    }

    #[test]
    fn staging_names_encode_the_nonce_as_hex() {
        assert_eq!(
            staging_name(&[0x00, 0xab, 0x10]),
            "bashboard-update-00ab10"
        );
        assert_ne!(staging_name(&[1; 16]), staging_name(&[2; 16]));
    }

    #[test]
    fn download_events_match_the_plugin() {
        let json = |e| serde_json::to_string(&e).unwrap();
        assert_eq!(
            json(DownloadEvent::Started {
                content_length: Some(5)
            }),
            r#"{"event":"Started","data":{"contentLength":5}}"#
        );
        assert_eq!(
            json(DownloadEvent::Progress { chunk_length: 3 }),
            r#"{"event":"Progress","data":{"chunkLength":3}}"#
        );
        assert_eq!(json(DownloadEvent::Finished), r#"{"event":"Finished"}"#);
    }
}
