# Changelog

Shiver's apps share one version. The companion plugin's own version is noted where it changed.
Entries up to 0.2.8 were reconstructed from the commit history on 2026-11-13.

## 0.2.16 (2026-12-21)

### Fixed

- Signing in through Shiver with a new username makes an account, and Sharkord 0.0.35 answers that
  with a recovery code, the way to reset a forgotten password. Shiver dropped it; it now shows it, once,
  to be saved. An account made through Shiver 0.2.15 or older can get a new code in Sharkord, under
  User settings > Password.
- Muted channels no longer light up Sharkord's own badges: the dot on the channel list button, which
  stayed until the muted channel was opened, and the count on a collapsed category.
- Android: a channel muted on another device stays muted. The phone took the new list when it
  connected, then its open page handed back the old one, and the channel notified again.
- Muting a channel no longer unmutes one muted on another device since the page loaded. Each change
  wrote the device's whole list to the companion plugin; it now changes only that channel.

## 0.2.15 (2026-12-21)

### Changed

- Checked against Sharkord 0.0.35. The apps work with servers on 0.0.35 and on older releases as
  before, and a conversation a plugin holds with you (new in 0.0.35) is left out of the DM list
  rather than shown without a name; its messages still notify as DMs.
- Companion plugin 0.4.0 is built for Sharkord 0.0.35's plugin SDK 3, which Sharkord requires: a
  0.0.35 server refuses plugin 0.3.2, and a server on 0.0.34 or older refuses 0.4.0. Keep 0.3.2 on
  those servers until they update. Nothing else about the plugin changed.

## 0.2.14 (2026-12-15)

### Fixed

- Android: a server without the companion plugin could still be chosen to wake the phone while it
  was the one on screen, since only background connections checked. The page now reports the
  plugin too, and a server can't be turned on until Shiver knows it has it.

## 0.2.13 (2026-12-14)

### Fixed

- Desktop: muting a channel takes it off the server's badge at once. Its unread messages already
  left, but notifications it had raised before the mute kept counting until they were read. A list
  a page takes from the plugin as it loads now recounts the badge too.
- A channel muted on one device no longer notifies on your others. Each device took the companion
  plugin's mute list only when that server's page loaded, so its background connection, and a phone
  woken while closed, went on notifying from its old list. It now takes the list each time it
  connects.

### Changed

- Android: only a server with the Shiver plugin can be chosen to wake the phone while Shiver is
  closed. Without the plugin nothing ever sent a wake-up, but the distributor (ntfy) still kept a
  topic for it. A server whose plugin is removed is turned off, and its topic dropped, the next time
  Shiver connects to it.

## 0.2.12 (2026-12-13)

### Fixed

- Desktop and Android work with Sharkord 0.0.34's new layout, and still with older servers:
  - Desktop: the bell no longer covers the member-list and search buttons in the header.
  - Desktop: the server menu's "Close Server List" and the settings menu's "Desktop Settings",
    which did nothing in Shiver, are hidden. The rail is always shown and has its own settings.
  - Both: a muted channel's unread count is hidden again, matching Shiver's badges.
  - Android: the back button closes an open voice-channel chat or thread again.

## 0.2.11 (2026-12-13)

### Added

- Android: "Mark all as read" in a server's rail menu, as on the desktop. It clears the server's
  badge, and marks its channels read in Sharkord too when that server is the one on screen.

### Fixed

- Android: editing a message shows the text being edited again, in the composer, which now grows
  with it. On Sharkord 0.0.31 and newer the edit box was hidden under the composer and pushed out
  of line.
- Android: an attachment added to a message can be removed before sending. Its remove button
  showed only on mouse hover.
- Android: picking a reaction from a held message's toolbar now closes the toolbar.
- Desktop: a notification you'd already read no longer comes back unread when the same message
  arrives a second time while a server's page and Shiver's own connection hand over.
- Desktop: a notification from a server whose page is open in the background is marked read once
  you read that channel somewhere else, such as on your phone. It used to stay unread in the bell
  and keep the server's badge up.
- Android: a server's notification goes away once its messages are read somewhere else, such as on
  the desktop or in a browser. It used to stay up as a ghost, and the next notification counted
  those messages again in its "and N more". This includes a notification posted by a push wake-up
  while Shiver was closed.

### Security

- When a server's page goes full screen on desktop, Shiver now shows a notice above it for a few
  seconds naming the server and saying Esc exits, since the page then covers Shiver's rail and
  could draw a copy of it.
- On Windows, if Shiver can't guard a server page's camera, microphone and downloads, it now closes
  the page and says so, instead of opening it with WebView2's own defaults. Opening the server again
  retries.
- `serde_json` 1.0.157 (RUSTSEC-2026-0650: parsing a `Value` from untrusted input could overflow the
  stack; RUSTSEC-2026-0649 and RUSTSEC-2026-0659). Shiver parses servers' answers with it. Lockfile
  only.

## 0.2.10 (2026-12-04)

### Security

- `cookie` 0.18.3 and `url` 2.5.9 (RUSTSEC-2026-0594: private cookie nonces could repeat after a
  fork; RUSTSEC-2026-0592: a stack overflow in `Url::origin()` on nested `blob:` URLs). Lockfile only.

### Changed

- The bridges and the companion plugin are checked against Sharkord 0.0.33 (`scripts/check-sharkord.py`'s
  `SHARKORD_REF`). Nothing they rely on changed, and the desktop api is the same.

## 0.2.9 (2026-11-14)

### Changed

- CI runs on fixed runner images (`ubuntu-24.04`, `windows-2025`) with a pinned Android NDK
  (30.0.16248370), and fails if a Tauri CLI update changes the generated Android Gradle plugin,
  Kotlin or Gradle versions, so the build can't change while the repo doesn't.
