//! Local Browser bridge (docs/design/browser.md section 4.21): drives each Local Browser iframe
//! over the WebView2 DevTools Protocol through the host API, so the bridge injects nothing into the
//! framed page. The main session auto-attaches every out-of-process iframe as its own session;
//! a session whose frame is owned by a `data-browser-pane` iframe is bound to that pane and its
//! events are translated into `BrowserEvent`s on the pane's channel.
//!
//! Only WebView2 hosts the bridge, so off Windows the commands answer with an error and the
//! CDP translation below is reached only by its tests.
#![cfg_attr(not(windows), allow(dead_code))]

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;

use crate::browser_policy::{self, UrlClass};

mod chords;
mod shot;

pub use shot::{capture_pane, Shot};

/// Console and exception text beyond this many bytes is cut, so one huge log line can't flood
/// the channel.
const MAX_TEXT: usize = 10 * 1024;

/// Refused Downloaded-page navigations a frame remembers until their requests pause.
const MAX_REFUSED: usize = 16;

/// How long the pane's own Back or Forward stays expected. `history.go` starts its navigation
/// within a task, so a mark older than this is stale and must not excuse the page's own traversal.
const TRAVERSAL_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Where the pane's own traversal is expected to land, learned before it starts.
#[derive(Debug, Clone, PartialEq)]
enum TraversalTarget {
    /// The core undoing an error page, which runs in the error page's document.
    Any,
    /// A same-origin entry, whose address the Navigation API names.
    Url(String),
    /// An entry the Navigation API hides, so one of another origin than the frame's page.
    OtherOrigin,
}

