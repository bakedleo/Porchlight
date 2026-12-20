# Porchlight

Porchlight is a small Windows tray app for UniFi Protect. When a camera sees something you
care about, it pops up that camera's live video in the corner of your screen. It closes on its
own a little after things go quiet. A doorbell ring becomes a call you can answer and talk through.

- **Popups**: borderless, always on top, low-latency live video (libmpv, hardware decoding).
  - Up to five popups stack up from the bottom-right corner of the monitor you pick, then fill
    a new column to the left. They never overlap.
  - A sixth alert closes the oldest popup that is not pinned.
  - You can move and resize popups; each camera remembers its size.
  - The header has the camera name and alert chips (Person, Vehicle, Animal...), plus Pin,
    sound on/off (muted by default), HD, Open in Protect and Close.
  - The footer shows how long the alert has been active, then a countdown. Hovering over the
    popup pauses the countdown, and a new alert from that camera restarts it.
- **Alert rules**: checked in order, and the first match decides.
  - A rule picks cameras and alert types, then an action: popup, doorbell call, Windows
    notification, or ignore.
  - Each rule also sets linger time, maximum popup time, a schedule, a cooldown, substream or
    HD, and whether the popup starts with sound.
  - The defaults are: doorbell ring → call; person, vehicle or animal → popup.
- **Doorbell calls**: the ring plays a repeating sound (yours or the built-in one) on a call
  popup with **Answer** and **Ignore**.
  - Answer turns on the doorbell's sound and opens your microphone (two-way talk) with echo
    cancellation.
  - You can choose an open mic or push-to-talk, and mute the mic or hang up at any time.
  - An unanswered ring is logged as missed after 30 seconds.
- **Camera wall**: put any cameras in their own small windows, which snap to each other and
  to the screen edges. Save arrangements as named layouts.
- **All cameras** (Ctrl+Alt+V): a grid of every camera, with doorbells in a portrait column.
  Alerting cameras get an orange border. Click a tile to enlarge it, and press F11 for full
  screen.
- **Tray icon**: left-click lists your cameras (open one live in its own window) and *All cameras*. Right-click menu: connection status, all cameras, camera wall, layouts, snooze (15 min, 1 h,
  or until resumed), alert history (last 200, with snapshots), dismiss all (Ctrl+Alt+D),
  settings, updates, quit.
- **Hotkeys** you can change; an option to start with Windows.
- **Secure by default**: the console certificate is pinned the first time Porchlight connects
  (trust on first use). The API key is stored encrypted for your Windows account (DPAPI).
- **Signed auto-updates** from this repository's releases (details below).

## Setup

1. **Create an API key in Protect.** In the Protect web app go to *Settings → Control Plane →
   Integrations* and create an API key. Copy it; Protect shows it only once.
   (Older consoles without the Integration API: choose *Username and password* in Porchlight
   and use a local Protect user. A view-only local user is enough for alerts and video.)
2. **Turn on RTSP for each camera you want to see.** In Protect open the camera, then
   *Settings → Advanced → RTSP*, and turn on at least the low and high streams.
   With the API key Porchlight can also ask Protect for the stream itself, but turning it on
   in Protect is the dependable way.
3. **Install Porchlight.** Download `porchlight-setup-x64.exe` from the
   [releases page](https://git.szehner.com/claude/porchlight/releases) and run it.
   - It installs for your Windows account only, so it needs no admin rights. The install
     folder is `%LocalAppData%\Programs\Porchlight`.
   - It adds a Start menu shortcut, an optional desktop shortcut, and a *Start Porchlight when
     Windows starts* option (on by default; the same setting as in Porchlight's *About* page).
   - You can uninstall it from *Settings → Apps*. The uninstaller asks whether to keep your
     settings.
   - The installer is not code-signed, so Windows SmartScreen may warn: choose *More info →
     Run anyway*. Each download has a `.sha256` and a minisign `.minisig` next to it, so you
     can check it.
   - **Portable instead:** unzip `porchlight-windows-x64.zip` anywhere and run
     `porchlight.exe`, with `libmpv-2.dll` next to it.
4. **Connect.** Settings opens on the first start.
   - Enter the console's address (e.g. `192.168.1.1`, or a host name) and paste the API key.
   - Video goes straight to the console on port 7441. Porchlight first tries the address
     Protect itself reports, usually its LAN IP, then the address you entered. A host name
     behind a web proxy such as Cloudflare works for alerts, but video still needs the LAN or
     VPN address to be reachable.
   - Press *Save and connect*. The tray icon's dot turns green when Porchlight is connected.
   - On the first connection Porchlight remembers the console's certificate. If the
     certificate ever changes, Porchlight refuses to connect until you press *Forget
     certificates*. That only happens after a console reset or a certificate replacement.
5. Optional: under *About*, tick *Start with Windows*.

### Watching from away (VPN)

Porchlight talks to the console directly, so from outside your home it needs a VPN into your
network (for example the UniFi Teleport or WireGuard VPN, or Tailscale).

- Put the console's address as seen over the VPN in *Second address (VPN)*.
- Porchlight tries the LAN address first, then the VPN address.
- When the connection drops, Porchlight reconnects with backoff.

Porchlight does not use UniFi's cloud relay.

## Files

| What | Where |
| --- | --- |
| Settings | `%AppData%\Porchlight\settings.json` (the API key and password are DPAPI-encrypted) |
| Log, snapshots, update downloads | `%LocalAppData%\Porchlight` |

*About → Export settings* writes a copy without the API key, password and pinned certificates.

## Updates

Porchlight checks `https://git.szehner.com/api/v1/repos/claude/porchlight/releases` at start-up
and every 6 hours. Before installing anything it checks three things:

- the ZIP's SHA-256;
- its minisign signature, made with the release key whose public half is built into the app;
- that the signed version is the version offered.

It installs when no popup or call is open, restarts itself, and if the new version does not
start properly it puts the old one back and skips that version. In *Settings → Updates*
choose automatic, notify only, or off, and stable or pre-release.

## Command line

- `--demo` runs with test cameras, generated video and a scripted series of alerts, with no
  console needed. Demo settings live in `settings-demo.json`.
- `--settings [page]` opens Settings at start-up.
- `--autostart` is used by the Windows start-up entry.

## Building

You need Rust (MSVC toolchain), and `libmpv-2.dll` from an
[mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases) `mpv-dev-x86_64`
build. Put the DLL next to the exe.

```powershell
cargo test --lib
cargo build --release
```

Releases are made with `tools/release.ps1`. It builds, zips, signs with the release key, and
publishes.

## Known limits

- **Video certificate.** Video comes over RTSPS. Porchlight checks the certificate on port
  7441 against the same kind of pin as the API connection (trust on first use). For the
  console's self-signed certificate, it gives FFmpeg that one pinned certificate as its only
  trusted CA, so a different certificate is refused there too.
- **Logs.** `%LocalAppData%\Porchlight\porchlight.log`. Setting `PORCHLIGHT_MPV_LOG=1` also
  writes one mpv log per video. Those mpv logs contain the stream URLs, so don't share them
  publicly.
- **Two-way talk** uses Protect's Opus talkback (Integration API `talkback-session`, or the
  private API on recent firmware). Older doorbells that only offer AAC talkback are not
  supported.
- Windows 10 1809 or newer, 64-bit.

## Licence

MIT. libmpv is LGPL/GPL; see the mpv project for its licence.