- The dependency audit (`cargo audit`, `bun audit`) runs weekly as well as on every push, in its own workflow (`.github/workflows/audit.yml`), so an advisory published while nothing is pushed still shows up. The Shiver standard is at version 2 for this.
- Android checks the key on a session seed with HMAC-SHA256 instead of a plain SHA-256 of the
  secret and the origin.
- The Android plugins' build files use `kotlin { compilerOptions }` instead of the deprecated
  `kotlinOptions`, ahead of AGP 10.
- The docs follow the Shiver standard ([docs/standards.md](docs/standards.md)): `AGENTS.md` is the
  entry point for agents, and SECURITY.md has a trust-boundaries table and a review history.
  `scripts/check-docs.py` checks the structure in CI, and `scripts/check.sh` runs every local check.
- `scripts/check-version.py` also requires a changelog entry for the version.

### Fixed

- On desktop, the limit on how often Shiver tries to sign a server back in resets only once the page
  is really signed in, not whenever its connect form shows.
- Choosing Disconnect on a server's own page now keeps Shiver signed out of that server, after a
  restart too, until you sign in again there or with Shiver's form. The saved password is kept.
  Shiver used to sign straight back in. This works on desktop and Android.

## 0.2.8 (2026-11-12)

### Changed

- Server names and logos refresh by themselves. Android applies a theme change at once.

## 0.2.7 (2026-11-07)

### Added

- Sharkord 0.0.30 support, push-to-talk system-wide, and five things borrowed from Sharkord's
  desktop app.
- Settings in the shape of Sharkord's own: a bar with Back, sections with icons, cards, switches
  and a save bar.

### Changed

- Refactoring across both apps; the companion plugin's two per-user throttles became one helper
  (plugin 0.3.2).

## 0.2.6 (2026-10-31)

### Added

- Sharkord 0.0.29's desktop api.

### Changed

- Cord-like's accent text is its text white.

## 0.2.5 (2026-10-31)

### Added

- Sharkord's desktop api; `sharkord://` links open the add screen; translated notification titles
  are read.
- Colours: an accent text colour, presets, accent icons and rail rings, and a sidebar colour for the
  channel list, member list and top bars.
- Long pasted lines wrap in the composer.

### Security

- rustls, rustls-webpki, quinn-proto and the webpki roots taken past their advisories; Vite 7.3.7.

## 0.2.4 (2026-10-17)

### Changed

- Follows Sharkord 0.0.28: direct messages from the join, Sharkord's own channel mute, and role
  mentions.

## 0.2.3 (2026-10-16)

### Added

- Android: menus, settings and direct messages drawn over the server page; edits open over the
  composer.

## 0.2.2 (2026-10-11)

### Fixed

- Unread floors that only ever rose, and other findings of the 2026-10-06 and 2026-10-10 audits.

### Security

- A background session renewal finishing during a log-out could sign the server back in.

### Changed

- Large modules split by concern on both platforms.

## 0.2.1 (2026-10-04)

### Fixed

- Desktop retries a server that cannot be reached instead of giving up on it.
- Android's inbox lists the conversations of the server on screen from its own page.

## 0.2.0 (2026-10-01)

### Added

- Direct messages ordered by their latest message, sent or received, on both platforms.
- One React rail, menu model, DM list and settings sections shared by both clients.
- Android's quick rail in a WebView of its own, with direct messages, adding a server and settings.
- Custom statuses and role colours moved into the companion plugin.

### Security

- A whole-repo review added a bridge origin guard.

## 0.1.8 (2026-09-29)

### Added

- A notification level per server: everything, mentions and direct messages, or direct messages
  only.
- Desktop: rail shortcuts, system notifications while Shiver isn't in front, closing to the tray,
  starting at login, and a single instance.
- Sessions renew in the background.

### Security

- The gaps the 2026-09-28 security review found are closed. Links are trusted per site and per
  server. Android wipes secrets after use, and the plugin rate-limits its reads (plugin 0.2.2).

## 0.1.7 (2026-09-28)

### Added

- Android: pictures can be pinched, panned and double-tapped.

### Fixed

- A rate limit is a reason to wait, not a refused session.
- Release APKs are pinned to arm64.

## 0.1.6 (2026-09-26)

### Security

- The fixes from the in-depth security analysis:
  - a native dialog before a page's link opens, naming the site first;
  - camera, microphone and downloads only for the server on screen;
  - Android seeds accepted only with a per-launch key;
  - the desktop bridge only in its entry's top frame;
  - plugin push delivery pinned to port 443, with a cap on deliveries in flight;
  - invisible characters dropped from server text.

### Changed

- The companion plugin's server half is one file.
- Android shows Sharkord's reconnect as a spinner above the chat box.

## 0.1.5 (2026-09-24)

### Added

- CI for the workspace, including an Android build.
- `ARCHITECTURE.md`, a codebase map for agents.

### Security

- Plugin: push delivery pinned, SSRF gaps closed, row writes serialised.

## 0.1.4 (2026-09-22)

### Security

- The 46 findings of the first source review, and the second pass's, fixed.

### Added

- Each rail entry has its own browser profile.
- A release APK can no longer be built unsigned.

## 0.1.3 (2026-09-19)

### Added

- Settings sections and an update prompt.
- Tests, type checks and the rail guard run on every push.

## 0.1.2 (2026-09-16)

### Added

- Servers that are not on screen are watched over sockets.

### Fixed

- Unread badges.

## 0.1.0 (2026-09-13)

- The first release. 0.1.1 is the same commit.
