# Security

Section numbers are ids shared across `docs/design/`; [the index](README.md#index) maps each to its file.

The app-wide measures are in [section 9 of the README](README.md#9-security). This file covers
the Local Browser pane (4.21), the one pane that runs code the app did not write (9.1), and what a
coding agent may do through `bb db` (9.2) and what it may read from or type into another terminal
through `bb term` (9.3). The Local Browser exists only on Windows, so everything in 9.1 assumes
WebView2.

## 9.1 Local Browser

A Local Browser pane runs whatever page it is pointed at: a dev server's app, a generated report,
or an HTML file someone sent. Every other pane renders data the app parsed itself; this one hands
a page a JavaScript engine. The design gives that page everything a web page normally has and
nothing more, and leans on Chromium and Windows to enforce it wherever they can, so the code we
maintain is a policy and not a sandbox.

### What is protected

In order of harm:

1. **The app.** A page that reached the Tauri IPC bridge could run any app command: spawn shells,
   write files, read Ship tokens.
2. **The shells.** A page that reached the hook receiver's `/cli` path could open panes and type
   into them, one that reached `/ci` could re-run or cancel pipelines (which often deploy) with
   the user's code host credentials, one that reached `/worktree` could create worktrees and
   set off their setup scripts, and one that reached `/db` could query every database the user
   marked for agents and put proposed connections in front of the user, and one that reached
   `/pane` could read what other terminals printed and type into them (9.3). `/size` and `/usage`
   are lesser prizes: a repo's changed-line count, and a forged usage report.
3. **Local files.** A page that could read the disk, and then send what it read off the machine.
4. **Other local services.** Dev servers, the dashboard helper, and anything else on loopback.
5. **The user's attention.** Popups, downloads, prompts, and navigation away from the pane.

### Threats considered

- A dev server page with a compromised dependency.
- A generated report that loads a script from a CDN that serves something it should not.
- A downloaded HTML file written to read nearby files and send them away.
- A page that tries to reach the app's origin, or other loopback services, by navigation or
  DNS rebinding.

Out of scope: a Chromium sandbox escape (patched through WebView2 updates, which Windows delivers
on its own schedule), and malware already running as the user, which can read the disk directly.

### Measures we get without writing them

These come from Chromium, WebView2, or Windows, and hold whatever our code does.

| Measure | What it contains |
| --- | --- |
| Out-of-process frame with site isolation | A cross-origin frame runs in its own sandboxed renderer process, with no OS access and no access to the app's page |
| Same-origin policy and CORS | A page reads only its own origin's responses; other loopback ports are other origins, and none of our servers send CORS headers |
| `sandbox` attribute | No popups, no top navigation, no downloads (`allow-downloads` is not granted) |
| Permissions Policy defaults | Camera, microphone, location, and clipboard reading are off in a frame unless granted, and none are |
| App CSP `frame-src` | The app frames only `http(s)` on `localhost` and `127.0.0.1`; `*.localhost`, and so the release app's own `tauri.localhost` origin, can never be framed |
| CSP on file pages | Chromium enforces the trust level's request allowlist (3.21) on every fetch, subresource, and frame; a page cannot remove a header-delivered policy |
| Mark of the Web | Windows marks files that came from the internet; the core reads that mark, it does not guess |
| SmartScreen | WebView2 checks navigations and downloads against Microsoft's reputation list; nothing here relies on it covering a frame's other requests |

### Measures we enforce

Each rule lives in one place, with tests beside it.

**No channel to the app.** The app injects nothing into a framed page and has no `message`
listener. On Windows, though, WebView2 runs the app's initialization scripts in every frame, so a
framed page does get Tauri's IPC bootstrap with the app's invoke key, and Tauri would answer it:
most commands are refused to a remote origin, but its channel fetch command is not, and it hands
over the app's queued channel payloads, terminal output among them. The guarantee is therefore
that no request from a frame reaches Tauri: every DevTools session the core attaches (each Local
Browser frame, each frame nested in one, any other out-of-process frame, and every worker) fails
requests to `ipc.localhost` at Fetch's Request stage, and only the app's own document passes; in a
debug build the main session does the same for frames that share the app's process. Tauri's
`postMessage` fallback is not delivered from a subframe. A path into Tauri that does not go
through those requests would bypass this, so a Tauri or WebView2 upgrade should be checked
against it (4.21 App IPC). The core reads the frame from outside over the DevTools Protocol (4.21
Design). The scripts it runs in the frame (`history.go` and `location.replace` for a move between
listeners, both in an isolated world the page's script cannot reach, and `location.reload`) are
one-shot evaluations that define nothing a page could later call. The frame's owner is read from
the app's own DOM (`data-browser-pane`), which the page cannot forge.

**No route to the app's origin.** `browser_policy::classify` refuses the app's origin, and the dev
server's port on every loopback host and scheme, for typed addresses, in-frame navigations,
redirects, and nested frames (4.21 Navigation policy).

**Hook receiver.** Every path (`/hook`, `/cli`, `/ci`, `/size`, `/worktree`, `/db`, `/pane`, and `/usage`)
requires the `X-Bashboard-Token` header holding a per-launch random token. A custom header forces a CORS preflight from any other origin, which the receiver
never answers, and the token exists only in pane environments and the core's memory, never in the
page. The file server (3.21) is a separate listener, so a file page is not even same-origin with
the receiver. `/ci` reads freely (run status, failure reports, job logs) but its `rerun` and
`cancel` ops are refused with a 403 unless the `ship.cliWrites` setting is on, which defaults to
off: a pipeline can deploy, so a script or agent in a pane gets no write unless the user turned it
on. The check runs before any code host call. `/worktree` (3.27) runs a repo's setup script
only after the user approves it in the app. `/db` (3.36) is covered in 9.2, and `/pane` (3.37) in 9.3.

**Navigation leaves the frame only by a click.** A document navigation to a non-loopback address is
failed in the frame. From a dev server page an external `http(s)` address opens in the system
browser; from a file page it does not open until the user clicks Open, since a script can put data
in the address (4.21 Navigation policy).

**A Downloaded page never navigates to a local service.** The core asks the file server whether
the frame's current document is on a Downloaded listener, and fails any navigation that page
starts toward a loopback host outside its own listener and token before a request is sent,
including a history traversal (`history.back()`, `history.go(n)`) onto an earlier loopback entry
of its frame, and a popup it asks for there, which the pane would otherwise offer to open. The
pane's own navigations (the address field, Home, a bookmark, Back and Forward) are not the page's
and still leave it. The core marks Back and Forward as the pane's for one traversal to the entry
it read from the frame's history in an isolated world, so replacing `history.go` gains a page
nothing. A traversal the page starts itself passes for the pane's only if it lands on that entry,
or, when the entry is of another origin, if it is the first traversal of any frame in the page to start after the mark and the page
had no traversal of its own refused in the two seconds before (4.21 Navigation policy, File
pages).

**Header rewriting is narrow.** The core removes `X-Frame-Options` and the `frame-ancestors`
directive, and nothing else, only from loopback documents inside a Local Browser frame (4.21
Header rewriting). The rest of a page's CSP stays in force.

**File serving is scoped** (3.21):

- one origin per folder for its Trusted and Local pages, so folders cannot read each other;
- a second origin per folder for its Downloaded pages, so a Downloaded page cannot reach a Trusted
  or Local page's frame, token, or `fetch` in the same folder, and through them its unmarked files
  or its wider egress;
- a file with Mark of the Web never runs as a document in the Trusted and Local origin: that
  listener answers 404 for a marked HTML or XML file, and for a marked SVG file except as an image,
  in the pane's frame and in frames nested in a page alike, and only the pane, never the server,
  moves a page to the Downloaded origin;
- a per-pane random token in every address, so a page that does not know it reads nothing; each
  token is known only on the listener it was made for, so it never carries a page to the other
  origin. A pane's tokens live until it closes (at most 20, the oldest revoked first), so its Back
  and Forward keep working. The longer life exposes nothing new: a token is 128 random bits, it
  appears only in that pane's frame history, every response sends `Referrer-Policy: no-referrer`,
  and no other origin can read the frame's history, so a page learns no token but its own;
- an exact `Host` check against DNS rebinding;
- canonicalized paths that must stay under the mount root, with no dot segments, no alternate data
  streams, and no directory listings;
- a drive root or the home folder mounts the single file, not the folder;
- `GET` and `HEAD` only, besides the CSP report path;
- `nosniff`, `Cross-Origin-Resource-Policy: same-origin`, and no CORS headers;
- the trust level's CSP on every HTML, SVG, XML, and JavaScript response, so a framed SVG file or
  a worker is held to the page's egress list, and no service worker scripts;
- the Downloaded origin serves only files that carry Mark of the Web.

**Egress follows trust** (3.21 Trust levels). Reading local files and sending data out is the
combination that does harm, so a page outside a trusted folder may load from its own mount and
known CDNs, and anything else waits for the user to allow that host. A refused request is reported
to the pane, which names the host, so a page that wants a legitimate API is one click from working
and a page that wants to leak data is visible doing it. A Downloaded page never reaches a loopback
service through its policy or a navigation, even with an allowed-hosts or CDN-hosts entry for one:
the core drops every source that could match this machine from a Downloaded page's CSP, the pane
offers no Allow for a loopback host there, and the bridge refuses the page's navigations to one. On a Local page, Allow for a loopback host names it as a service
on this computer, with its port, and asks first.

### What is deliberately not done

**No heuristic detection.** The pane does not inspect request bodies or score pages as malicious. A
leak and a legitimate API call look the same on the wire, a heuristic is easy to slip past, and a
check that sometimes works teaches the user to trust it. Containment by origin, path, and egress
list holds whatever the page's intent.

**No script injection into pages.** Patching page APIs (removing `RTCPeerConnection`, wrapping
`fetch`) would mean running our code in the page's world, where the page can see and undo it, and
would break the rule that a framed page has no contact with the app.

### Known gaps

- **Trusted pages and allowed hosts.** A page in a trusted folder, or one whose host was allowed,
  can send anything its mount serves to that host. That is what trust means; folder-sized mounts
  keep the reach to that folder.
- **WebRTC.** CSP does not govern `RTCPeerConnection`, so a Local or Downloaded page could send
  data through a STUN or TURN server of its choosing. Closing this needs either a WebView2 switch
  that turns WebRTC off for the whole app or script injection, and both cost more than the risk
  here, which needs a page written specifically to use it.
- **Loopback by DNS.** CSP matches names, not resolved addresses, so an allowed host whose DNS
  answers with `127.0.0.1` reaches this machine from a Downloaded page.
- **DNS prefetch.** CSP does not govern `<link rel="dns-prefetch">`, so a page can make the
  machine resolve a name it picks, which leaks a few bytes to whoever runs that name's DNS server.
- **Downloaded pages share their folder's Downloaded origin.** Two Downloaded pages from one
  folder can reach each other's frames and read each other's marked files. In the Downloads folder
  that means a Downloaded page can read the other downloads, since they carry the mark too; it
  cannot send them anywhere without an Allow the user confirmed.
- **Marked subresources in a Local page.** A Local page that loads a marked script, stylesheet, or
  image gets it, and a marked script runs with the Local page's authority. The Local page chose to
  load it, as it would a script from a CDN.
- **Allowed hosts are per folder.** A host allowed on a folder's Local page also applies to its
  Downloaded pages, and the reverse, since both read one `localBrowser.allowedHosts` entry. A page
  opened directly from the home folder or a drive root has an entry of its own.
- **Dev server pages** carry no trust levels: their CSP is the dev server's own. The server
  decides what it exposes, and the pane frames it as it is (4.21).

## 9.2 Database agent access

`bb db` (3.36) lets an agent in a pane hand the Database pane a connection and query the ones the
user opened to agents. The agent may be driven by text the user did not write (a file it read, a
web page, a tool result), so the design assumes it can ask for anything and limits what a request
can do. In order of harm: a password leaking, a database read or changed that the user did not
offer, and the pane pointed at a host the agent chose.

**Passwords stay in the core.** A password reaches the core only from the connection dialog's
field, from a repo config file the core reads itself, or from the standard input of `bb db add`;
`bb` never accepts a connection string or password as an argument, since it would sit in the
process list and the shell's history. The core holds it in a `Secret` (wiped when dropped) in the
proposal or the credential store (3.35), and the page sees only `passwordFound`. The route's
error messages never repeat request text (serde's own can quote a value), a connect's errors have
the password scrubbed, and no answer carries a password: `import --list` says "password found"
and nothing more. A query on a connection whose password the core does not hold fails with an error
rather than prompting, so an agent cannot reach the prompt either.

**The user saves every connection.** `bb db add` and `bb db import` only propose: the connection
dialog opens prefilled and nothing is saved until the user presses Save, so an agent cannot point
the pane at a host by itself. A proposal never turns on agent access (the box is off in every
draft, and an Update keeps the saved connection's setting), and a proposed `prod` connection
starts read only. A proposal left alone for 10 minutes is cancelled and its password wiped.

**Agent access is per connection.** `bb db list` and `bb db query` see only connections whose
`agentAccess` is true, which only the dialog sets, with a warning beside the box. A lookup by
keywords searches no other connection, a lookup by name or id that reaches one fails, and no
lookup error repeats the argument, since an agent may pass a connection string there. `bb db open`
reaches every saved connection, but returns only its name, id, and tag: the results show in the
user's pane, and `--run` takes only what `bb db query` would, so an agent can neither read nor write
through it. Each query runs on a session of its own, with `database.rowLimit`
and `database.queryTimeoutSeconds` applied, so it cannot hold or disturb a pane's transaction.

**Read only is enforced by the engine only on SQLite.** A SQLite file opens with
`SQLITE_OPEN_READ_ONLY`. PostgreSQL's and MySQL's sessions start read only, but a script can turn that off,
so the core refuses scripts the classifier counts as writes (a data-modifying CTE included) and, for
PostgreSQL, statements starting `SET`, `RESET`, `BEGIN`, `START`, `COMMIT`, `ROLLBACK`, `END`,
`DO`, or `CALL`, any use of `set_config`, and any `U&` Unicode-escaped name or string, which can
spell a function name past a text match; for MySQL, statements starting `SET`, `START`, `BEGIN`,
`COMMIT`, `ROLLBACK`, `CALL`, `PREPARE`, or `EXECUTE`. SQL Server has no read-only mode, so only the classifier
guards it. The classifier is a seatbelt, not a parser, and misses a write hidden in a function call
or dynamic SQL. The real guarantee is the database login: tick agent access only for a login with
read rights, and expect everything that login can read to land in the agent's context.

**Query history records what agents ran.** The core keeps each connection's last 500 queries in
`query-history/<connectionId>.jsonl` in the config folder (3.36), including every `bb db query` run
(marked as the agent's), and a Database pane lists them. The files hold the SQL text in plain form,
as `queries/` already holds each pane's editor text, so a literal typed into a query, such as an
email address or an id, is on disk until the connection is removed or its history cleared. They hold
no passwords, no result rows, and no connection string, only the text that was run, its database,
its row count, its first error (cut to 300 characters), and its time. The files are created readable
by the user only, and a refused run, such as a write an agent tried, is recorded too, so the history
shows what each agent asked of each connection.

**The route.** `/db` is admitted like `/ci`: the per-launch token and a live pane header, 403 and
404 otherwise, with a body cap of 1 MiB for long scripts.

## 9.3 Reading and typing into terminals

`bb term read` and `bb term send` (3.13, 3.37) let an agent in one pane read another terminal's
output and type into it. The agent may be driven by text the user did not write, and a terminal
can hold what the user would not hand over: a production session, a build log with a token in it,
a shell logged in as someone with more rights than the agent has. In order of harm: commands run
in a shell the user did not offer, a session or its secrets read, and one agent steered by
another.

**A terminal is closed to agents unless it is open.** A terminal is open when a `bb` command
opened it, since the agent that ran `bb term -- <command>` could already type that command and
chose the terminal's contents, or when the user turned on **Let agents read and type here** in its
title strip menu. The toggle is per terminal, off by default, saved with the workspace, and shown
as an "agents" marker on the strip while it is on; on a terminal a `bb` command opened it is
checked and cannot be turned off, since that terminal is the agent's own. Opening a saved layout
never carries the access: it opens shells the user starts, whatever the tab it was saved from
allowed. A refusal says that the terminal is closed to agents and how the user can open it.

**An agent session is never typed into.** `bb term send` is refused into a terminal whose pty runs
a coding agent session, even with the toggle on, since text typed there is a prompt for an agent
that acts under its own permissions, and one agent could steer another. The core takes the roster's
word for it (3.3), merged over what the page reports, so the page cannot clear the flag. `bb term
read` of such a terminal follows the toggle like any other.

**A pane never reaches itself.** The calling pane is the pty named by the header admission checked,
and a read or send that resolves to the same pty is refused, so an agent cannot type into its own
input or read back its own output.

**The core decides.** The page reports each terminal's flags in its snapshot (3.37), and the core
applies the rules for every `read` and `send`; nothing in a request can name a different caller or
waive a rule. A bad pane argument is a 400 and a refusal a 403. No error repeats the pane argument
or the text sent, because an agent may pass a secret in either, and serde's own messages, which can
quote a value, are replaced by a field name. `bb term send -` reads the text from standard input,
up to the route's 1 MiB, so it stays out of the process list and the shell history.

**What a read exposes.** `read` returns up to 2000 lines of the terminal's retained output (3.1),
escape sequences removed, all of which lands in the agent's context. Ticking the toggle is
consent to everything that terminal has printed, and it stays in force until the user clears it,
or until the pane closes.

**The other `/pane` operations** do what the user could do in the window. `bb ship pr`, `bb
containers logs`, and `bb scratch` select a pull request, open a container's logs, and write into a
scratch pad. Text written into a pad is the user's to review: Send pastes a pad into a terminal
without pressing Enter (4.15). `bb browse --shot` writes the pane's page, as drawn, to a PNG under
the user's temp folder (4.21), which any process of that user can read until the capture is
pruned, a day later; it captures only a Local Browser pane, whose pages are loopback pages (9.1),
and anything the app draws over the pane at that moment, a dialog included, is in the image.

**The route.** `/pane` is admitted like `/db`: the per-launch token and a live pane header, 403
and 404 otherwise, and a body cap of 1 MiB. An operation that waits on the window answers 504 when
the window does not reply, so a hung page costs the caller one error.
