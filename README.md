# Porchlight

Porchlight is a small Windows tray app for UniFi Protect. When a camera sees something you
care about, it pops up that camera's live video in the corner of your screen. It closes on its
own a little after things go quiet. A doorbell ring becomes a call you can answer and talk through.

It follows the Windows 11 look and your light or dark theme, and talks only to your console.

<p>
  <img src="docs/flyout.png" alt="The tray panel: every camera with a recent picture" width="300">
  <img src="docs/settings.png" alt="Settings: alert rules" width="520">
</p>

<sub>Pictures from demo mode (<code>--demo</code>), which uses test cameras.</sub>

- **Tray flyout**: left-click the tray icon for a panel with every camera and a recent picture
  of each. Click cameras to open or close their windows; the panel stays open, so you can
  open several in a row. *All cameras* opens the viewer. Snooze, history and settings are one
  click away.
- **Camera windows are just video.** The controls float over the picture when you move the
  mouse and fade away when you stop.
  - Drag anywhere to move, drag an edge to resize (the shape is kept), scroll to zoom in and
    drag to look around, double-click for full screen, right-click for everything else.
  - Buttons: snapshot, sound, HD, pin (popups) or keep on top (camera windows), full screen,
    open in Protect, close.
  - Keys: S snapshot, M sound, Up / Down volume, F full screen, H HD, P/T pin or keep on
    top, + / - / 0 zoom, Esc, Ctrl+W close.
  - Each camera remembers its own volume.
  - Snapshots are saved as JPEG (Pictures\Porchlight by default) and copied to the clipboard.
- **Popups**: borderless, on top, low-latency live video (libmpv, hardware decoding).
  - Up to five stack up from the bottom-right corner of the monitor you pick, never
    overlapping; a sixth closes the oldest one that is not pinned.
  - A pill shows the camera and what it saw (Person, Vehicle, Animal...); a thin line shows
    how long until it closes. Hovering pauses that, and a new alert restarts it.
  - Popups appear without taking the keyboard from what you are doing; click one to use its
    keys.
- **All cameras**: one borderless window filled edge to edge with every camera, doorbells in
  a portrait column. Alerting cameras get an orange frame. Click a camera (or press 1-9) to
  enlarge it, Left / Right to step through, Up / Down for its volume, C to cycle every 10
  seconds, F for full screen. Each camera has its own snapshot, sound and pop-out buttons.
- **Alert rules**: checked in order, and the first match decides.
  - A rule picks cameras and alert types, then an action: popup, doorbell call, Windows
    notification, or ignore. Notifications show a fresh picture of the camera; click one
    to watch it live (installed copy only: Windows ties notifications to its Start menu
    shortcut; the portable zip uses a plain tray notification).
  - Each rule also sets how long the popup stays, a maximum, a schedule, a cooldown,
    substream or HD, and whether it starts with sound.
  - The defaults are: doorbell ring → call; person, vehicle or animal → popup.
- **Quiet hours**: a schedule during which alerts only go to the history. Doorbell rings can
  still ring.
- **Doorbell calls**: the ring plays a repeating sound (yours or the built-in one) on a call
  popup with **Answer** and **Decline**.
  - Answer turns on the doorbell's sound and opens your microphone (two-way talk) with echo
    cancellation.
  - You can choose an open mic or push-to-talk, and mute the mic or hang up at any time.
  - An unanswered ring is logged as missed.
- **Camera wall**: the cameras you open from the flyout stay where you put them, snap to each
  other and to the screen edges, and can come back when Porchlight starts. Save
  arrangements as named layouts.
- **Alert history**: the last 200 alerts with a picture, grouped by day, filtered by camera
  or kind. Click one to watch that camera live.
- **Hotkeys** you can change (Ctrl+Alt+V all cameras, Ctrl+Alt+D dismiss popups...), and an
  option to start with Windows.
- **Secure by default**: the console certificate is pinned the first time Porchlight connects
  (trust on first use). The API key is stored encrypted for your Windows account (DPAPI).
- **Signed auto-updates** from this repository's releases (details below). Settings shows
  what is new before you update.
- **First run**: Settings opens on a welcome card with the three setup steps.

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
   - Windows 11 may tuck the tray icon away: open the ^ arrow next to the clock and drag the
     Porchlight icon onto the taskbar so it is always one click away.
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