#[derive(Debug, Clone)]
struct PaneTraversal {
    until: std::time::Instant,
    target: TraversalTarget,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrowserEvent {
    Navigated {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// On an error page, the address that failed to load.
        #[serde(skip_serializing_if = "Option::is_none")]
        unreachable_url: Option<String>,
    },
    NavigatedInPage {
        url: String,
    },
    Title {
        title: String,
    },
    Blocked {
        url: String,
        external: bool,
        /// A Downloaded page asked for a loopback address outside its own scope.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        downloaded: bool,
    },
    Console {
        level: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        timestamp: f64,
    },
    Exception {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        timestamp: f64,
    },
    Request {
        request_id: String,
        url: String,
        method: String,
        resource_type: String,
        headers: Value,
        timestamp: f64,
    },
    Response {
        request_id: String,
        status: u64,
        status_text: String,
        mime_type: String,
        headers: Value,
        timestamp: f64,
    },
    Finished {
        request_id: String,
        encoded_length: f64,
        timestamp: f64,
    },
    Failed {
        request_id: String,
        error_text: String,
        canceled: bool,
        timestamp: f64,
    },
    LoadState {
        loading: bool,
    },
    /// The page asked for a new window, which the frame's sandbox refused. `external` is a
    /// non-loopback address; `user_gesture` is a click rather than a script's own `window.open`.
    Popup {
        url: String,
        external: bool,
        user_gesture: bool,
    },
    /// The file a file page was served from changed on disk (docs/design/browser.md section 3.21).
    FileChanged,
    /// A file page's request that its CSP refused, from the page's CSP report.
    EgressBlocked {
        host: String,
        directive: String,
        url: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct ResponseBody {
    pub body: String,
    pub base64: bool,
}

/// One attached iframe session bound to a pane.
#[derive(Debug, Clone)]
struct Binding {
    pane_id: String,
    /// The OOPIF's root frame id, which equals its target id.
    frame_id: String,
    /// Wall clock minus CDP's monotonic network clock, in ms, learned from `requestWillBeSent`.
    clock_offset_ms: Option<f64>,
    /// A hard reload turned the cache off; turn it back on once the page stops loading.
    restore_cache: bool,
    /// A navigation the frame asked for that policy refuses, already reported as `Blocked`.
    blocked: Option<String>,
    /// The frame is on the error page a blocked navigation left and is going back.
    restoring: bool,
    /// The frame shows a `chrome-error://` page, whose title is not the page's.
    error_page: bool,
    /// A frame inside the framed page, attached only so its documents are policed; it sends the
    /// pane no events.
    nested: bool,
    /// The frame has shown a page, so an error page can be undone by going back to it.
    has_page: bool,
    /// Back or Forward was asked for and has not committed yet.
    traversing: bool,
    /// The document the frame last committed, the source of the navigations it asks for.
    page_url: Option<String>,
    /// Loopback addresses a Downloaded page asked for, already reported, for the Fetch path to
    /// refuse. Several, since a page can ask again before the first request pauses.
    refused: Vec<String>,
    /// The address `browser_replace` sends the frame to: the core's own navigation, which the
    /// frame reports as one it asked for.
    replacing: Option<String>,
    /// A history traversal the pane started (`browser_history`, or the core undoing an error
    /// page), until when it is expected, and where it lands.
    pane_traversal: Option<PaneTraversal>,
    /// When the page's own traversal out of its Downloaded scope was last refused. A page that
    /// tries one may be racing the pane's Back, so it voids a mark whose target is unknown.
    page_traversal_refused: Option<std::time::Instant>,
    /// The root frame is loading a document, between `frameStartedLoading` and
    /// `frameStoppedLoading`. A pane's frame starts out loading: it attaches paused, before its
    /// first document has loaded, and that load's `frameStartedLoading` may come before
    /// `Page.enable` does.
    loading: bool,
}

impl Binding {
    fn new(pane_id: String, frame_id: String, nested: bool) -> Self {
        Self {
            pane_id,
            frame_id,
            clock_offset_ms: None,
            restore_cache: false,
            blocked: None,
            restoring: false,
            error_page: false,
            nested,
            has_page: false,
            traversing: false,
            page_url: None,
            refused: Vec::new(),
            replacing: None,
            pane_traversal: None,
            page_traversal_refused: None,
            loading: !nested,
        }
    }

    fn expect_traversal(&mut self, now: std::time::Instant, target: TraversalTarget) {
        self.pane_traversal = Some(PaneTraversal {
            until: now + TRAVERSAL_GRACE,
            target,
        });
    }

    /// True when the traversal now starting toward `url` is the one the pane started. Page script
    /// can start its own traversal inside the grace period, so the target must match: a known
    /// address exactly, which leaves the mark in place for the pane's own traversal when it does
    /// not; an unknown one only off the page's origin, and only when the page has not just been
    /// refused a traversal of its own. Any other traversal spends the mark.
    fn take_traversal(&mut self, now: std::time::Instant, url: &str) -> bool {
        let Some(mark) = self.pane_traversal.take() else {
            return false;
        };
        if now > mark.until {
            return false;
        }
        match &mark.target {
            TraversalTarget::Any => true,
            TraversalTarget::Url(to) => {
                let hit = without_fragment(to) == without_fragment(url);
                if !hit {
                    self.pane_traversal = Some(mark);
                }
                hit
            }
            TraversalTarget::OtherOrigin => {
                let racing = self
                    .page_traversal_refused
                    .is_some_and(|at| now.saturating_duration_since(at) <= TRAVERSAL_GRACE);
                !racing
                    && !self
                        .page_url
                        .as_deref()
                        .is_some_and(|page| browser_policy::same_origin(page, url))
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<String, Binding>,
    channels: HashMap<String, Channel<BrowserEvent>>,
    focused: Option<String>,
    /// The chords of the keybindings the front end accepts, in `normalize_chord` form; None
    /// until it reports them.
    chords: Option<HashSet<String>>,
}

impl Registry {
    fn session_for_pane(&self, pane_id: &str) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, b)| b.pane_id == pane_id && !b.nested)
            .map(|(s, _)| s.clone())
    }

    /// The document the pane's own frame shows, for its Downloaded scope.
    fn page_url(&self, pane_id: &str) -> Option<String> {
        self.sessions
            .values()
            .find(|b| b.pane_id == pane_id && !b.nested)
            .and_then(|b| b.page_url.clone())
    }

    /// True, and forgotten, when the pane's Downloaded page asked for `url` and was refused.
    fn take_refused(&mut self, pane_id: &str, url: &str) -> bool {
        self.sessions
            .values_mut()
            .filter(|b| b.pane_id == pane_id && !b.nested)
            .any(|b| {
                let at = b
                    .refused
                    .iter()
                    .position(|u| without_fragment(u) == without_fragment(url));
                at.map(|i| b.refused.remove(i)).is_some()
            })
    }

    /// True, and forgotten, when the pane's frame already reported `url` as blocked, so the
    /// Fetch path does not report the same navigation twice.
    fn take_blocked(&mut self, pane_id: &str, url: &str) -> bool {
        self.sessions
            .values_mut()
            .filter(|b| b.pane_id == pane_id)
            .any(|b| {
                let hit = b
                    .blocked
                    .as_deref()
                    .is_some_and(|u| without_fragment(u) == without_fragment(url));
                if hit {
                    b.blocked = None;
                }
                hit
            })
    }
}

#[derive(Default, Clone)]
pub struct BrowserState(Arc<Mutex<Registry>>);

impl BrowserState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forgets every session, channel, and chord report, for a page that reloaded or a WebView
    /// that was rebuilt (docs/design/app.md section 3.22). A stale binding would otherwise
    /// answer `session_for_pane` for a restored pane with a session that no longer exists.
    pub fn reset(&self) {
        *self.lock() = Registry::default();
    }

    /// The pane whose frame holds keyboard focus, if any. A pane that has detached no longer
    /// counts, so a focus report that raced its pane's disposal cannot claim keys.
    pub fn focused_pane_attached(&self) -> Option<String> {
        let reg = self.lock();
        reg.focused.clone().filter(|p| reg.channels.contains_key(p))
    }

    /// Whether the front end accepts a binding on `chord`; true until it has said.
    pub fn accepts_chord(&self, chord: &str) -> bool {
        self.lock()
            .chords
            .as_ref()
            .is_none_or(|c| c.contains(chord))
    }

    pub(crate) fn emit(&self, pane_id: &str, event: BrowserEvent) {
        let channel = self.lock().channels.get(pane_id).cloned();
        if let Some(channel) = channel {
            let _ = channel.send(event);
        }
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn cap(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("...");
    }
    text
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// CDP line numbers are zero-based.
fn line_of(v: &Value) -> Option<u64> {
    v.as_u64().map(|n| n + 1)
}

fn console_level(kind: &str) -> &'static str {
    match kind {
        "warning" => "warn",
        "error" | "assert" => "error",
        "info" => "info",
        "debug" => "debug",
        _ => "log",
    }
}

fn format_arg(arg: &Value) -> String {
    if let Some(s) = arg["value"].as_str() {
        return s.to_string();
    }
    if !arg["value"].is_null() {
        return arg["value"].to_string();
    }
    if let Some(d) = arg["description"].as_str() {
        return d.to_string();
    }
    match arg["type"].as_str() {
        Some("undefined") => "undefined".into(),
        Some(t) => t.to_string(),
        None => String::new(),
    }
}

/// Converts a CDP network `MonotonicTime` (seconds) to ms since the Unix epoch.
fn network_ms(binding: &Binding, monotonic: &Value) -> f64 {
    match (binding.clock_offset_ms, monotonic.as_f64()) {
        (Some(offset), Some(t)) => t * 1000.0 + offset,
        _ => now_ms(),
    }
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// What the bridge does about a navigation event on a pane's own frame.
#[derive(Debug, PartialEq)]
enum Police {
    Pass,
    Block {
        url: String,
        external: bool,
        downloaded: bool,
    },
    /// The frame committed the error page of a navigation policy refuses. `report` is the
    /// `Blocked` event to send, if it has not been sent; `back` returns the frame to its page.
    Restore {
        report: Option<BrowserEvent>,
        back: bool,
    },
}

/// The app's CSP `frame-src` rejects a non-loopback navigation before any request exists, so
/// Fetch never sees it and the frame commits an error page. `frameRequestedNavigation` comes
/// first, which is where a link or script navigation is reported. A server redirect, or Forward
/// onto an entry such a navigation left, is known only by the error page it commits, whose
/// `unreachableUrl` names the refused address. Either way the error page is undone by going back.
///
/// `scope` is the Downloaded scope of the frame's current page, if it is one. The event reports
/// only navigations the frame's own document asks for: the pane navigates by setting the
/// iframe's `src` from the app's document, and Back and Forward are history traversals, neither
/// of which reaches the frame's session as this event. `classify` allows the loopback address a
/// Downloaded page asks for, so it is recorded for the Fetch path to refuse.
///
/// A traversal the page starts itself (`history.back()`, `history.go(n)`) raises no
/// `frameRequestedNavigation` either, so `Page.frameStartedNavigating`, whose `navigationType`
/// names history navigations, polices those: one leaving a Downloaded scope for a loopback address
/// is refused the same way unless the pane marked it as its own.
fn police(
    method: &str,
    p: &Value,
    binding: &mut Binding,
    app_origin: Option<&str>,
    scope: Option<&str>,
) -> Police {
    let root = |frame_id: &Value| frame_id.as_str() == Some(binding.frame_id.as_str());
    match method {
        "Page.frameRequestedNavigation"
            if root(&p["frameId"]) && p["disposition"].as_str() == Some("currentTab") =>
        {
            binding.traversing = false;
            let url = str_of(&p["url"]);
            let core_replace = binding.replacing.take().is_some_and(|to| to == url);
            let class = browser_policy::classify(&url, app_origin);
            if !core_replace
                && scope.is_some_and(|s| browser_policy::leaves_downloaded_scope(&url, s))
            {
                if class == UrlClass::Allowed {
                    if binding.refused.len() >= MAX_REFUSED {
                        binding.refused.remove(0);
                    }
                    binding.refused.push(url.clone());
                } else {
                    binding.blocked = Some(url.clone());
                }
                return Police::Block {
                    url,
                    external: false,
                    downloaded: true,
                };
            }
            match class {
                UrlClass::Allowed => {
                    binding.blocked = None;
                    Police::Pass
                }
                class => {
                    binding.blocked = Some(url.clone());
                    Police::Block {
                        url,
                        external: class == UrlClass::External,
                        downloaded: false,
                    }
                }
            }
        }
        "Page.frameStartedNavigating"
            if root(&p["frameId"])
                && browser_policy::is_history_traversal(
                    p["navigationType"].as_str().unwrap_or_default(),
                ) =>
        {
            let url = str_of(&p["url"]);
            let now = std::time::Instant::now();
            let own = binding.take_traversal(now, &url);
            // Only an address `classify` allows has a request for Fetch to fail; any other one
            // commits an error page, which the frameNavigated arm undoes.
            if own
                || !scope.is_some_and(|s| browser_policy::leaves_downloaded_scope(&url, s))
                || browser_policy::classify(&url, app_origin) != UrlClass::Allowed
            {
                return Police::Pass;
            }
            if binding.refused.len() >= MAX_REFUSED {
                binding.refused.remove(0);
            }
            binding.refused.push(url.clone());
            binding.page_traversal_refused = Some(now);
            Police::Block {
                url,
                external: false,
                downloaded: true,
            }
        }
        // `history.go` walks the tab's joint history, so the pane's Back may move a frame inside
        // the page instead of the pane's frame. A mark of unknown target left behind would then
        // excuse the page's next traversal, which the page can time from its own frame's change.
        "Page.frameStartedNavigating"
            if browser_policy::is_history_traversal(
                p["navigationType"].as_str().unwrap_or_default(),
            ) =>
        {
            if binding
                .pane_traversal
                .as_ref()
                .is_some_and(|m| m.target == TraversalTarget::OtherOrigin)
            {
                binding.pane_traversal = None;
            }
            Police::Pass
        }
        "Page.frameNavigated" if root(&p["frame"]["id"]) => {
            let url = str_of(&p["frame"]["url"]);
            let traversing = std::mem::take(&mut binding.traversing);
            if url.starts_with("chrome-error:") {
                if binding.blocked.take().is_some() {
                    binding.restoring = true;
                    binding.expect_traversal(std::time::Instant::now(), TraversalTarget::Any);
                    return Police::Restore {
                        report: None,
                        back: true,
                    };
                }
                if let Some(failed) = opt_str(&p["frame"]["unreachableUrl"]) {
                    let class = browser_policy::classify(&failed, app_origin);
                    if class != UrlClass::Allowed {
                        binding.restoring = true;
                        // Forward onto a blocked entry was reported when it was first blocked;
                        // only say why nothing happened, without opening it again.
                        let report = BrowserEvent::Blocked {
                            url: failed,
                            external: class == UrlClass::External && !traversing,
                            downloaded: false,
                        };
                        if binding.has_page {
                            binding
                                .expect_traversal(std::time::Instant::now(), TraversalTarget::Any);
                        }
                        // Back from a frame's first entry would leave the frame's own history.
                        return Police::Restore {
                            report: Some(report),
                            back: binding.has_page,
                        };
                    }
                }
            } else if url != "about:blank" {
                binding.has_page = true;
            }
            if !url.starts_with("chrome-error:") {
                binding.page_url = Some(url);
            }
            binding.blocked = None;
            binding.restoring = false;
            Police::Pass
        }
        _ => Police::Pass,
    }
}

fn headers_object(v: &Value) -> Value {
    if v.is_object() {
        v.clone()
    } else {
        Value::Object(Default::default())
    }
}

/// A `Page.windowOpen`, which Chromium raises even when the sandbox blocks the window. Only an
/// address the pane could load or hand to the system browser is reported. `scope` is the
/// Downloaded scope of the frame's page: a loopback address outside it is refused as a navigation
/// would be, since Open here loads the address as the pane's own navigation, beyond policing.
fn popup(p: &Value, app_origin: Option<&str>, scope: Option<&str>) -> Option<BrowserEvent> {
    let url = str_of(&p["url"]);
    let external = match browser_policy::classify(&url, app_origin) {
        UrlClass::Allowed
            if scope.is_some_and(|s| browser_policy::leaves_downloaded_scope(&url, s)) =>
        {
            return Some(BrowserEvent::Blocked {
                url,
                external: false,
                downloaded: true,
            });
        }
        UrlClass::Allowed => false,
        UrlClass::External => true,
        UrlClass::Refused => return None,
    };
    Some(BrowserEvent::Popup {
        url,
        external,
        user_gesture: p["userGesture"].as_bool().unwrap_or(false),
    })
}

/// Translates one child-session CDP event into the events the pane sees. Page events count only
/// for the session's root frame, not frames nested inside the framed page.
fn translate(method: &str, p: &Value, binding: &mut Binding) -> Vec<BrowserEvent> {
    // The error page a blocked navigation left loads its own images; they are not the page's.
    if binding.restoring && method.starts_with("Network.") {
        return Vec::new();
    }
    let root = |frame_id: &Value| frame_id.as_str() == Some(binding.frame_id.as_str());
    match method {
        "Page.frameNavigated" if root(&p["frame"]["id"]) => {
            let url = str_of(&p["frame"]["url"]);
            binding.error_page = url.starts_with("chrome-error:");
            vec![BrowserEvent::Navigated {
                url,
                title: None,
                unreachable_url: opt_str(&p["frame"]["unreachableUrl"]),
            }]
        }
        "Page.navigatedWithinDocument" if root(&p["frameId"]) => {
            vec![BrowserEvent::NavigatedInPage {
                url: str_of(&p["url"]),
            }]
        }
        "Page.frameStartedLoading" if root(&p["frameId"]) => {
            binding.loading = true;
            vec![BrowserEvent::LoadState { loading: true }]
        }
        "Page.frameStoppedLoading" if root(&p["frameId"]) => {
            binding.loading = false;
            vec![BrowserEvent::LoadState { loading: false }]
        }
        "Runtime.consoleAPICalled" => {
            let text = p["args"]
                .as_array()
                .map(|a| a.iter().map(format_arg).collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            let frame = &p["stackTrace"]["callFrames"][0];
            vec![BrowserEvent::Console {
                level: console_level(p["type"].as_str().unwrap_or("log")).into(),
                text: cap(text),
                source: Some("console-api".into()),
                url: opt_str(&frame["url"]),
                line: line_of(&frame["lineNumber"]),
                timestamp: p["timestamp"].as_f64().unwrap_or_else(now_ms),
            }]
        }
        "Runtime.exceptionThrown" => {
            let d = &p["exceptionDetails"];
            let text = opt_str(&d["exception"]["description"])
                .or_else(|| opt_str(&d["text"]))
                .unwrap_or_default();
            vec![BrowserEvent::Exception {
                text: cap(text),
                url: opt_str(&d["url"]),
                line: line_of(&d["lineNumber"]),
                timestamp: p["timestamp"].as_f64().unwrap_or_else(now_ms),
            }]
        }
        "Network.requestWillBeSent" => {
            if let (Some(wall), Some(mono)) = (p["wallTime"].as_f64(), p["timestamp"].as_f64()) {
                binding.clock_offset_ms = Some(wall * 1000.0 - mono * 1000.0);
            }
            vec![BrowserEvent::Request {
                request_id: str_of(&p["requestId"]),
                url: str_of(&p["request"]["url"]),
                method: str_of(&p["request"]["method"]),
                resource_type: p["type"].as_str().unwrap_or("Other").to_string(),
                headers: headers_object(&p["request"]["headers"]),
                timestamp: network_ms(binding, &p["timestamp"]),
            }]
        }
        "Network.responseReceived" => {
            let r = &p["response"];
            vec![BrowserEvent::Response {
                request_id: str_of(&p["requestId"]),
                status: r["status"].as_f64().unwrap_or(0.0) as u64,
                status_text: str_of(&r["statusText"]),
                mime_type: str_of(&r["mimeType"]),
                headers: headers_object(&r["headers"]),
                timestamp: network_ms(binding, &p["timestamp"]),
            }]
        }
        "Network.loadingFinished" => vec![BrowserEvent::Finished {
            request_id: str_of(&p["requestId"]),
            encoded_length: p["encodedDataLength"].as_f64().unwrap_or(0.0),
            timestamp: network_ms(binding, &p["timestamp"]),
        }],
        "Network.loadingFailed" => vec![BrowserEvent::Failed {
            request_id: str_of(&p["requestId"]),
            error_text: str_of(&p["errorText"]),
            canceled: p["canceled"].as_bool().unwrap_or(false),
            timestamp: network_ms(binding, &p["timestamp"]),
        }],
        _ => Vec::new(),
    }
}

/// The Network row for a frame's document as the main session's Fetch sees it. A frame's first
/// document loads before the frame's own session attaches, so its Network events never arrive.
/// Fetch's `networkId` is the Network request id, so the frame's session, when it does report
/// the request, updates this row rather than adding another.
fn fetched_document(p: &Value) -> Vec<BrowserEvent> {
    let Some(request_id) = opt_str(&p["networkId"]) else {
        return Vec::new();
    };
    if !p["responseErrorReason"].is_null() {
        return vec![BrowserEvent::Failed {
            request_id,
            error_text: str_of(&p["responseErrorReason"]),
            canceled: false,
            timestamp: now_ms(),
        }];
    }
    let Some(status) = p["responseStatusCode"].as_u64() else {
        return vec![BrowserEvent::Request {
            request_id,
            url: str_of(&p["request"]["url"]),
            method: str_of(&p["request"]["method"]),
            resource_type: "Document".into(),
            headers: headers_object(&p["request"]["headers"]),
            timestamp: now_ms(),
        }];
    };
    let mut headers = serde_json::Map::new();
    for h in p["responseHeaders"].as_array().into_iter().flatten() {
        headers.insert(str_of(&h["name"]), h["value"].clone());
    }
    let mime_type = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .and_then(|(_, v)| v.as_str())
        .map(|v| v.split(';').next().unwrap_or_default().trim().to_string())
        .unwrap_or_default();
    vec![BrowserEvent::Response {
        request_id,
        status,
        status_text: str_of(&p["responseStatusText"]),
        mime_type,
        headers: Value::Object(headers),
        timestamp: now_ms(),
    }]
}

/// The Console line for a frame inside the framed page that policy kept from loading; unlike the
/// pane's own frame, it opens nothing in the system browser.
fn nested_blocked(url: &str, downloaded: bool) -> BrowserEvent {
    let why = if downloaded {
        "Downloaded pages can't open local services."
    } else {
        "Local Browser loads only localhost and 127.0.0.1."
    };
    BrowserEvent::Console {
        level: "warn".into(),
        text: format!("Blocked a frame from loading {url}: {why}"),
        source: Some("local-browser".into()),
        url: None,
        line: None,
        timestamp: now_ms(),
    }
}

/// Reads `data-browser-pane` from a `DOM.describeNode` result, only for an iframe element.
fn pane_from_node(described: &Value) -> Option<String> {
    let node = &described["node"];
    if !node["nodeName"]
        .as_str()
        .is_some_and(|n| n.eq_ignore_ascii_case("iframe"))
    {
        return None;
    }
    let attrs = node["attributes"].as_array()?;
    attrs
        .chunks(2)
        .find(|kv| kv[0].as_str() == Some("data-browser-pane"))
        .and_then(|kv| kv.get(1)?.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(windows)]
pub use win::init;

#[cfg(windows)]
mod win {
    use super::*;
    use std::rc::Rc;
    use tauri::Manager;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceivedEventArgs2, ICoreWebView2_11,
    };
    use webview2_com::{
        CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    };
    use windows::core::{HSTRING, PWSTR};
    use windows_core::Interface;

    /// The main session is the empty session id.
    const MAIN: &str = "";

    /// Request stage enforces the navigation policy; response stage unframes loopback documents.
    /// The last pattern catches a frame's calls to Tauri's IPC, of every resource type.
    const FETCH_PATTERNS: &str = r#"{"patterns":[{"urlPattern":"*","requestStage":"Request","resourceType":"Document"},{"urlPattern":"*","requestStage":"Response","resourceType":"Document"},{"urlPattern":"*://ipc.localhost/*","requestStage":"Request"}]}"#;

    /// For a frame or worker no pane owns: only its calls to Tauri's IPC are stopped.
    const IPC_PATTERNS: &str =
        r#"{"patterns":[{"urlPattern":"*://ipc.localhost/*","requestStage":"Request"}]}"#;

    /// The main session's patterns. The app's own IPC passes through it too, at about 2 ms a call,
    /// so only a debug build, served from loopback where a same-site frame would share the app's
    /// process and session, has it look at IPC; in a release build every framed page is out of
    /// process (4.21 Design).
    fn main_patterns() -> Value {
        let mut v: Value = serde_json::from_str(FETCH_PATTERNS).unwrap();
        if !cfg!(debug_assertions) {
            if let Some(p) = v["patterns"].as_array_mut() {
                p.retain(|p| p["urlPattern"] != "*://ipc.localhost/*");
            }
        }
        v
    }

    /// Stops IPC calls from a frame or worker the bridge does not otherwise watch, and attaches its
    /// own frames so they are covered too.
    fn guard_ipc(core: &ICoreWebView2, session: &str, frames: bool) {
        call(
            core,
            session,
            "Fetch.enable",
            serde_json::from_str(IPC_PATTERNS).unwrap(),
        );
        if frames {
            auto_attach(core, session);
        }
    }

    type Then = Box<dyn FnOnce(Result<Value, String>)>;

    pub(super) fn call(core: &ICoreWebView2, session: &str, method: &str, params: Value) {
        call_then(core, session, method, params, Box::new(|_| {}));
    }

    pub(super) fn call_then(
        core: &ICoreWebView2,
        session: &str,
        method: &str,
        params: Value,
        then: Then,
    ) {
        let name = method.to_string();
        let then = Rc::new(std::cell::RefCell::new(Some(then)));
        let in_handler = then.clone();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, result| {
                let outcome = if hr.is_ok() {
                    Ok(serde_json::from_str(&result).unwrap_or(Value::Null))
                } else {
                    Err(format!("{name}: {result}"))
                };
                if let Some(t) = in_handler.borrow_mut().take() {
                    t(outcome);
                }
                Ok(())
            }));
        let params = HSTRING::from(params.to_string());
        let r = unsafe {
            if session.is_empty() {
                core.CallDevToolsProtocolMethod(&HSTRING::from(method), &params, &handler)
            } else {
                core.cast::<ICoreWebView2_11>().and_then(|c| {
                    c.CallDevToolsProtocolMethodForSession(
                        &HSTRING::from(session),
                        &HSTRING::from(method),
                        &params,
                        &handler,
                    )
                })
            }
        };
        if let Err(e) = r {
            if let Some(t) = then.borrow_mut().take() {
                t(Err(format!("{method}: {e}")));
            }
        }
    }

    type OnEvent = Rc<dyn Fn(&ICoreWebView2, String, Value)>;

    fn subscribe(core: &ICoreWebView2, event: &str, on: OnEvent) {
        unsafe {
            let receiver = match core.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) {
                Ok(r) => r,
                Err(e) => return eprintln!("browser: no receiver for {event}: {e}"),
            };
            let handler =
                DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    let mut json = PWSTR::null();
                    args.ParameterObjectAsJson(&mut json)?;
                    let params: Value = serde_json::from_str(&take_pwstr(json)).unwrap_or_default();
                    let session =
                        match args.cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>() {
                            Ok(a2) => {
                                let mut sid = PWSTR::null();
                                a2.SessionId(&mut sid)?;
                                take_pwstr(sid)
                            }
                            Err(_) => String::new(),
                        };
                    on(&sender, session, params);
                    Ok(())
                }));
            let mut token = 0i64;
            if let Err(e) = receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) {
                eprintln!("browser: subscribe {event} failed: {e}");
            }
        }
    }

    /// WebView2 hands out CoTaskMem strings the caller frees.
    fn take_pwstr(p: PWSTR) -> String {
        webview2_com::CoTaskMemPWSTR::from(p).to_string()
    }

    struct Ctx {
        state: BrowserState,
        app: tauri::AppHandle,
        /// The app's own origin when served over loopback (debug builds), refused in frames.
        app_origin: Option<String>,
        /// The app's top-level frame id, which equals the page's target id.
        main_frame: std::cell::RefCell<Option<String>>,
    }

    impl Ctx {
        fn files(&self) -> tauri::State<'_, crate::browser_files::FileServerState> {
            self.app.state()
        }
    }

    pub fn init(window: &tauri::WebviewWindow) {
        let state = window.state::<BrowserState>().inner().clone();
        let app = window.app_handle().clone();
        #[cfg(debug_assertions)]
        let app_origin = window
            .config()
            .build
            .dev_url
            .as_ref()
            .map(|u| u.to_string());
        #[cfg(not(debug_assertions))]
        let app_origin: Option<String> = None;
        let _ = window.with_webview(move |webview| {
            let core = match unsafe { webview.controller().CoreWebView2() } {
                Ok(c) => c,
                Err(e) => return eprintln!("browser: WebView2 core unavailable: {e}"),
            };
            arm(
                &core,
                Rc::new(Ctx {
                    state,
                    app,
                    app_origin,
                    main_frame: Default::default(),
                }),
            );
        });
        super::chords::register(window);
    }

    fn arm(core: &ICoreWebView2, ctx: Rc<Ctx>) {
        let c = ctx.clone();
        subscribe(
            core,
            "Target.attachedToTarget",
            Rc::new(move |core, parent, p| on_attached(core, &c, &parent, &p)),
        );
        let c = ctx.clone();
        subscribe(
            core,
            "Target.detachedFromTarget",
            Rc::new(move |_, _, p| {
                c.state
                    .lock()
                    .sessions
                    .remove(p["sessionId"].as_str().unwrap_or_default());
            }),
        );
        let c = ctx.clone();
        subscribe(
            core,
            "Fetch.requestPaused",
            Rc::new(move |core, session, p| on_paused(core, &c, session, p)),
        );
        for event in [
            "Page.frameRequestedNavigation",
            "Page.frameStartedNavigating",
            "Page.frameNavigated",
            "Page.navigatedWithinDocument",
            "Page.frameStartedLoading",
            "Page.frameStoppedLoading",
            "Page.windowOpen",
            "Runtime.consoleAPICalled",
            "Runtime.exceptionThrown",
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.loadingFinished",
            "Network.loadingFailed",
        ] {
            let c = ctx.clone();
            subscribe(
                core,
                event,
                Rc::new(move |core, session, p| on_child_event(core, &c, event, &session, &p)),
            );
        }
        call(core, MAIN, "DOM.enable", Value::Object(Default::default()));
        // The app's own document must never wait on a frame-owner lookup: DOM commands stall
        // while the main frame navigates, so the paused request would never be answered. Learn
        // the main frame id before any interception starts.
        let core2 = core.clone();
        call_then(
            core,
            MAIN,
            "Target.getTargetInfo",
            Value::Object(Default::default()),
            Box::new(move |info| {
                match info {
                    Ok(v) => *ctx.main_frame.borrow_mut() = opt_str(&v["targetInfo"]["targetId"]),
                    Err(e) => return eprintln!("browser: not armed, {e}"),
                }
                // Fetch on the main session catches each iframe's first document, which loads
                // before its own target exists.
                call(&core2, MAIN, "Fetch.enable", main_patterns());
                auto_attach(&core2, MAIN);
            }),
        );
    }

    /// Each out-of-process frame attaches as its own session, paused until it is set up.
    fn auto_attach(core: &ICoreWebView2, session: &str) {
        call(
            core,
            session,
            "Target.setAutoAttach",
            serde_json::json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
        );
    }

    /// Finds the pane that owns a frame by asking the app's DOM for the frame's `<iframe>` and
    /// reading its `data-browser-pane`. The framed page cannot change that attribute, unlike
    /// anything read from inside the frame.
    fn frame_pane(core: &ICoreWebView2, frame_id: &str, then: Box<dyn FnOnce(Option<String>)>) {
        let core2 = core.clone();
        call_then(
            core,
            MAIN,
            "DOM.getFrameOwner",
            serde_json::json!({ "frameId": frame_id }),
            Box::new(move |owner| {
                let Some(node) = owner.ok().and_then(|o| o["backendNodeId"].as_i64()) else {
                    return then(None);
                };
                call_then(
                    &core2,
                    MAIN,
                    "DOM.describeNode",
                    serde_json::json!({ "backendNodeId": node }),
                    Box::new(move |d| then(d.ok().as_ref().and_then(pane_from_node))),
                );
            }),
        );
    }

    fn run(core: &ICoreWebView2, session: &str) {
        call(
            core,
            session,
            "Runtime.runIfWaitingForDebugger",
            Value::Object(Default::default()),
        );
    }

    /// Every auto-attached target starts paused, so each one is resumed whatever happens; only
    /// iframes owned by a Local Browser pane get domains enabled first. A frame attached through a
    /// pane's session sits inside the framed page and is bound to that pane for policing only.
    /// Any other frame or worker has its IPC calls stopped, since it carries Tauri's invoke key.
    fn on_attached(core: &ICoreWebView2, ctx: &Rc<Ctx>, parent: &str, p: &Value) {
        let session = str_of(&p["sessionId"]);
        let target = str_of(&p["targetInfo"]["targetId"]);
        match p["targetInfo"]["type"].as_str() {
            Some("iframe") => {}
            Some("worker" | "shared_worker" | "service_worker") => {
                guard_ipc(core, &session, false);
                return run(core, &session);
            }
            _ => return run(core, &session),
        }
        if !parent.is_empty() {
            let pane = ctx
                .state
                .lock()
                .sessions
                .get(parent)
                .map(|b| b.pane_id.clone());
            if let Some(pane_id) = pane {
                ctx.state
                    .lock()
                    .sessions
                    .insert(session.clone(), Binding::new(pane_id, target, true));
                call(
                    core,
                    &session,
                    "Fetch.enable",
                    serde_json::from_str(FETCH_PATTERNS).unwrap(),
                );
                auto_attach(core, &session);
            } else {
                guard_ipc(core, &session, true);
            }
            return run(core, &session);
        }
        let core2 = core.clone();
        let ctx = ctx.clone();
        let lookup = target.clone();
        frame_pane(
            core,
            &lookup,
            Box::new(move |pane| {
                if let Some(pane_id) = pane {
                    ctx.state
                        .lock()
                        .sessions
                        .insert(session.clone(), Binding::new(pane_id, target, false));
                    let empty = || Value::Object(Default::default());
                    call(&core2, &session, "Runtime.enable", empty());
                    call(&core2, &session, "Network.enable", empty());
                    call(&core2, &session, "Page.enable", empty());
                    call(
                        &core2,
                        &session,
                        "Fetch.enable",
                        serde_json::from_str(FETCH_PATTERNS).unwrap(),
                    );
                    auto_attach(&core2, &session);
                } else {
                    guard_ipc(&core2, &session, true);
                }
                run(&core2, &session);
            }),
        );
    }

    fn continue_request(core: &ICoreWebView2, session: &str, request_id: &Value) {
        call(
            core,
            session,
            "Fetch.continueRequest",
            serde_json::json!({ "requestId": request_id }),
        );
    }

    /// Every paused request is answered exactly once on every path, or the frame (or the app's
    /// own document) hangs.
    fn on_paused(core: &ICoreWebView2, ctx: &Rc<Ctx>, session: String, p: Value) {
        let frame_id = str_of(&p["frameId"]);
        if browser_policy::is_ipc_url(&str_of(&p["request"]["url"])) {
            // Only the app's own document may call the app. Failing the call leaves Tauri's script
            // to retry over `postMessage`, which WebView2 does not deliver from a subframe.
            let app = session.is_empty()
                && ctx
                    .main_frame
                    .borrow()
                    .as_deref()
                    .is_none_or(|m| m == frame_id);
            if app {
                return continue_request(core, MAIN, &p["requestId"]);
            }
            return call(
                core,
                &session,
                "Fetch.failRequest",
                serde_json::json!({ "requestId": p["requestId"], "errorReason": "BlockedByClient" }),
            );
        }
        if session.is_empty() {
            if ctx
                .main_frame
                .borrow()
                .as_deref()
                .is_none_or(|m| m == frame_id)
            {
                return continue_request(core, MAIN, &p["requestId"]);
            }
            let core2 = core.clone();
            let ctx = ctx.clone();
            frame_pane(
                core,
                &frame_id,
                Box::new(move |pane| handle_paused(&core2, &ctx, &session, &p, pane, false)),
            );
        } else {
            // A document for any other frame in a pane's session is a frame inside the page.
            let pane = ctx
                .state
                .lock()
                .sessions
                .get(&session)
                .map(|b| (b.pane_id.clone(), b.nested || b.frame_id != frame_id));
            match pane {
                Some((pane_id, nested)) => {
                    handle_paused(core, ctx, &session, &p, Some(pane_id), nested)
                }
                None => continue_request(core, &session, &p["requestId"]),
            }
        }
    }

    fn handle_paused(
        core: &ICoreWebView2,
        ctx: &Rc<Ctx>,
        session: &str,
        p: &Value,
        pane: Option<String>,
        nested: bool,
    ) {
        let id = &p["requestId"];
        let Some(pane_id) = pane else {
            return continue_request(core, session, id);
        };
        let url = str_of(&p["request"]["url"]);
        let response_stage =
            !p["responseStatusCode"].is_null() || !p["responseErrorReason"].is_null();
        let class = browser_policy::classify(&url, ctx.app_origin.as_deref());
        if session.is_empty() && !nested && class == UrlClass::Allowed {
            for event in fetched_document(p) {
                ctx.state.emit(&pane_id, event);
            }
        }
        if !response_stage {
            // A frame inside a Downloaded page is the page's own doing, so only the pane's frame
            // needs the record of what its page asked for.
            let downloaded = class == UrlClass::Allowed && {
                let mut reg = ctx.state.lock();
                if nested {
                    let page = reg.page_url(&pane_id);
                    drop(reg);
                    page.and_then(|p| ctx.files().downloaded_scope(&p))
                        .is_some_and(|s| browser_policy::leaves_downloaded_scope(&url, &s))
                } else {
                    reg.take_refused(&pane_id, &url)
                }
            };
            if class == UrlClass::Allowed && !downloaded {
                return continue_request(core, session, id);
            }
            // Aborted cancels the navigation and keeps the current page; BlockedByClient would
            // replace the frame with a chrome-error:// page.
            call(
                core,
                session,
                "Fetch.failRequest",
                serde_json::json!({ "requestId": id, "errorReason": "Aborted" }),
            );
            if nested {
                return ctx.state.emit(&pane_id, nested_blocked(&url, downloaded));
            }
            if downloaded || ctx.state.lock().take_blocked(&pane_id, &url) {
                return;
            }
            return ctx.state.emit(
                &pane_id,
                BrowserEvent::Blocked {
                    url,
                    external: class == UrlClass::External,
                    downloaded: false,
                },
            );
        }
        let status = p["responseStatusCode"].as_u64().unwrap_or(0);
        if !p["responseErrorReason"].is_null()
            || (300..400).contains(&status)
            || !browser_policy::is_loopback_url(&url)
        {
            return continue_request(core, session, id);
        }
        let headers: Vec<(String, String)> = p["responseHeaders"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|h| (str_of(&h["name"]), str_of(&h["value"])))
                    .collect()
            })
            .unwrap_or_default();
        let Some(headers) = browser_policy::unframe_headers(&headers) else {
            return continue_request(core, session, id);
        };
        // Chromium checks framing against the original response headers, so editing them with
        // `continueResponse` has no effect; the document has to be fulfilled with new headers.
        let headers: Vec<Value> = headers
            .into_iter()
            .map(|(n, v)| serde_json::json!({ "name": n, "value": v }))
            .collect();
        let phrase = opt_str(&p["responseStatusText"]);
        let (core2, session2, id2) = (core.clone(), session.to_string(), id.clone());
        call_then(
            core,
            session,
            "Fetch.getResponseBody",
            serde_json::json!({ "requestId": id }),
            Box::new(move |body| {
                let body = match body {
                    Ok(b) => b,
                    Err(e) => {
                        eprintln!("browser: {e}");
                        return continue_request(&core2, &session2, &id2);
                    }
                };
                let encoded = if body["base64Encoded"].as_bool() == Some(true) {
                    str_of(&body["body"])
                } else {
                    b64_encode(body["body"].as_str().unwrap_or_default().as_bytes())
                };
                let mut params = serde_json::json!({
                    "requestId": id2, "responseCode": status, "responseHeaders": headers, "body": encoded,
                });
                if let Some(phrase) = phrase {
                    params["responsePhrase"] = phrase.into();
                }
                let (core3, session3, id3) = (core2.clone(), session2.clone(), id2.clone());
                call_then(
                    &core2,
                    &session2,
                    "Fetch.fulfillRequest",
                    params,
                    Box::new(move |r| {
                        if let Err(e) = r {
                            eprintln!("browser: {e}");
                            continue_request(&core3, &session3, &id3);
                        }
                    }),
                );
            }),
        );
    }

    fn on_child_event(core: &ICoreWebView2, ctx: &Rc<Ctx>, method: &str, session: &str, p: &Value) {
        if session.is_empty() {
            return;
        }
        // Looked up outside the registry lock: the file server takes its own.
        let page = matches!(
            method,
            "Page.frameRequestedNavigation" | "Page.frameStartedNavigating" | "Page.windowOpen"
        )
        .then(|| {
            let reg = ctx.state.lock();
            reg.sessions.get(session).and_then(|b| b.page_url.clone())
        })
        .flatten();
        let scope = page.and_then(|u| ctx.files().downloaded_scope(&u));
        let (pane_id, events, restore_cache, step, quiet_title) = {
            let mut reg = ctx.state.lock();
            let Some(binding) = reg.sessions.get_mut(session).filter(|b| !b.nested) else {
                return;
            };
            let step = police(
                method,
                p,
                binding,
                ctx.app_origin.as_deref(),
                scope.as_deref(),
            );
            let events = if matches!(step, Police::Restore { .. }) {
                Vec::new()
            } else if method == "Page.windowOpen" {
                popup(p, ctx.app_origin.as_deref(), scope.as_deref())
                    .into_iter()
                    .collect()
            } else {
                translate(method, p, binding)
            };
            let stopped = matches!(
                events.first(),
                Some(BrowserEvent::LoadState { loading: false })
            );
            let restore = stopped && std::mem::take(&mut binding.restore_cache);
            (
                binding.pane_id.clone(),
                events,
                restore,
                step,
                binding.restoring || binding.error_page,
            )
        };
        match step {
            Police::Pass => {}
            Police::Block {
                url,
                external,
                downloaded,
            } => ctx.state.emit(
                &pane_id,
                BrowserEvent::Blocked {
                    url,
                    external,
                    downloaded,
                },
            ),
            Police::Restore { report, back } => {
                if let Some(event) = report {
                    ctx.state.emit(&pane_id, event);
                }
                // The error page sits in its own history entry; Back returns to the page the
                // frame showed before the blocked navigation.
                if back {
                    call(
                        core,
                        session,
                        "Runtime.evaluate",
                        serde_json::json!({ "expression": "history.back()" }),
                    );
                }
            }
        }
        // An error page's title is the failed host, which the pane must not adopt.
        let wants_title = !quiet_title
            && events.iter().any(|e| {
                matches!(
                    e,
                    BrowserEvent::LoadState { loading: false }
                        | BrowserEvent::NavigatedInPage { .. }
                )
            });
        for event in events {
            ctx.state.emit(&pane_id, event);
        }
        if restore_cache {
            call(
                core,
                session,
                "Network.setCacheDisabled",
                serde_json::json!({ "cacheDisabled": false }),
            );
        }
        if wants_title {
            let ctx = ctx.clone();
            call_then(
                core,
                session,
                "Runtime.evaluate",
                serde_json::json!({ "expression": "document.title", "returnByValue": true }),
                Box::new(move |r| {
                    if let Some(title) = r
                        .ok()
                        .and_then(|v| v["result"]["value"].as_str().map(str::to_string))
                    {
                        ctx.state.emit(&pane_id, BrowserEvent::Title { title });
                    }
                }),
            );
        }
    }

    pub(super) fn with_core(
        window: &tauri::WebviewWindow,
        f: impl FnOnce(&ICoreWebView2) + Send + 'static,
    ) -> Result<(), String> {
        window
            .with_webview(move |webview| {
                if let Ok(core) = unsafe { webview.controller().CoreWebView2() } {
                    f(&core);
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Creates a fresh isolated world in the pane's frame and hands its context id to `then`. Its
    /// globals are its own, so page script cannot have replaced `history.go` or the prototypes
    /// an expression evaluated there uses.
    pub(super) fn isolated_world(
        core: &ICoreWebView2,
        session: &str,
        frame_id: &str,
        then: Box<dyn FnOnce(Result<i64, String>)>,
    ) {
        call_then(
            core,
            session,
            "Page.createIsolatedWorld",
            serde_json::json!({ "frameId": frame_id, "worldName": "bashboard" }),
            Box::new(move |r| {
                then(r.and_then(|v| {
                    v["executionContextId"]
                        .as_i64()
                        .ok_or_else(|| "Page.createIsolatedWorld: no context".to_string())
                }))
            }),
        );
    }

    /// Evaluates `expression` in the isolated world `context` and hands its value to `then`.
    pub(super) fn evaluate_in(
        core: &ICoreWebView2,
        session: &str,
        context: i64,
        expression: String,
        then: Box<dyn FnOnce(Result<Value, String>)>,
    ) {
        call_then(
            core,
            session,
            "Runtime.evaluate",
            serde_json::json!({ "expression": expression, "contextId": context, "returnByValue": true }),
            Box::new(move |r| then(r.map(|v| v["result"]["value"].clone()))),
        );
    }

    pub(super) fn evaluate(
        window: &tauri::WebviewWindow,
        session: String,
        expression: String,
    ) -> Result<(), String> {
        with_core(window, move |core| {
            call(
                core,
                &session,
                "Runtime.evaluate",
                serde_json::json!({ "expression": expression }),
            );
        })
    }

    fn b64_encode(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if c.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if c.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    #[cfg(test)]
    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
    }
}

pub(crate) const NOT_WINDOWS: &str = "the Local Browser needs WebView2 (Windows only)";

fn session_for(state: &BrowserState, pane_id: &str) -> Result<String, String> {
    state
        .lock()
        .session_for_pane(pane_id)
        .ok_or_else(|| "no page is loaded in this pane".to_string())
}

/// The pane's session and its frame's id, for an isolated world in that frame.
fn frame_for(state: &BrowserState, pane_id: &str) -> Result<(String, String), String> {
    let reg = state.lock();
    reg.session_for_pane(pane_id)
        .and_then(|s| {
            let frame = reg.sessions.get(&s)?.frame_id.clone();
            Some((s, frame))
        })
        .ok_or_else(|| "no page is loaded in this pane".to_string())
}

/// Names the entry `history.go(delta)` will land on, from the Navigation API, which lists only
/// the frame's contiguous same-origin entries: `url` is null for an entry of another origin.
fn history_target_expression(delta: i32) -> String {
    format!(
        "(() => {{ const n = window.navigation; if (!n || !n.currentEntry) return {{ api: false }}; \
         const e = n.entries()[n.currentEntry.index + ({delta})]; \
         return {{ api: true, url: e ? e.url : null }}; }})()"
    )
}

fn traversal_target(v: &Value) -> TraversalTarget {
    if v["api"].as_bool() != Some(true) {
        return TraversalTarget::Any;
    }
    match opt_str(&v["url"]) {
        Some(url) => TraversalTarget::Url(url),
        None => TraversalTarget::OtherOrigin,
    }
}

#[tauri::command]
pub fn browser_attach(
    state: tauri::State<'_, BrowserState>,
    pane_id: String,
    on_event: Channel<BrowserEvent>,
) -> Result<(), String> {
    if !cfg!(windows) {
        return Err(NOT_WINDOWS.into());
    }
    state.lock().channels.insert(pane_id, on_event);
    Ok(())
}

#[tauri::command]
pub fn browser_detach(
    state: tauri::State<'_, BrowserState>,
    files: tauri::State<'_, crate::browser_files::FileServerState>,
    pane_id: String,
) {
    files.detach(&pane_id);
    let mut reg = state.lock();
    reg.channels.remove(&pane_id);
    if reg.focused.as_deref() == Some(pane_id.as_str()) {
        reg.focused = None;
    }
}

#[tauri::command]
pub fn browser_focus(state: tauri::State<'_, BrowserState>, pane_id: Option<String>) {
    state.lock().focused = pane_id;
}

/// The `keys` of every keybinding the front end accepts, so a binding it rejects (an unknown
/// action, or `moveFocus` without a direction) never takes a key from the page.
#[tauri::command]
pub fn browser_chords(state: tauri::State<'_, BrowserState>, keys: Vec<String>) {
    state.lock().chords = Some(
        keys.iter()
            .map(|k| crate::settings::normalize_chord(k))
            .collect(),
    );
}

#[tauri::command]
pub fn browser_history(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, BrowserState>,
    pane_id: String,
    delta: i32,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        // Both steps run in an isolated world, so the page cannot redirect the traversal by
        // replacing `history.go`, and the mark names the entry it should reach.
        let (session, frame) = frame_for(&state, &pane_id)?;
        let state = state.inner().clone();
        win::with_core(&window, move |core| {
            let core2 = core.clone();
            win::isolated_world(
                core,
                &session.clone(),
                &frame,
                Box::new(move |context| {
                    let context = match context {
                        Ok(c) => c,
                        Err(e) => return eprintln!("browser: {e}"),
                    };
                    let core3 = core2.clone();
                    win::evaluate_in(
                        &core2,
                        &session.clone(),
                        context,
                        history_target_expression(delta),
                        Box::new(move |target| {
                            let target = match target {
                                Ok(v) => traversal_target(&v),
                                Err(e) => return eprintln!("browser: {e}"),
                            };
                            if let Some(b) = state.lock().sessions.get_mut(&session) {
                                b.traversing = true;
                                b.expect_traversal(std::time::Instant::now(), target);
                            }
                            win::evaluate_in(
                                &core3,
                                &session,
                                context,
                                format!("history.go({delta})"),
                                Box::new(|_| {}),
                            );
                        }),
                    );
                }),
            );
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (window, state, pane_id, delta);
        Err(NOT_WINDOWS.into())
    }
}

/// The script that swaps the frame's current history entry for `to`, only while the frame still
/// shows `from`: a navigation the user made meanwhile is left alone. A one-shot evaluation that
/// defines nothing, so the page gains no channel to the app (docs/design/security.md 9.1).
fn replace_expression(from: &str, to: &str) -> String {
    let from = Value::from(without_fragment(from)).to_string();
    let to = Value::from(to).to_string();
    format!("if (location.href.split('#')[0] === {from}) location.replace({to})")
}

/// Moves the frame from the serving address it landed on to the same file on another listener,
/// replacing the entry: the shared listener's 404 for a Downloaded page would otherwise sit in
/// history behind it, and Back onto it would serve the page forward again (3.21 Requests).
#[tauri::command]
pub fn browser_replace(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, BrowserState>,
    pane_id: String,
    from: String,
    to: String,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let (session, frame) = frame_for(&state, &pane_id)?;
        if let Some(b) = state.lock().sessions.get_mut(&session) {
            b.replacing = Some(to.clone());
        }
        // An isolated world, so the page cannot defeat the guard by replacing `String.prototype.split`.
        let expression = replace_expression(&from, &to);
        win::with_core(&window, move |core| {
            let core2 = core.clone();
            win::isolated_world(
                core,
                &session.clone(),
                &frame,
                Box::new(move |context| match context {
                    Ok(c) => win::evaluate_in(&core2, &session, c, expression, Box::new(|_| {})),
                    Err(e) => eprintln!("browser: {e}"),
                }),
            );
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (window, state, pane_id, from, to);
        Err(NOT_WINDOWS.into())
    }
}

#[tauri::command]
pub fn browser_reload(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, BrowserState>,
    pane_id: String,
    ignore_cache: bool,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let session = session_for(&state, &pane_id)?;
        if ignore_cache {
            if let Some(b) = state.lock().sessions.get_mut(&session) {
                b.restore_cache = true;
            }
            let s = session.clone();
            win::with_core(&window, move |core| {
                win::call(
                    core,
                    &s,
                    "Network.setCacheDisabled",
                    serde_json::json!({ "cacheDisabled": true }),
                );
            })?;
        }
        win::evaluate(&window, session, "location.reload()".into())
    }
    #[cfg(not(windows))]
    {
        let _ = (window, state, pane_id, ignore_cache);
        Err(NOT_WINDOWS.into())
    }
}

#[tauri::command]
pub async fn browser_response_body(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, BrowserState>,
    pane_id: String,
    request_id: String,
) -> Result<ResponseBody, String> {
    #[cfg(windows)]
    {
        let session = session_for(&state, &pane_id)?;
        let (tx, mut rx) = tauri::async_runtime::channel::<Result<ResponseBody, String>>(1);
        win::with_core(&window, move |core| {
            win::call_then(
                core,
                &session,
                "Network.getResponseBody",
                serde_json::json!({ "requestId": request_id }),
                Box::new(move |r| {
                    let _ = tx.try_send(r.map(|v| ResponseBody {
                        body: str_of(&v["body"]),
                        base64: v["base64Encoded"].as_bool().unwrap_or(false),
                    }));
                }),
            );
        })?;
        rx.recv()
            .await
            .unwrap_or_else(|| Err("the page went away".into()))
    }
    #[cfg(not(windows))]
    {
        let _ = (window, state, pane_id, request_id);
        Err(NOT_WINDOWS.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn binding() -> Binding {
        Binding::new("p1".into(), "F".into(), false)
    }

    #[test]
    fn events_serialize_per_contract() {
        let e = BrowserEvent::NavigatedInPage { url: "u".into() };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "navigatedInPage", "url": "u" })
        );
        let e = BrowserEvent::Finished {
            request_id: "1".into(),
            encoded_length: 5.0,
            timestamp: 2.0,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "finished", "requestId": "1", "encodedLength": 5.0, "timestamp": 2.0 })
        );
        let e = BrowserEvent::LoadState { loading: true };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "loadState", "loading": true })
        );
        let e = BrowserEvent::Navigated {
            url: "u".into(),
            title: None,
            unreachable_url: None,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "navigated", "url": "u" })
        );
    }

    #[test]
    fn page_events_only_for_root_frame() {
        let mut b = binding();
        let nav = |id: &str| json!({ "frame": { "id": id, "url": "http://127.0.0.1:5199/p2", "parentId": "APP" } });
        assert_eq!(
            translate("Page.frameNavigated", &nav("F"), &mut b),
            vec![BrowserEvent::Navigated {
                url: "http://127.0.0.1:5199/p2".into(),
                title: None,
                unreachable_url: None,
            }]
        );
        assert!(translate("Page.frameNavigated", &nav("NESTED"), &mut b).is_empty());
        assert_eq!(
            translate(
                "Page.frameStoppedLoading",
                &json!({ "frameId": "F" }),
                &mut b
            ),
            vec![BrowserEvent::LoadState { loading: false }]
        );
    }

    #[test]
    fn blocked_navigation_is_reported_once_and_undone() {
        let mut b = binding();
        let ask = |url: &str, frame: &str| json!({ "frameId": frame, "url": url, "disposition": "currentTab", "reason": "anchorClick" });
        let nav = |url: &str| json!({ "frame": { "id": "F", "url": url } });
        let ext = "https://example.com/#x";
        let req = "Page.frameRequestedNavigation";
        assert_eq!(
            police(
                req,
                &ask("http://127.0.0.1:5199/p2", "F"),
                &mut b,
                None,
                None
            ),
            Police::Pass
        );
        assert_eq!(
            police(req, &ask(ext, "NESTED"), &mut b, None, None),
            Police::Pass
        );
        assert_eq!(
            police(req, &ask(ext, "F"), &mut b, None, None),
            Police::Block {
                url: ext.into(),
                external: true,
                downloaded: false
            }
        );
        let mut reg = Registry::default();
        reg.sessions.insert("S".into(), b.clone());
        assert!(!reg.take_blocked("p2", "https://example.com/"));
        assert!(reg.take_blocked("p1", "https://example.com/"));
        assert!(!reg.take_blocked("p1", "https://example.com/"));

        let error = nav("chrome-error://chromewebdata/");
        assert_eq!(
            police("Page.frameNavigated", &error, &mut b, None, None),
            Police::Restore {
                report: None,
                back: true
            }
        );
        assert!(b.restoring && b.blocked.is_none());
        let back = nav("http://127.0.0.1:5199/p1");
        assert_eq!(
            police("Page.frameNavigated", &back, &mut b, None, None),
            Police::Pass
        );
        assert!(!b.restoring);
        // An unreachable server's error page is not a blocked navigation.
        assert_eq!(
            police("Page.frameNavigated", &error, &mut b, None, None),
            Police::Pass
        );
        assert_eq!(
            police(
                req,
                &ask("http://tauri.localhost/", "F"),
                &mut b,
                None,
                None
            ),
            Police::Block {
                url: "http://tauri.localhost/".into(),
                external: false,
                downloaded: false
            }
        );
    }

    #[test]
    fn a_downloaded_page_never_navigates_to_a_local_service() {
        let mut b = binding();
        let page = "http://127.0.0.1:5200/abc/index.html";
        let scope = Some("http://127.0.0.1:5200/abc/");
        let ask = |url: &str, reason: &str| json!({ "frameId": "F", "url": url, "disposition": "currentTab", "reason": reason });
        let req = "Page.frameRequestedNavigation";
        police(
            "Page.frameNavigated",
            &json!({ "frame": { "id": "F", "url": page } }),
            &mut b,
            None,
            None,
        );
        assert_eq!(b.page_url.as_deref(), Some(page));
        let refused = |url: &str| Police::Block {
            url: url.into(),
            external: false,
            downloaded: true,
        };
        for (url, reason) in [
            ("http://127.0.0.1:8000/", "anchorClick"),
            ("http://localhost:3000/x#y", "scriptInitiated"),
            ("http://127.0.0.1:5200/def/a.html", "metaTagRefresh"),
        ] {
            assert_eq!(
                police(req, &ask(url, reason), &mut b, None, scope),
                refused(url)
            );
        }
        // Already refused addresses outside `classify`'s loopback forms take the error-page path.
        assert_eq!(
            police(
                req,
                &ask("http://[::1]:3000/", "anchorClick"),
                &mut b,
                None,
                scope
            ),
            refused("http://[::1]:3000/")
        );
        assert_eq!(b.blocked.as_deref(), Some("http://[::1]:3000/"));
        // Its own marked siblings and outside sites go as before.
        assert_eq!(
            police(
                req,
                &ask("http://127.0.0.1:5200/abc/b.html", "anchorClick"),
                &mut b,
                None,
                scope
            ),
            Police::Pass
        );
        assert_eq!(
            police(
                req,
                &ask("https://example.com/", "anchorClick"),
                &mut b,
                None,
                scope
            ),
            Police::Block {
                url: "https://example.com/".into(),
                external: true,
                downloaded: false
            }
        );
        // Another page's loopback navigations are untouched.
        assert_eq!(
            police(
                req,
                &ask("http://127.0.0.1:8000/", "anchorClick"),
                &mut b,
                None,
                None
            ),
            Police::Pass
        );
        // The core's own replace is not the page's.
        b.replacing = Some("http://127.0.0.1:5201/abc/index.html".into());
        assert_eq!(
            police(
                req,
                &ask("http://127.0.0.1:5201/abc/index.html", "scriptInitiated"),
                &mut b,
                None,
                scope
            ),
            Police::Pass
        );
        assert!(b.replacing.is_none());

        let mut reg = Registry::default();
        reg.sessions.insert("S".into(), b.clone());
        reg.sessions
            .insert("N".into(), Binding::new("p1".into(), "G".into(), true));
        assert_eq!(reg.page_url("p1").as_deref(), Some(page));
        assert!(!reg.take_refused("p2", "http://127.0.0.1:8000/"));
        assert!(reg.take_refused("p1", "http://localhost:3000/x"));
        assert!(!reg.take_refused("p1", "http://localhost:3000/x"));
        assert!(reg.take_refused("p1", "http://127.0.0.1:8000/"));
        assert!(!reg.take_refused("p1", "http://127.0.0.1:5200/abc/b.html"));

        // The record is bounded.
        for i in 0..40 {
            police(
                req,
                &ask(
                    &format!("http://127.0.0.1:{}/", 9000 + i),
                    "scriptInitiated",
                ),
                &mut b,
                None,
                scope,
            );
        }
        assert_eq!(b.refused.len(), MAX_REFUSED);
        assert_eq!(
            b.refused.last().map(String::as_str),
            Some("http://127.0.0.1:9039/")
        );
    }

    #[test]
    fn traversal_marks_are_spent_once_and_expire() {
        let now = std::time::Instant::now();
        let any = TraversalTarget::Any;
        let mut b = binding();
        assert!(!b.take_traversal(now, "http://127.0.0.1:8000/"));
        b.expect_traversal(now, any.clone());
        assert!(b.take_traversal(now + Duration::from_millis(500), "http://127.0.0.1:8000/"));
        assert!(!b.take_traversal(now, "http://127.0.0.1:8000/"));
        b.expect_traversal(now, any);
        assert!(!b.take_traversal(
            now + TRAVERSAL_GRACE + Duration::from_millis(1),
            "http://127.0.0.1:8000/"
        ));
        assert!(b.pane_traversal.is_none());
    }

    #[test]
    fn a_pane_traversal_excuses_only_the_entry_it_names() {
        let now = std::time::Instant::now();
        let page = "http://127.0.0.1:5200/abc/index.html";
        let on_page = || {
            let mut b = binding();
            b.page_url = Some(page.into());
            b
        };

        // A named entry: another traversal leaves the mark for the pane's own, which spends it.
        let mut b = on_page();
        b.expect_traversal(
            now,
            TraversalTarget::Url("http://127.0.0.1:5200/zzz/a.html".into()),
        );
        assert!(!b.take_traversal(now, "http://127.0.0.1:8000/admin"));
        assert!(!b.take_traversal(now, "http://127.0.0.1:5200/other/"));
        assert!(b.take_traversal(now, "http://127.0.0.1:5200/zzz/a.html#top"));
        assert!(b.pane_traversal.is_none());

        // An entry of another origin: a same-origin traversal is not it, and the mark is spent.
        let mut b = on_page();
        b.expect_traversal(now, TraversalTarget::OtherOrigin);
        assert!(!b.take_traversal(now, "http://127.0.0.1:5200/zzz/"));
        assert!(b.pane_traversal.is_none());
        b.expect_traversal(now, TraversalTarget::OtherOrigin);
        assert!(b.take_traversal(now, "http://127.0.0.1:8000/"));

        // A page that was just refused a traversal of its own may be racing the pane's Back.
        let mut b = on_page();
        b.page_traversal_refused = Some(now - Duration::from_millis(300));
        b.expect_traversal(now, TraversalTarget::OtherOrigin);
        assert!(!b.take_traversal(now, "http://127.0.0.1:8000/"));
        b.page_traversal_refused = Some(now - TRAVERSAL_GRACE - Duration::from_millis(1));
        b.expect_traversal(now, TraversalTarget::OtherOrigin);
        assert!(b.take_traversal(now, "http://127.0.0.1:8000/"));
    }

    #[test]
    fn history_targets_come_from_the_navigation_api() {
        let expr = history_target_expression(-1);
        assert!(expr.contains("n.currentEntry.index + (-1)"), "{expr}");
        assert_eq!(
            traversal_target(&json!({ "api": false })),
            TraversalTarget::Any
        );
        assert_eq!(traversal_target(&Value::Null), TraversalTarget::Any);
        assert_eq!(
            traversal_target(&json!({ "api": true, "url": null })),
            TraversalTarget::OtherOrigin
        );
        assert_eq!(
            traversal_target(&json!({ "api": true, "url": "http://127.0.0.1:5200/abc/" })),
            TraversalTarget::Url("http://127.0.0.1:5200/abc/".into())
        );
    }

    #[test]
    fn a_downloaded_page_never_traverses_to_a_local_service() {
        let page = "http://127.0.0.1:5200/abc/index.html";
        let scope = Some("http://127.0.0.1:5200/abc/");
        let start = |url: &str, kind: &str| json!({ "frameId": "F", "url": url, "navigationType": kind, "loaderId": "L" });
        let started = "Page.frameStartedNavigating";
        let on_page = || {
            let mut b = binding();
            police(
                "Page.frameNavigated",
                &json!({ "frame": { "id": "F", "url": page } }),
                &mut b,
                None,
                None,
            );
            b
        };
        let dev = "http://127.0.0.1:8000/";
        let refused = Police::Block {
            url: dev.into(),
            external: false,
            downloaded: true,
        };
        let traverse = |b: &mut Binding, url: &str| {
            police(
                started,
                &start(url, "historyDifferentDocument"),
                b,
                None,
                scope,
            )
        };

        // The page's own traversal out of its scope is refused and left for Fetch to fail.
        let mut b = on_page();
        assert_eq!(traverse(&mut b, dev), refused);
        let mut reg = Registry::default();
        reg.sessions.insert("S".into(), b.clone());
        assert!(reg.take_refused("p1", dev));

        // The pane's own Back is spent by the first traversal, and only for this pane's frame.
        let mut b = on_page();
        let mut other = Binding::new("p2".into(), "G".into(), false);
        other.expect_traversal(std::time::Instant::now(), TraversalTarget::OtherOrigin);
        b.expect_traversal(std::time::Instant::now(), TraversalTarget::OtherOrigin);
        assert_eq!(traverse(&mut b, dev), Police::Pass);
        assert!(other.pane_traversal.is_some());
        assert_eq!(traverse(&mut b, dev), refused);
        // A stale mark excuses nothing.
        b.pane_traversal = Some(PaneTraversal {
            until: std::time::Instant::now() - Duration::from_secs(1),
            target: TraversalTarget::Any,
        });
        assert_eq!(traverse(&mut b, dev), refused);

        // Back to a named entry does not excuse the page's own traversal elsewhere, which also
        // voids the pane's marks of unknown target for a while.
        let mut b = on_page();
        b.expect_traversal(
            std::time::Instant::now(),
            TraversalTarget::Url("http://127.0.0.1:5200/abc/a.html".into()),
        );
        assert_eq!(traverse(&mut b, dev), refused);
        assert_eq!(
            traverse(&mut b, "http://127.0.0.1:5200/abc/a.html"),
            Police::Pass
        );
        assert!(b.pane_traversal.is_none());
        b.expect_traversal(std::time::Instant::now(), TraversalTarget::OtherOrigin);
        assert_eq!(traverse(&mut b, dev), refused);

        // The pane's Back that moves a frame inside the page spends a mark of unknown target, so
        // the page's traversal timed to follow it is not excused.
        let mut b = on_page();
        b.expect_traversal(std::time::Instant::now(), TraversalTarget::OtherOrigin);
        let child = json!({ "frameId": "C", "url": "http://127.0.0.1:5200/abc/x.html", "navigationType": "historyDifferentDocument", "loaderId": "L2" });
        assert_eq!(police(started, &child, &mut b, None, scope), Police::Pass);
        assert!(b.pane_traversal.is_none());
        assert_eq!(traverse(&mut b, dev), refused);
        // A named target only ever excuses its own address, so it stays for the pane's frame.
        b.expect_traversal(
            std::time::Instant::now(),
            TraversalTarget::Url("http://127.0.0.1:5200/abc/a.html".into()),
        );
        police(started, &child, &mut b, None, scope);
        assert!(b.pane_traversal.is_some());

        // Within the scope, outside loopback, non-traversals, and other pages pass.
        let mut b = on_page();
        for (url, kind, scope) in [
            (
                "http://127.0.0.1:5200/abc/b.html",
                "historyDifferentDocument",
                scope,
            ),
            ("https://example.com/", "historyDifferentDocument", scope),
            (dev, "differentDocument", scope),
            (dev, "reload", scope),
            (dev, "historyDifferentDocument", None),
        ] {
            assert_eq!(
                police(started, &start(url, kind), &mut b, None, scope),
                Police::Pass,
                "{url} {kind}"
            );
        }
        assert!(b.refused.is_empty());
        // Only the pane's root frame.
        let nested = json!({ "frameId": "NESTED", "url": dev, "navigationType": "historyDifferentDocument" });
        assert_eq!(police(started, &nested, &mut b, None, scope), Police::Pass);

        // Undoing an error page is the core's own traversal.
        b.blocked = Some("https://example.com/".into());
        assert!(matches!(
            police(
                "Page.frameNavigated",
                &json!({ "frame": { "id": "F", "url": "chrome-error://chromewebdata/" } }),
                &mut b,
                None,
                None
            ),
            Police::Restore { back: true, .. }
        ));
        assert!(b.pane_traversal.is_some());
    }

    #[test]
    fn popups_report_only_addresses_the_pane_can_open() {
        let open = |url: &str, gesture: bool| {
            popup(&json!({ "url": url, "userGesture": gesture }), None, None)
        };
        assert_eq!(
            serde_json::to_value(open("https://example.com/a", true).unwrap()).unwrap(),
            json!({ "kind": "popup", "url": "https://example.com/a", "external": true, "userGesture": true })
        );
        assert_eq!(
            open("http://localhost:3000/", false),
            Some(BrowserEvent::Popup {
                url: "http://localhost:3000/".into(),
                external: false,
                user_gesture: false,
            })
        );
        assert_eq!(open("about:blank", true), None);
        assert_eq!(open("javascript:alert(1)", true), None);
        assert_eq!(
            popup(
                &json!({ "url": "http://localhost:1420/" }),
                Some("http://localhost:1420"),
                None
            ),
            None
        );

        // A Downloaded page's popup to a local service is refused like its navigation; its own
        // siblings and external addresses are offered as before.
        let scope = Some("http://127.0.0.1:5200/abc/");
        let from_download =
            |url: &str| popup(&json!({ "url": url, "userGesture": true }), None, scope);
        assert_eq!(
            from_download("http://127.0.0.1:3000/api/reset?all=1"),
            Some(BrowserEvent::Blocked {
                url: "http://127.0.0.1:3000/api/reset?all=1".into(),
                external: false,
                downloaded: true,
            })
        );
        assert!(matches!(
            from_download("http://127.0.0.1:5200/abc/b.html"),
            Some(BrowserEvent::Popup {
                external: false,
                ..
            })
        ));
        assert!(matches!(
            from_download("https://example.com/"),
            Some(BrowserEvent::Popup { external: true, .. })
        ));
    }

    #[test]
    fn blocked_events_name_a_downloaded_refusal_only_when_true() {
        let e = BrowserEvent::Blocked {
            url: "u".into(),
            external: false,
            downloaded: true,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "blocked", "url": "u", "external": false, "downloaded": true })
        );
        let e = BrowserEvent::Blocked {
            url: "u".into(),
            external: true,
            downloaded: false,
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "kind": "blocked", "url": "u", "external": true })
        );
        let BrowserEvent::Console { text, .. } = nested_blocked("http://127.0.0.1:8000/", true)
        else {
            panic!("not a console line");
        };
        assert!(text.contains("Downloaded pages can't open local services."));
    }

    #[test]
    fn an_error_page_for_a_refused_address_is_reported_and_undone() {
        let mut b = binding();
        let nav = |url: &str| json!({ "frame": { "id": "F", "url": url } });
        let error = |failed: &str| json!({ "frame": { "id": "F", "url": "chrome-error://chromewebdata/", "unreachableUrl": failed } });
        let fwd = "Page.frameNavigated";
        // A redirect to an outside address on the frame's first page: reported, but no going back.
        assert_eq!(
            police(fwd, &error("https://example.com/"), &mut b, None, None),
            Police::Restore {
                report: Some(BrowserEvent::Blocked {
                    url: "https://example.com/".into(),
                    external: true,
                    downloaded: false
                }),
                back: false
            }
        );
        police(fwd, &nav("http://127.0.0.1:5199/p1"), &mut b, None, None);
        assert!(b.has_page && !b.restoring);
        assert_eq!(
            police(
                fwd,
                &error("http://foo.localhost:5199/"),
                &mut b,
                None,
                None
            ),
            Police::Restore {
                report: Some(BrowserEvent::Blocked {
                    url: "http://foo.localhost:5199/".into(),
                    external: false,
                    downloaded: false
                }),
                back: true
            }
        );
        // Forward onto a blocked entry says so but opens nothing.
        b.traversing = true;
        assert_eq!(
            police(fwd, &error("https://example.com/"), &mut b, None, None),
            Police::Restore {
                report: Some(BrowserEvent::Blocked {
                    url: "https://example.com/".into(),
                    external: false,
                    downloaded: false
                }),
                back: true
            }
        );
        assert!(!b.traversing);
        // A dead loopback port is not blocked.
        assert_eq!(
            police(fwd, &error("http://127.0.0.1:5197/"), &mut b, None, None),
            Police::Pass
        );
    }

    #[test]
    fn console_levels_text_and_cap() {
        let mut b = binding();
        let p = json!({
            "type": "warning", "timestamp": 1000.5,
            "args": [{ "type": "string", "value": "hi" }, { "type": "number", "value": 3 }, { "type": "object", "description": "Object" }, { "type": "undefined" }],
            "stackTrace": { "callFrames": [{ "url": "http://x/", "lineNumber": 9 }] }
        });
        let ev = translate("Runtime.consoleAPICalled", &p, &mut b);
        assert_eq!(
            ev,
            vec![BrowserEvent::Console {
                level: "warn".into(),
                text: "hi 3 Object undefined".into(),
                source: Some("console-api".into()),
                url: Some("http://x/".into()),
                line: Some(10),
                timestamp: 1000.5,
            }]
        );
        let long = "\u{e9}".repeat(MAX_TEXT);
        let p = json!({ "type": "log", "timestamp": 1.0, "args": [{ "type": "string", "value": long }] });
        let BrowserEvent::Console { text, .. } =
            &translate("Runtime.consoleAPICalled", &p, &mut b)[0]
        else {
            panic!()
        };
        assert!(text.len() <= MAX_TEXT + 3 && text.ends_with("..."));
    }

    #[test]
    fn network_timestamps_become_epoch_ms() {
        let mut b = binding();
        let req = json!({
            "requestId": "7", "type": "Fetch", "wallTime": 1_700_000_000.0, "timestamp": 100.0,
            "request": { "url": "http://localhost:1/a", "method": "GET" }
        });
        let BrowserEvent::Request { timestamp, .. } =
            translate("Network.requestWillBeSent", &req, &mut b)[0].clone()
        else {
            panic!()
        };
        assert_eq!(timestamp, 1_700_000_000_000.0);
        let fin = json!({ "requestId": "7", "timestamp": 100.25, "encodedDataLength": 42 });
        assert_eq!(
            translate("Network.loadingFinished", &fin, &mut b),
            vec![BrowserEvent::Finished {
                request_id: "7".into(),
                encoded_length: 42.0,
                timestamp: 1_700_000_000_250.0
            }]
        );
    }

    #[test]
    fn error_pages_name_the_failed_address_and_hide_their_requests() {
        let mut b = binding();
        let error = json!({ "frame": { "id": "F", "url": "chrome-error://chromewebdata/", "unreachableUrl": "http://localhost:5174/x" } });
        assert_eq!(
            translate("Page.frameNavigated", &error, &mut b),
            vec![BrowserEvent::Navigated {
                url: "chrome-error://chromewebdata/".into(),
                title: None,
                unreachable_url: Some("http://localhost:5174/x".into()),
            }]
        );
        assert!(b.error_page);
        b.restoring = true;
        let req = json!({ "requestId": "9", "type": "Image", "request": { "url": "data:image/png;base64,x", "method": "GET" } });
        assert!(translate("Network.requestWillBeSent", &req, &mut b).is_empty());
        b.restoring = false;
        let ok = json!({ "frame": { "id": "F", "url": "http://localhost:5173/" } });
        translate("Page.frameNavigated", &ok, &mut b);
        assert!(!b.error_page);
        assert_eq!(
            translate("Network.requestWillBeSent", &req, &mut b).len(),
            1
        );
    }

    #[test]
    fn fetched_documents_become_network_rows() {
        let req = json!({ "networkId": "N1", "request": { "url": "http://localhost:5173/", "method": "GET", "headers": { "Accept": "text/html" } } });
        let BrowserEvent::Request {
            request_id,
            resource_type,
            headers,
            ..
        } = fetched_document(&req)[0].clone()
        else {
            panic!()
        };
        assert_eq!(
            (request_id.as_str(), resource_type.as_str()),
            ("N1", "Document")
        );
        assert_eq!(headers, json!({ "Accept": "text/html" }));
        let res = json!({ "networkId": "N1", "request": { "url": "http://localhost:5173/" }, "responseStatusCode": 200, "responseStatusText": "OK",
            "responseHeaders": [{ "name": "Content-Type", "value": "text/html; charset=utf-8" }] });
        let BrowserEvent::Response {
            status,
            mime_type,
            headers,
            ..
        } = fetched_document(&res)[0].clone()
        else {
            panic!()
        };
        assert_eq!((status, mime_type.as_str()), (200, "text/html"));
        assert_eq!(
            headers,
            json!({ "Content-Type": "text/html; charset=utf-8" })
        );
        assert!(fetched_document(&json!({ "request": {} })).is_empty());
    }

    #[test]
    fn nested_frames_never_stand_in_for_the_pane() {
        let mut reg = Registry::default();
        reg.sessions
            .insert("N".into(), Binding::new("p1".into(), "NF".into(), true));
        assert_eq!(reg.session_for_pane("p1"), None);
        reg.sessions.insert("S".into(), binding());
        assert_eq!(reg.session_for_pane("p1").as_deref(), Some("S"));
        let BrowserEvent::Console { level, text, .. } =
            nested_blocked("https://example.com/", false)
        else {
            panic!()
        };
        assert_eq!(level, "warn");
        assert!(text.contains("https://example.com/"));
    }

    #[test]
    fn replace_expression_quotes_both_urls_and_guards_on_the_current_page() {
        assert_eq!(
            replace_expression("http://127.0.0.1:5/t/a\"b.html#x", "http://127.0.0.1:6/u/a'b.html"),
            concat!(
                r#"if (location.href.split('#')[0] === "http://127.0.0.1:5/t/a\"b.html") "#,
                r#"location.replace("http://127.0.0.1:6/u/a'b.html")"#,
            )
        );
    }

    #[test]
    fn frame_owner_attribute() {
        let d = json!({ "node": { "nodeName": "IFRAME", "attributes": ["class", "x", "data-browser-pane", "t1"] } });
        assert_eq!(pane_from_node(&d).as_deref(), Some("t1"));
        let d = json!({ "node": { "nodeName": "DIV", "attributes": ["data-browser-pane", "t1"] } });
        assert_eq!(pane_from_node(&d), None);
        let d = json!({ "node": { "nodeName": "IFRAME", "attributes": ["src", "x"] } });
        assert_eq!(pane_from_node(&d), None);
    }
}
