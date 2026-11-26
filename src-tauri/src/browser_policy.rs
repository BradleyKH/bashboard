//! URL and header policy for Local Browser frames (docs/design/browser.md section 4.21). Pure,
//! so the CDP bridge and `bb browse` share one definition of "loopback".

use tauri::Url;

/// What a Local Browser frame may do with a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlClass {
    /// Loopback http or https that is not the app itself: load it in the frame.
    Allowed,
    /// Non-loopback http(s): never framed, but fine to hand to the system browser.
    External,
    /// Anything else (other schemes, `*.localhost`, the app's own origin).
    Refused,
}

const LOOPBACK_HOSTS: [&str; 2] = ["localhost", "127.0.0.1"];

fn parse(url: &str) -> Option<Url> {
    Url::parse(url.trim()).ok()
}

fn loopback_host(u: &Url) -> bool {
    u.host_str().is_some_and(|h| LOOPBACK_HOSTS.contains(&h))
}

/// Hosts the dev server can be reached on. `[::1]` is never framed, but the debug app is served
/// from it on Windows, and the other loopback hosts reach the same server.
fn app_host(u: &Url) -> bool {
    loopback_host(u) || u.host_str() == Some("[::1]")
}

fn has_userinfo(u: &Url) -> bool {
    !u.username().is_empty() || u.password().is_some()
}

/// True for http or https on `localhost` or `127.0.0.1`, any port, without userinfo. These
/// match the app's `frame-src`; WebView2 does not accept an IPv6 host there, so `[::1]` is out.
pub fn is_loopback_url(url: &str) -> bool {
    parse(url).is_some_and(|u| {
        matches!(u.scheme(), "http" | "https") && !has_userinfo(&u) && loopback_host(&u)
    })
}

/// True when `url` reaches the app's own dev server. Every loopback host on the app's port
/// counts, since `localhost`, `127.0.0.1`, and `[::1]` can all reach the same Vite server.
pub fn is_app_origin(url: &str, app_origin: &str) -> bool {
    let (Some(u), Some(app)) = (parse(url), parse(app_origin)) else {
        return false;
    };
    if u.scheme() == app.scheme()
        && u.host_str() == app.host_str()
        && u.port_or_known_default() == app.port_or_known_default()
    {
        return true;
    }
    app_host(&app) && app_host(&u) && u.port_or_known_default() == app.port_or_known_default()
}

