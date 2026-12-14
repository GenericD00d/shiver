# Security

## Reporting a problem

**Please do not open a public issue for a security problem.** Use GitHub's private reporting
instead: **Security → Advisories → Report a vulnerability** on
[this repository](https://github.com/GenericD00d/Shiver/security/advisories/new). That opens a
thread only you and the maintainer can see.

If that is not available to you for any reason, open an ordinary issue saying only that you have
something to report and asking for a way to send it — no details in the issue itself.

Expect a first reply within a week. This is one person's side project, not a company with an
on-call rota, and saying so is more useful than a service level I cannot meet.

## What this project handles

Shiver is a desktop and Android client for [Sharkord](https://github.com/sharkord/sharkord). It
handles session tokens and, by default, passwords; both live in the OS keychain on desktop and in
`EncryptedSharedPreferences` on Android (an encrypted file under a Keystore key), never stored
unencrypted.

**No independent security audit has been done.** The README says so and it is still true. What
exists is a series of internal reviews, listed under [Review history](#review-history), whose
findings were fixed as they were found.

## Trust boundaries

What Shiver does not trust, where it comes in, and what stands in its way. The rules that enforce
each line, and their tests, are in [AGENTS.md](AGENTS.md#rules-that-must-not-break).

| Untrusted | Where it comes in | What guards it |
|---|---|---|
| A server's page: its own client, or anything that server serves | The server's webview | Origin pinning on every navigation; no IPC and no capability; on desktop, commands only from Shiver's own webviews; on Android, no commands while a server page is up |
| What a page reports about itself | The desktop drain, Android's page reads | Size caps, strict parsing, and nothing believed beyond that page's own entry. A reported Disconnect only stops Shiver signing that entry in |
| A server's API answers and socket frames | `shiver_core::probe` and `login`, `sharkord_client` | https only; Mozilla's roots, plus the OS trust store on desktop; no redirects, size caps, text cleaned before it is shown |
| Links a page hands over | `Openings`, `links::decide` | Rationed, from the page on screen only, opened after a native dialog or a site trusted from that same server |
| `sharkord://` links, which any website can send | `deep_link` | They only fill in the add screen, under the same address rules as a typed address |
| Other users of a server running the companion plugin | The plugin's actions | Per-user rate limits, push endpoints vetted and pinned, and no markup from stored text |
| Downloads offered as updates | `tauri-plugin-updater` | A minisign signature checked against the key compiled into the app |

## In scope

Roughly, anything that breaks one of the boundaries Shiver claims:

- **Origin pinning.** A server's page should not be able to navigate its webview somewhere Shiver
  still treats as that server, reach another server's data, or reach Shiver's own core.
- **Credentials.** A session or a password reaching a file, a log, another origin, or a host the
  user did not name.
- **The companion plugin.** It is optional. Its server half runs on the Sharkord server, and the
  endpoint it fetches is supplied by a user, so anything that gets this server to make a request it
  should not is in scope — see the push section of `plugin/server/index.js`, which is where that
  check lives. Its client half runs in the page of everyone on that server, browser users included,
  and draws what users and admins wrote (statuses, role colours): anything that turns that into
  script, or into another user's data, is in scope too.
- **The updater.** Anything that would get code onto a user's machine without a signature that
  verifies against the key built into the binary.
- **The bridge.** It is injected into every Sharkord page and is the only Shiver code that runs on
  a server's origin.

## Out of scope

- **A malicious Sharkord server showing you misleading content.** Shiver renders a server's own
  client; a server can always lie to its own users, even drawing what looks like Shiver's own
  panels inside its page (Shiver's questions about a page — camera, links — are native dialogs).
  What is in scope is that lie reaching *past* that server — to another server, to Shiver's chrome,
  or to the machine.
- **The installers being unsigned.** Known, stated in the README, and a money problem rather than a
  code one.
- **Anything requiring an attacker who can already read or write the app's data directory or the
  OS keychain.** At that point they are running as the user.
- Reports from automated scanners with no working path to an impact.

## Design decisions worth knowing

- **Which certificates a server may use depends on the platform.** On desktop, Shiver's own
  connections (sign-in, the API and the websocket) trust Mozilla's root set and the OS trust store
  (`rustls-tls-native-roots` in `desktop/src-tauri/Cargo.toml`), as the server's page in its
  webview already does, so a server behind a private CA the machine trusts can be signed in to.
  On Android they trust Mozilla's root set only (`rustls-tls-webpki-roots` for the websocket and
  reqwest's `rustls-tls` for http), so a server behind a private CA won't connect there, which is
  also why "could not reach the server" is sometimes a certificate problem. The desktop updater
  brings its own client, which uses the OS trust store; what it downloads must still carry a valid
  signature.
- **https is required everywhere**, with no exemption for localhost or a private address.
- **Server pages cannot call Shiver.** Tauri refuses commands from remote origins, and desktop also
  refuses any command not sent by Shiver's own webviews, which navigate only within Shiver's exact
  origin (no other port on `tauri.localhost`), and which no drop can navigate, so nothing else can
  load under their names. Android reports a new page's origin late,
  so it refuses every command while a server is on screen or being opened, or while a page Shiver
  did not open (a step back through history) is loading on its way home.
- **Camera and microphone go only where you said yes.** On Android and Windows they go only to the
  server page on screen (never a frame from elsewhere inside it), after Shiver has asked you once for
  that server in a dialog the page cannot draw over; a log out or removal forgets the answer. The
  one exception is the microphone for the page holding your call, which may have it again while
  hidden (a call can ask anew), and only once you said yes. A stream a page started on screen keeps
  running when you switch away, as a call must. WebKitGTK on Linux refuses. On Windows, if Shiver
  can't put its camera, microphone and download handlers on a page, it closes the page and says so
  rather than leave WebView2's own answers in charge.
- **A fullscreen page covers Shiver's chrome, so Shiver says whose it is.** On desktop, a page
  that goes truly fullscreen (one click is enough) is stretched over the rail and the bell, and
  could draw a copy of them or of another server's sign-in. So, as browsers do, Shiver shows its
  own notice above the page for four seconds, naming the server's address and how to leave (Esc),
  in a webview the page can't draw over. Pages can't fake fullscreen: the bridge reads the
  browser's own getter, captured before page scripts run.
- **Which server holds your call is each page's own word.** Shiver keeps one call across servers
  from what each page reports about itself, so a server on screen can claim a call it is not in.
  Every other server then refuses to join voice, and the mute shortcut acts on the claimant, until
  you leave that call from the rail; the page cannot claim it again without being on screen. On
  Windows the claim also lets that page ask for the microphone again while hidden, if you said yes
  for it — no more than a page you allowed could do by keeping its stream open from the screen.
- **macOS is not covered yet.** wry grants every page the camera and microphone there, so a macOS
  build must not ship until Shiver answers those requests itself. It needs macOS 14, the first to
  give each server its own data store.
- **Plugins that would reach into server pages run without their scripts.** The dialog and
  notification plugins inject page scripts that replace `alert`, `confirm` and `Notification` in
  every webview; Shiver uses both from Rust only, so neither script is installed.
- **The rail's shortcuts are global only while Shiver is in front.** Ctrl+1…9 and Ctrl+Alt+Up/Down
  are registered as system-wide shortcuts (the keyboard is usually inside a server's webview) for as
  long as Shiver's window is the one in front, and taken back as soon as it is not, so they never
  take those keys from another application. Whether Shiver is in front is read from the system
  (the foreground window, on Windows), never from a page.
- **Sharkord's desktop api is offered to every page, and is the page's word like the rest.** A
  client that speaks it (`desktop/bridge/desktop-api.ts`) hands over its notifications, connection
  state and keyboard shortcuts; nothing in it reaches the core but through the same drain, checked
  and bounded, and a notification still passes Shiver's mutes and level. A page's shortcuts are
  registered system-wide only while its server is the one last shown (as Sharkord's own desktop app
  does), never one of Shiver's own (the mute and rail shortcuts), and a press is told only to that
  page. Its "desktop settings" button opens Shiver's settings only from the page on screen.
- **A `sharkord://` link only fills in the add screen.** Any website can hand Shiver
  `sharkord://add-server?url=…`; the address must be one Shiver would accept typed (https, no
  credentials), and the user still checks the server, sees its name and logo, and signs in. A link
  naming a server already in the rail only opens it.
- **A hidden page cannot download.** On desktop only the page on screen may start a download
  (through WebView2 itself on Windows, Tauri's download hook elsewhere), so a server in the
  background cannot drop files in your Downloads folder.
- **A page cannot open the browser by itself.** Its own navigations off its origin and its new
  windows are refused. A link it hands over (the bridge queues what the user clicks, but a hostile
  page can queue anything, since the bridge shares its script world) is rationed per server, taken
  only from the page on screen, and opened only after the user says yes in a native dialog the page
  cannot draw over, unless they chose to trust that site from that same server (a site trusted from
  one server still asks when another server's page wants it). The dialog names the site first, and
  a link carrying credentials (`https://bank.example@evil.example/`) is refused.
- **Sessions never reach a webview's storage.** A small script that runs before the page's own
  patches `Storage.prototype` so Sharkord's auto-login token and live session are served from
  memory (`shared/web/session.ts`). On desktop it is part of the initialization script; on Android
  the token arrives in a `#shiver-seed=` fragment that the document-start script removes before any
  page script runs, and is only accepted with a key derived from a per-launch secret held in that
  script and the page's origin, so a link cannot seed a session, even one from a server that has seen
  its own key. A URL carrying it is never handed to the browser, and an off-origin redirect
  before the server's first load is refused. It steps aside if the server refuses the token or the
  user signs in on the page; logging out of or removing a server clears what its page stored
  (on Android every account on one address shares that storage, so it is cleared for all of them).
- **What a server's page can learn on Android.** There is one app webview, and the rail is never in
  the server's page: the quick rail, and the menus, settings and direct messages it opens, are drawn
  over it in a WebView of the rail plugin's own, which shares no script world with the page, loads
  only the rail's page from the app's assets (its policy lets it load https pictures, for the avatars
  in the DM list, and nothing else), and has no IPC. It talks to the plugin over a message channel
  offered to its own origin alone; the plugin passes on only its known choices, and calls by
  command name, which the core runs only from its own list for that page (none opens or adds a
  server; those go through Shiver's page). A server's page is handed its own entry's
  settings, mutes, session and push endpoint, and the address of Shiver's page (asking for the rail
  is a navigation there, which the core turns into the quick rail); nothing about other servers. It
  can navigate to Shiver's page, whose fragment can only ask for the rail or the screen for adding a
  server, or open a server (or say it failed) by id; nothing is changed from a URL. The core's
  events (unread counts, push, updates) reach Shiver's page only while it is up, because the one
  webview keeps that page's event listeners after it navigates to a server; the screens over a page
  get them through the rail's channel. A conversation chosen in the DM list over a server's page is
  opened in that page by the user's name, which is all it is told.
- **The plugin's push delivery is pinned.** The endpoint is resolved once, every address is
  checked, and the request is sent over TLS on port 443 to that vetted address with the hostname as
  SNI, so DNS rebinding cannot redirect it. Deliveries in flight are capped server-wide, and the
  queue waiting behind them is bounded.

## Review history

Every review so far has been internal and LLM-assisted, run against the whole tree. None is an
independent audit. Each row's commit is where its findings were fixed.

| Date | Review | Fixed in | What it found |
|---|---|---|---|
| 2026-09-19 | Source review | `bb6c2e9` | 46 findings across the tree |
| 2026-09-21 | Second pass | `210849a`, `f7a40cf` | The second-pass findings, a broken build, a dependency audit that never ran, and 13 inconsistencies |
| 2026-09-23 | Companion plugin | `3e73e9d` | Push delivery made pinned; SSRF gaps closed; row writes serialised |
| 2026-09-25 | In-depth security analysis | `c57214c` | Link dialogs, camera and microphone gating, download gating, the per-launch Android seed key, and more |
| 2026-09-28 | Security review | `31b6e70` | The gaps it found |
| 2026-10-01 | Whole-repo review | `44bf654` | A bridge origin guard; notifications split out |
| 2026-10-06 | Audit | `b44f00c` | Fixed once each finding was verified |
| 2026-10-10 | Review of the 6 October fixes | `23e6a0a` | Four fixes that went too far or not far enough |
| 2026-10-10 | Audit | `cbc672b` | Unread floors that only rose; a background renewal that could sign a logged-out server back in; smaller fixes |
| 2026-11-13 | Review of the four Shiver repos | `46f7bc8` (desktop), the Android Disconnect change (Android) | Sharkord's own in-page Disconnect was undone by Shiver signing straight back in |
| 2026-12-04 | Review of the four Shiver repos, internal and LLM-assisted; read only, nothing was run | `f5cd788`, `80b975a`, `6d73ade`, `661a351`, `42c78fc`, `59e8715`, `0809c01`, `552cb34` | SECURITY.md said Mozilla roots only, while the desktop app also trusts the OS store; a fullscreen page could cover the rail and bell with no notice of whose it was; the WebView2 camera, microphone and download gate failed open; only the desktop updater checked a signature; rules marked as checked by review had no tests; nothing checked the isolation end to end |
