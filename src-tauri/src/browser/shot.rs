//! Captures a Local Browser pane's page to a PNG (docs/design/browser.md section 4.21), for an
//! agent to look at. Chromium refuses `Page.captureScreenshot` on an out-of-process iframe's own
//! session ("Command can only be executed on top-level targets"), so the capture runs on the main
//! session, the app's own page, clipped to the pane's iframe. The page composites its
//! out-of-process frames, so the clip shows the framed page as the user sees it, including
//! anything the app draws over the frame at that moment.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::BrowserState;

/// A captured page.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub path: PathBuf,
    /// False when the page was still loading at the deadline and was captured as it stood.
    pub loaded: bool,
}

const PREFIX: &str = "shot-";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const POLL: Duration = Duration::from_millis(100);
/// `frameStoppedLoading` fires at the load event, before the compositor has drawn the frame and
/// often before a script-built page has rendered.
const SETTLE: Duration = Duration::from_millis(250);
/// A minimized or hidden window may never draw a frame, so the capture itself is bounded too.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// Where a pane's frame stands, from the bridge's registry.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Load {
    /// No pane has attached under this id.
    NoPane,
    /// The pane exists but its frame has not attached a session yet.
    NoPage,
    Loading,
    Loaded,
}

fn load_state(state: &BrowserState, pane_id: &str) -> Load {
    let reg = state.lock();
    if !reg.channels.contains_key(pane_id) {
        return Load::NoPane;
    }
    match reg
        .sessions
        .values()
        .find(|b| b.pane_id == pane_id && !b.nested)
    {
        None => Load::NoPage,
        Some(b) if b.loading => Load::Loading,
        Some(_) => Load::Loaded,
    }
}

/// Polls `probe` until the page has loaded or `timeout` passes. A pane just opened may not have
/// attached yet, so a missing pane or page is waited on too, and only an error at the deadline.
/// Ok(false) is a page still loading at the deadline, which is captured anyway.
fn wait_for_load(timeout: Duration, mut probe: impl FnMut() -> Load) -> Result<bool, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let load = probe();
        if load == Load::Loaded {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return match load {
                Load::NoPane => Err("no Local Browser pane has that id".into()),
                Load::NoPage => Err("no page is loaded in this pane".into()),
                _ => Ok(false),
            };
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Captures the page in the Local Browser pane `pane_id` (the workspace's `v<n>` id, which is the
/// bridge's pane id) to a PNG in the screenshots folder, waiting up to `timeout` for it to finish
/// loading. Blocks the calling thread, so never call it on the main thread: the capture itself
/// runs there.
pub fn capture_pane(
    app: &tauri::AppHandle,
    pane_id: &str,
    timeout: Duration,
) -> Result<Shot, String> {
    #[cfg(windows)]
    {
        use tauri::Manager;
        let state = app.state::<BrowserState>().inner().clone();
        let loaded = wait_for_load(timeout, || load_state(&state, pane_id))?;
        std::thread::sleep(SETTLE);
        let window = app
            .get_webview_window("main")
            .ok_or_else(|| "the app window is not open".to_string())?;
        let png = win::grab(&window, pane_id)?;
        let path = write_shot(&screenshots_dir(), pane_id, &png, SystemTime::now())
            .map_err(|e| format!("could not save the screenshot: {e}"))?;
        Ok(Shot { path, loaded })
    }
    #[cfg(not(windows))]
    {
        let _ = (app, pane_id, timeout);
        Err(super::NOT_WINDOWS.into())
    }
}

fn screenshots_dir() -> PathBuf {
    std::env::temp_dir().join("bashboard").join("screenshots")
}

/// `shot-<pane>-<ms>.png`, with the pane id reduced to characters safe in any file name.
fn file_name(pane_id: &str, now: SystemTime) -> String {
    let pane: String = pane_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ms = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{PREFIX}{pane}-{ms}.png")
}

/// Deletes this module's own screenshots older than a day; nothing else in the folder.
fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(PREFIX) || !name.ends_with(".png") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > MAX_AGE));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn write_shot(dir: &Path, pane_id: &str, png: &[u8], now: SystemTime) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    prune(dir, now);
    let path = dir.join(file_name(pane_id, now));
    std::fs::write(&path, png)?;
    Ok(path)
}