/// Hosts that resolve to this machine but are not on the allowed list; never sent to the
/// system browser as "external".
fn local_looking_host(u: &Url) -> bool {
    let Some(host) = u.host_str() else {
        return true;
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    let d = host.trim_end_matches('.');
    d == "localhost" || d.ends_with(".localhost")
}

/// Classifies a document URL for a Local Browser frame. `app_origin` is the app's own origin
/// when it is served over loopback (debug builds), or `None`.
pub fn classify(url: &str, app_origin: Option<&str>) -> UrlClass {
    let Some(u) = parse(url) else {
        return UrlClass::Refused;
    };
    if app_origin.is_some_and(|app| is_app_origin(url, app)) {
        return UrlClass::Refused;
    }
    if is_loopback_url(url) {
        return UrlClass::Allowed;
    }
    if matches!(u.scheme(), "http" | "https") && !has_userinfo(&u) && !local_looking_host(&u) {
        return UrlClass::External;
    }
    UrlClass::Refused
}

/// True when a Downloaded page whose own listener and token are `scope`
/// (`http://127.0.0.1:<port>/<token>/`) asks its frame for `url` on a loopback host outside that
/// scope (docs/design/security.md section 9.1). Its CSP keeps its requests off loopback, but CSP
/// has no say over where the page navigates its own frame, and a navigation is a GET.
pub fn leaves_downloaded_scope(url: &str, scope: &str) -> bool {
    let Some(u) = parse(url) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    if !crate::browser_files::trust::is_loopback_host(host) {
        return false;
    }
    let Some(s) = parse(scope) else {
        return true;
    };
    !(u.scheme() == s.scheme()
        && u.host_str() == s.host_str()
        && u.port_or_known_default() == s.port_or_known_default()
        && !has_userinfo(&u)
        && u.path().starts_with(s.path()))
}

/// True for a `Page.frameStartedNavigating` `navigationType` that moves through session history,
/// which reaches a frame without a `frameRequestedNavigation`.
pub fn is_history_traversal(navigation_type: &str) -> bool {
    matches!(
        navigation_type,
        "historySameDocument" | "historyDifferentDocument"
    )
}

/// True when `a` and `b` parse and share scheme, host, and port.
pub fn same_origin(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (parse(a), parse(b)) else {
        return false;
    };
    a.origin() == b.origin() && a.origin().is_tuple()
}

/// True for a request to Tauri's IPC endpoint. On Windows, WebView2 runs the app's initialization
/// scripts, invoke key included, in every frame, so a framed page can call it unless the bridge
/// fails the request (docs/design/security.md section 9.1).
pub fn is_ipc_url(url: &str) -> bool {
    parse(url).is_some_and(|u| u.host_str() == Some("ipc.localhost"))
}

/// Drops the `frame-ancestors` directive from a CSP header value, keeping the rest. A header may
/// carry several comma-separated policies. Returns `None` when nothing is left.
pub fn strip_frame_ancestors(value: &str) -> Option<String> {
    let policies: Vec<String> = value
        .split(',')
        .map(|policy| {
            policy
                .split(';')
                .map(str::trim)
                .filter(|d| {
                    !d.is_empty()
                        && !d
                            .split_ascii_whitespace()
                            .next()
                            .is_some_and(|n| n.eq_ignore_ascii_case("frame-ancestors"))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .filter(|p| !p.is_empty())
        .collect();
    (!policies.is_empty()).then(|| policies.join(", "))
}

/// Rewrites response headers so the document can render in a frame. Returns `None` when no
/// header blocks framing, so the caller can let the response through untouched. The body handed
/// back to Chromium is already decoded, so encoding and length headers go too.
pub fn unframe_headers(headers: &[(String, String)]) -> Option<Vec<(String, String)>> {
    let blocks = |name: &str, value: &str| {
        name.eq_ignore_ascii_case("x-frame-options")
            || (is_csp(name) && strip_frame_ancestors(value).as_deref() != Some(value.trim()))
    };
    if !headers.iter().any(|(n, v)| blocks(n, v)) {
        return None;
    }
    let mut out = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "x-frame-options" | "content-encoding" | "content-length" | "transfer-encoding"
        ) {
            continue;
        }
        if is_csp(name) {
            if let Some(v) = strip_frame_ancestors(value) {
                out.push((name.clone(), v));
            }
            continue;
        }
        out.push((name.clone(), value.clone()));
    }
    Some(out)
}

fn is_csp(name: &str) -> bool {
    name.eq_ignore_ascii_case("content-security-policy")
        || name.eq_ignore_ascii_case("content-security-policy-report-only")
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "http://localhost:1420";

    #[test]
    fn origins_compare_scheme_host_and_port() {
        let page = "http://127.0.0.1:5200/";
        assert!(same_origin(page, "http://127.0.0.1:5200/c#x"));
        assert!(same_origin("http://localhost/", "http://localhost:80/x"));
        for other in [
            "http://127.0.0.1:8000/",
            "http://localhost:5200/",
            "https://127.0.0.1:5200/",
        ] {
            assert!(!same_origin(page, other), "{other}");
        }
        assert!(!same_origin("about:blank", "about:blank"));
        assert!(!same_origin("not a url", "http://localhost/"));
    }

    #[test]
    fn ipc_requests_by_host() {
        for u in [
            "http://ipc.localhost/plugin%3A__TAURI_CHANNEL__%7Cfetch",
            "https://ipc.localhost/pty_write",
            "http://IPC.localhost/x",
        ] {
            assert!(is_ipc_url(u), "{u}");
        }
        for u in [
            "http://localhost:3000/ipc.localhost",
            "http://ipc.localhost.example.com/",
            "http://tauri.localhost/",
            "ipc://localhost/x",
        ] {
            assert!(!is_ipc_url(u), "{u}");
        }
    }

    #[test]
    fn history_traversals_by_navigation_type() {
        assert!(is_history_traversal("historyDifferentDocument"));
        assert!(is_history_traversal("historySameDocument"));
        for other in ["differentDocument", "sameDocument", "reload", "restore", ""] {
            assert!(!is_history_traversal(other));
        }
    }

    #[test]
    fn loopback_forms() {
        for u in [
            "http://localhost:5173/",
            "http://localhost/",
            "http://127.0.0.1:8080/x?y#z",
            "http://LOCALHOST:3000",
            "https://localhost:7001/",
            "https://127.0.0.1:5001/x",
        ] {
            assert!(is_loopback_url(u), "{u}");
            assert_eq!(classify(u, Some(APP)), UrlClass::Allowed, "{u}");
        }
    }

    #[test]
    fn not_loopback() {
        for u in [
            "http://user@localhost:5173/",
            "https://user@localhost:7001/",
            "http://a:b@127.0.0.1/",
            "http://foo.localhost:5173/",
            "https://foo.localhost:5173/",
            "http://tauri.localhost/",
            "https://tauri.localhost/",
            "http://localhost.evil.com/",
            "http://127.0.0.2/",
            "http://[::1]:3000/",
            "file:///C:/x",
            "ws://localhost:5173/",
            "javascript:alert(1)",
            "not a url",
        ] {
            assert!(!is_loopback_url(u), "{u}");
        }
    }

    #[test]
    fn classification() {
        assert_eq!(classify("http://tauri.localhost/", None), UrlClass::Refused);
        assert_eq!(
            classify("http://foo.localhost:3000/", None),
            UrlClass::Refused
        );
        assert_eq!(classify("https://localhost:3000/", None), UrlClass::Allowed);
        assert_eq!(classify("https://tauri.localhost/", None), UrlClass::Refused);
        assert_eq!(classify("http://127.0.0.2/", None), UrlClass::Refused);
        assert_eq!(classify("http://0.0.0.0:3000/", None), UrlClass::Refused);
        assert_eq!(classify("http://[::1]:3000/", None), UrlClass::Refused);
        assert_eq!(classify("file:///C:/x", None), UrlClass::Refused);
        assert_eq!(
            classify("http://localhost.evil.com/", None),
            UrlClass::External
        );
        assert_eq!(classify("https://example.com/", None), UrlClass::External);
        assert_eq!(classify("http://example.com/", None), UrlClass::External);
        assert_eq!(
            classify("https://user@example.com/", None),
            UrlClass::Refused
        );
    }

    #[test]
    fn app_origin_refused_on_every_loopback_host() {
        for u in [
            "http://localhost:1420/",
            "http://127.0.0.1:1420/x",
            "https://localhost:1420/",
        ] {
            assert!(is_app_origin(u, APP), "{u}");
            assert_eq!(classify(u, Some(APP)), UrlClass::Refused, "{u}");
        }
        assert!(!is_app_origin("http://localhost:1421/", APP));
        assert_eq!(classify("http://localhost:1420/", None), UrlClass::Allowed);
        assert!(is_app_origin(
            "http://tauri.localhost/x",
            "http://tauri.localhost"
        ));
    }

    #[test]
    fn app_origin_on_ipv6_loopback_covers_every_loopback_host() {
        const V6: &str = "http://[::1]:1420/";
        for u in [
            "http://localhost:1420/",
            "http://127.0.0.1:1420/x",
            "https://localhost:1420/",
            "http://[::1]:1420/",
        ] {
            assert!(is_app_origin(u, V6), "{u}");
            assert_eq!(classify(u, Some(V6)), UrlClass::Refused, "{u}");
        }
        assert!(is_app_origin("http://[::1]:1420/", APP));
        for u in ["http://localhost:5173/", "http://127.0.0.1:3000/"] {
            assert!(!is_app_origin(u, V6), "{u}");
            assert_eq!(classify(u, Some(V6)), UrlClass::Allowed, "{u}");
        }
    }

    #[test]
    fn downloaded_pages_keep_to_their_own_scope() {
        let scope = "http://127.0.0.1:5200/abc/";
        for u in [
            "http://127.0.0.1:5200/abc/other.html",
            "http://127.0.0.1:5200/abc/sub/x.html?q=1#h",
            "https://example.com/",
            "http://localhost.evil.com/",
            "file:///C:/x.html",
            "not a url",
        ] {
            assert!(!leaves_downloaded_scope(u, scope), "{u}");
        }
        for u in [
            "http://127.0.0.1:8000/",
            "http://127.0.0.1:5200/def/other.html",
            "http://127.0.0.1:5200/abcd/x",
            "http://127.0.0.1:5200/",
            "https://127.0.0.1:5200/abc/x",
            "http://user@127.0.0.1:5200/abc/x",
            "http://localhost:5200/abc/x",
            "http://LOCALHOST:3000/",
            "http://api.localhost/",
            "http://127.0.0.2:80/",
            "http://127.1/",
            "http://0.0.0.0:3000/",
            "http://[::1]:3000/",
        ] {
            assert!(leaves_downloaded_scope(u, scope), "{u}");
        }
    }

    #[test]
    fn strips_only_frame_ancestors() {
        assert_eq!(strip_frame_ancestors("frame-ancestors 'none'"), None);
        assert_eq!(
            strip_frame_ancestors("default-src 'self'; Frame-Ancestors 'none'; img-src *")
                .as_deref(),
            Some("default-src 'self'; img-src *")
        );
        assert_eq!(
            strip_frame_ancestors("frame-ancestors 'self', script-src 'self'").as_deref(),
            Some("script-src 'self'")
        );
    }

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn unframe_rewrites_only_when_needed() {
        assert_eq!(
            unframe_headers(&h(&[
                ("content-type", "text/html"),
                ("content-security-policy", "script-src 'self'")
            ])),
            None
        );
        let out = unframe_headers(&h(&[
            ("Content-Type", "text/html"),
            ("X-Frame-Options", "DENY"),
            ("Content-Encoding", "gzip"),
            ("Content-Length", "10"),
            ("Set-Cookie", "a=1"),
            ("Set-Cookie", "b=2"),
            (
                "Content-Security-Policy-Report-Only",
                "frame-ancestors 'none'; script-src 'self'",
            ),
        ]))
        .unwrap();
        assert_eq!(
            out,
            h(&[
                ("Content-Type", "text/html"),
                ("Set-Cookie", "a=1"),
                ("Set-Cookie", "b=2"),
                ("Content-Security-Policy-Report-Only", "script-src 'self'"),
            ])
        );
        let csp_only =
            unframe_headers(&h(&[("content-security-policy", "frame-ancestors 'none'")])).unwrap();
        assert!(csp_only.is_empty());
    }
}