/// Run in the app's own document over the main session: the pane's iframe content box, cut to
/// the viewport, in page coordinates. The id is matched through `dataset` rather than a selector
/// so no id can break out of one.
fn rect_expression(pane_id: &str) -> String {
    let id = serde_json::to_string(pane_id).unwrap_or_else(|_| "\"\"".into());
    format!(
        "(() => {{ const f = [...document.querySelectorAll('iframe[data-browser-pane]')]\
         .find((e) => e.dataset.browserPane === {id}); \
         if (!f) return {{ found: false }}; \
         if (!f.checkVisibility()) return {{ found: true, visible: false }}; \
         const r = f.getBoundingClientRect(); \
         const left = r.left + f.clientLeft, top = r.top + f.clientTop; \
         const x = Math.max(left, 0), y = Math.max(top, 0); \
         const right = Math.min(left + f.clientWidth, innerWidth); \
         const bottom = Math.min(top + f.clientHeight, innerHeight); \
         return {{ found: true, visible: right > x && bottom > y, \
         x: x + scrollX, y: y + scrollY, width: right - x, height: bottom - y }}; }})()"
    )
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Clip {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn clip_from(v: &Value) -> Result<Clip, String> {
    if v["found"].as_bool() != Some(true) {
        return Err("the pane's frame is not in the window".into());
    }
    let num = |k: &str| v[k].as_f64().unwrap_or(0.0);
    let clip = Clip {
        x: num("x"),
        y: num("y"),
        width: num("width"),
        height: num("height"),
    };
    if v["visible"].as_bool() != Some(true) || clip.width < 1.0 || clip.height < 1.0 {
        return Err("the pane is not on screen; show it and try again".into());
    }
    Ok(clip)
}

fn capture_params(clip: Clip) -> Value {
    serde_json::json!({
        "format": "png",
        "clip": { "x": clip.x, "y": clip.y, "width": clip.width, "height": clip.height, "scale": 1 },
    })
}

/// Standard base64 with padding, as CDP returns binary data.
fn decode_base64(s: &str) -> Result<Vec<u8>, String> {
    fn value(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a') as u32 + 26),
            b'0'..=b'9' => Some((c - b'0') as u32 + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let body = bytes
        .strip_suffix(b"==")
        .or_else(|| bytes.strip_suffix(b"="))
        .unwrap_or(&bytes);
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in body {
        let v = value(c).ok_or_else(|| "the capture was not valid base64".to_string())?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::browser::win::{call_then, with_core};

    /// The pane's frame as PNG bytes, measured and captured on the main session.
    pub(super) fn grab(window: &tauri::WebviewWindow, pane_id: &str) -> Result<Vec<u8>, String> {
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        let expression = rect_expression(pane_id);
        with_core(window, move |core| {
            let main = core.clone();
            call_then(
                core,
                "",
                "Runtime.evaluate",
                serde_json::json!({ "expression": expression, "returnByValue": true }),
                Box::new(move |r| {
                    let clip = match r.and_then(|v| clip_from(&v["result"]["value"])) {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    };
                    call_then(
                        &main,
                        "",
                        "Page.captureScreenshot",
                        capture_params(clip),
                        Box::new(move |r| {
                            let _ = tx.send(r.and_then(|v| {
                                v["data"]
                                    .as_str()
                                    .map(str::to_string)
                                    .ok_or_else(|| "the capture returned no image".to_string())
                            }));
                        }),
                    );
                }),
            );
        })?;
        let data = rx
            .recv_timeout(CAPTURE_TIMEOUT)
            .map_err(|_| "the window did not draw the page in time".to_string())??;
        decode_base64(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bashboard-shot-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn file_names_carry_the_pane_and_time_and_stay_safe() {
        let at = UNIX_EPOCH + Duration::from_millis(1_765_200_000_123);
        assert_eq!(file_name("v3", at), "shot-v3-1765200000123.png");
        assert_eq!(file_name("../v3:x", at), "shot-___v3_x-1765200000123.png");
    }

    #[test]
    fn writing_a_shot_prunes_only_old_screenshots() {
        let dir = temp("prune");
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        let aged = |name: &str, age: Duration| {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(now - age).unwrap();
            p
        };
        let old = aged("shot-v1-1.png", MAX_AGE + Duration::from_secs(60));
        let fresh = aged("shot-v1-2.png", Duration::from_secs(60));
        let other = aged("notes.png", MAX_AGE * 2);
        let path = write_shot(&dir, "v2", b"\x89PNG", now).unwrap();
        assert!(!old.exists());
        assert!(fresh.exists());
        assert!(other.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"\x89PNG");
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("shot-v2-"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(decode_base64("iVBO\nRw0K").unwrap(), b"\x89PNG\r\n");
        assert!(decode_base64("Zm9v!").is_err());
    }

    #[test]
    fn the_clip_is_the_frame_on_screen() {
        let v = json!({ "found": true, "visible": true, "x": 10.5, "y": 20, "width": 300, "height": 200 });
        assert_eq!(
            clip_from(&v).unwrap(),
            Clip {
                x: 10.5,
                y: 20.0,
                width: 300.0,
                height: 200.0
            }
        );
        let params = capture_params(clip_from(&v).unwrap());
        assert_eq!(params["format"], "png");
        assert_eq!(params["clip"]["scale"], 1);
        assert!(clip_from(&json!({ "found": false }))
            .unwrap_err()
            .contains("not in the window"));
        assert!(clip_from(&json!({ "found": true, "visible": false }))
            .unwrap_err()
            .contains("not on screen"));
        let empty =
            json!({ "found": true, "visible": true, "x": 0, "y": 0, "width": 0, "height": 5 });
        assert!(clip_from(&empty).is_err());
        assert!(clip_from(&Value::Null).is_err());
    }

    #[test]
    fn the_rect_expression_quotes_the_pane_id() {
        let e = rect_expression("v1\"); alert(1); (\"");
        assert!(e.contains(r#"=== "v1\"); alert(1); (\"")"#));
        assert!(e.contains("data-browser-pane"));
    }

    #[test]
    fn waiting_ends_at_load_or_reports_why_at_the_deadline() {
        let mut seen = vec![Load::NoPane, Load::NoPage, Load::Loading, Load::Loaded].into_iter();
        assert_eq!(
            wait_for_load(Duration::from_secs(5), || seen.next().unwrap()),
            Ok(true)
        );
        let short = Duration::from_millis(30);
        assert_eq!(wait_for_load(short, || Load::Loading), Ok(false));
        assert!(wait_for_load(short, || Load::NoPage)
            .unwrap_err()
            .contains("no page"));
        assert!(wait_for_load(short, || Load::NoPane)
            .unwrap_err()
            .contains("no Local Browser pane"));
    }

    #[test]
    fn a_pane_frame_counts_as_loading_until_it_stops() {
        let state = BrowserState::default();
        assert_eq!(load_state(&state, "v1"), Load::NoPane);
        state
            .lock()
            .channels
            .insert("v1".into(), tauri::ipc::Channel::new(|_| Ok(())));
        assert_eq!(load_state(&state, "v1"), Load::NoPage);
        state.lock().sessions.insert(
            "S".into(),
            super::super::Binding::new("v1".into(), "F".into(), false),
        );
        assert_eq!(load_state(&state, "v1"), Load::Loading);
        let mut reg = state.lock();
        let b = reg.sessions.get_mut("S").unwrap();
        super::super::translate("Page.frameStoppedLoading", &json!({ "frameId": "F" }), b);
        drop(reg);
        assert_eq!(load_state(&state, "v1"), Load::Loaded);
        let mut reg = state.lock();
        let b = reg.sessions.get_mut("S").unwrap();
        super::super::translate("Page.frameStartedLoading", &json!({ "frameId": "F" }), b);
        drop(reg);
        assert_eq!(load_state(&state, "v1"), Load::Loading);
    }
}
