# Porchlight

Porchlight is a small Windows tray app for UniFi Protect. When a camera sees something you
care about, it opens that camera's live video in a corner of your screen. The window closes on
its own a little after things go quiet. A doorbell ring becomes a call you can answer and talk
through.

It has the Windows 11 look, in light or dark, with 15 icons and matching color schemes to pick
from, and it talks only to your console and, for updates, to GitHub.

**[Download](https://github.com/bakedleo/Porchlight/releases/latest)** · [Setup](#setup) · [Updates](#updates) · [Building](#building) · [Known limits](#known-limits)

<a href="https://slint.dev"><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/MadeWithSlint-logo-dark.svg">
  <img src="docs/MadeWithSlint-logo-light.svg" alt="Made with Slint" height="60">
</picture></a>

Porchlight is not made or endorsed by Ubiquiti. UniFi and UniFi Protect are trademarks of Ubiquiti Inc.

<p>
  <img src="docs/flyout.png" alt="The tray panel: every camera with a recent picture" width="300">
  <img src="docs/settings.png" alt="Settings: the Appearance page with the 15 icons" width="520">
</p>
<p>
  <img src="docs/windows.png" alt="Alert windows stacked from the top-left corner, each with a red alert bar" width="600">
</p>

<sub>Pictures from demo mode (<code>--demo</code>), which uses test cameras.</sub>

## Features

- **Tray panel**: click the tray icon (left or right button) for a panel with every camera and a recent picture
  of each. Click cameras to open or close their windows; the panel stays open, so you can
  open several in a row. Snooze, close windows, history, settings and quit are in it too.
  - Drag a camera up or down to change the order. It is used wherever cameras are listed.
  - Right-click a camera to snooze only its alerts (15 minutes, 1 hour, or until you resume
    them; also in the right-click menu of its window), or to hide it from the panel. *Settings → Camera Windows* lists hidden
    cameras, with a button to show them again. Their alerts still work as your rules say.
- **One window per camera.** Every camera, however it was opened, has one borderless window
  of live, low-latency video (libmpv, hardware decoding).
  - A camera you open yourself (tray panel, history, a notification) stays open
    until you close it.
  - An alert on a camera that has no window opens one, which closes again a little after the
    alert ends. Move it, resize it or pin it and it stays.
  - An alert on a camera whose window is already open shows a light red bar along the bottom
    of that window, with what it saw (Person · Vehicle...), for the alert and the linger time.
    Alert windows have the same bar, with a countdown to closing. Hovering pauses that.
  - Close a window while its alert is still going on, and it stays closed until the next alert.
  - At most five alert windows are open at once (the oldest gives way); windows you opened
    don't count.
- **Where windows open**: pick a monitor and a corner (*Settings → Camera Windows*). Windows
  stack away from the corner, upward from a bottom corner and downward from a top one, and a
  full column starts the next one toward the middle. They all open at the width you set.
  - While the chosen monitor is off or unplugged, windows open on the primary one. They go back
    when it returns, and your choice stays.
  - Drag a window anywhere to take it out of the stack: it stays where you put it, and the
    others slide over to close the gap. Closing a window closes its gap too.
  - To put it back, use the *Back to Stack* button (or right-click > *Back to Stack*), or drag
    it next to the stack: the place it will take lights up, and it joins there when you let go.
    It comes back at the normal size. Dragging a window within the stack reorders it.
  - Opening a camera again puts it back at the end of the stack, at the normal size. A
    resize lasts until the window is closed.
  - Other apps can put their popups in the same stack, so that none cover each other: see
    [docs/popup-stack.md](docs/popup-stack.md). Drag windows between the other app's as usual.
- **Camera windows are just video.** The controls float over the picture when you move the
  mouse and fade away when you stop.
  - Drag to move, drag any edge or corner to resize (the shape is kept), scroll to zoom in and
    drag to look around, double-click for full screen, right-click for everything else.
  - Buttons: snapshot, sound, quality, pin (alert windows) or keep on top, full screen, open
    in Protect, close.
  - **Quality**: windows open on Protect's Medium stream. The quality button steps through
    High, Medium and Low (the ones the camera has). Full screen switches to High and goes
    back when you leave it.
  - Keys: S snapshot, M sound, Up / Down volume, F full screen, H quality, P/T pin or keep on
    top, + / - / 0 zoom, Esc, Ctrl+W close.
  - Each camera remembers its own volume.
  - Snapshots are saved as JPEG (Pictures\Porchlight by default) and copied to the clipboard.
  - Windows appear without taking the keyboard from what you are doing; click one to use its
    keys.
- **Alert rules**: checked in order, and the first match decides.
  - A rule picks cameras and alert types, then an action: open the camera window, doorbell
    call, Windows notification, or ignore. Notifications show a fresh picture of the camera;
    click one to watch it live (installed copy only: Windows ties notifications to its Start
    menu shortcut; the portable zip uses a plain tray notification).
  - Each rule also sets how long the window stays after the alert (and how long the red bar
    stays on a window that was already open), a maximum, days and times, a cooldown, and
    whether it starts with sound.
  - *Test* does what the rule does at once, with its first camera, so you can see and hear it.
  - The defaults are: doorbell ring → call; person, vehicle or animal → camera window.
- **Quiet hours**: days and times at which alerts only go to the history. Doorbell rings can
  still ring.
- **Settings are saved as you change them**; only the connection waits for *Save and Connect*.
  A snooze goes on after a restart or an update.
- **Doorbell calls**: the ring plays a repeating sound (yours or the built-in one) and shows
  **Answer** and **Decline** on the doorbell's window. If that window is already open, it
  turns into the call.
  - Answer turns on the doorbell's sound and opens your microphone (two-way talk) with echo
    cancellation.
  - You can choose an open mic or push-to-talk, and mute the mic or hang up at any time.
  - If the talking cannot start (no microphone, say), the window stays open with sound.
  - A ring keeps ringing for 10 seconds by default (*Ring For* in *Doorbell and Audio*);
    an unanswered ring is logged as missed.
- **Alert history**: the last 200 alerts with a picture, grouped by day, filtered by camera
  or kind. Click one to play its recording (see *Recordings* below), or without a console
  account to watch that camera live. It is kept across restarts and updates (in
  `%LocalAppData%\Porchlight`); *Clear* deletes it and its pictures.
- **Past detections from the console**: with the console account for recordings, the history
  also lists what the console detected while Porchlight was not running, for the cameras and
  alert types in your rules (an *ignore* rule leaves its detections out; schedules of other
  rules do not matter). *Load Older* goes further back. *Clear* hides the ones before it, and
  *Show Them* under the list brings the newest 100 back, and *Load Older* the rest; nothing is
  deleted on the console.
  - The list and small pictures are saved on the PC (`past.json` and `past` in
    `%LocalAppData%\Porchlight`), so the history opens with them and only asks for what is new.
    They are still there when the console does not answer. The videos are not saved.
  - A saved detection goes when the console has no recording of that time any more, and all of
    them when you remove the console account from the settings.
- **Recordings**: a clicked alert plays from 5 seconds before it to 5 seconds after it (at most
  two minutes), in a camera window with a time line. A small version plays at once, and the
  full quality takes over when it has loaded. Both stay in memory; no video is written to disk.
  - For older alerts the console may have only the small version left. Then that one plays.
  - *Save Clip* (the disk button, or right-click) writes it as an MP4 where you choose.
  - Keys: Space pauses, Left / Right skip 5 seconds, and the ones of the camera windows.
  - When there is no recording to be had, the camera opens live and says why.
- **Appearance** (*Settings → Appearance*): follow the Windows theme (the default), or always
  light or dark. Pick one of 15 icons for the notification area, the windows, the taskbar, and the
  Start menu and desktop shortcuts. (The program file itself keeps the Original icon, so Task
  Manager shows that one.) Start's *Recently added* entry may show
  an earlier icon, probably until you next sign in to Windows; an app cannot refresh it.
  The *Windows Accent* colors are neutral with your Windows accent color; you can pick the color scheme of any icon, or have the colors match the icon you pick.
- **Shortcuts** that work from any app, to close alert windows, snooze alerts, and answer the
  doorbell. None are set at first; choose yours in *Settings → Shortcuts* by pressing the keys.
- An option to start with Windows.
- **Secure by default**: the console certificate is pinned the first time Porchlight connects
  (trust on first use). The API key is stored encrypted for your Windows account (DPAPI).
- **Signed auto-updates** from the releases on GitHub (details below). Settings shows
  what is new before you update. Windows you opened come back after an update.
- **First run**: Settings opens on a welcome card with the three setup steps.

## Setup

1. **Create an API key in Protect.** In the Protect web app go to *Settings → Control Plane →
   Integrations* and create an API key. Copy it; Protect shows it only once.
   (Older consoles without the Integration API: choose *Username and Password* in Porchlight
   and use a local Protect user. A view-only local user is enough for alerts and video.)
2. **Turn on RTSP for each camera you want to see.** In Protect open the camera, then
   *Settings → Advanced → RTSP*, and turn on the high, medium and low streams.
   With the API key Porchlight can also ask Protect for the stream itself, but turning it on
   in Protect is the dependable way.
3. **Install Porchlight.** Download `porchlight-setup-x64.exe` from the
   [releases page](https://github.com/bakedleo/Porchlight/releases) and run it.
   - It installs for your Windows account only, so it needs no admin rights. The install
     folder is `%LocalAppData%\Programs\Porchlight`.
   - It adds a Start menu shortcut, an optional desktop shortcut, and a *Start with Windows*
     option (on by default; the same setting as in *Settings → General*).
   - You can uninstall it from *Settings → Apps*. The uninstaller asks whether to keep your
     settings.
   - The installer and `Porchlight.exe` are signed by *Zehner Software* with a self-signed
     certificate, which Windows does not know. SmartScreen may therefore warn: choose *More
     info → Run anyway*. Each download has a `.sha256` and a minisign `.minisig` next to it, so you
     can check it.
   - **Portable instead:** unzip `porchlight-windows-x64.zip` anywhere and run
     `Porchlight.exe`, with `libmpv-2.dll` next to it.
4. **Connect.** Settings opens on the first start.
   - Enter the console's address (e.g. `192.168.1.1`, or a host name) and paste the API key.
   - Video goes straight to the console on port 7441. Porchlight first tries the address
     Protect itself reports, usually its LAN IP, then the address you entered. A host name
     behind a web proxy such as Cloudflare works for alerts, but video still needs the LAN or
     VPN address to be reachable.
   - Press *Save and Connect*. The tray icon's dot turns green when Porchlight is connected.
   - Windows 11 may tuck the tray icon away: open the ^ arrow next to the clock and drag the
     Porchlight icon onto the taskbar so it is always one click away.
   - On the first connection Porchlight remembers the console's certificate. If the
     certificate ever changes, Porchlight refuses to connect until you press *Forget
     Certificates*. That only happens after a console reset or a certificate replacement.
5. Optional, for **recordings**: Protect's API keys cannot fetch recordings, so this needs a
   console account too. In UniFi OS add an admin with *local access only* (no two-step
   verification) and the *view-only* role for Protect. Enter its name and password under
   *Settings → Connection → Recordings* and press *Save and Connect*. Porchlight uses it for
   recordings and past detections only. They come from the interface Protect's own web page uses, which is not
   documented, so a Protect update can break them; alerts and live video would go on.

### Watching from away (VPN)

Porchlight talks to the console directly, so from outside your home it needs a VPN into your
network (for example the UniFi Teleport or WireGuard VPN, or Tailscale).

- Put the console's address as seen over the VPN in *Second Address*.
- Porchlight tries the LAN address first, then the VPN address.
- When the connection drops, Porchlight reconnects with backoff. When the console refuses the
  username or password, it waits longer (1, 5, then 15 minutes), as too many tries lock the account.

Porchlight does not use UniFi's cloud relay.

## Files

| What | Where |
| --- | --- |
| Settings | `%AppData%\Porchlight\settings.json` (the API key and password are DPAPI-encrypted) |
| Log, alert history, saved detections, update downloads | `%LocalAppData%\Porchlight` |
| Snapshots | `Pictures\Porchlight`, or the folder you pick in *Settings → General* |

*Settings → General → Settings File* saves a copy without the API key, password and pinned certificates, and loads one.

## Updates

Porchlight checks the [releases on GitHub](https://github.com/bakedleo/Porchlight/releases) at start-up
and every 6 hours. Before installing anything it checks three things:

- the ZIP's SHA-256;
- its minisign signature, made with the release key whose public half is built into the app;
- that the signed version is the version offered.

*Check Now* in *Settings → Updates* only looks for an update and shows what is new; *Update Now*
installs it. With automatic updates, Porchlight installs one by itself when no alert window,
call, menu, settings or history window is open. It then restarts, and if the new version does not start properly it puts the old one back and skips that version. In *Settings → Updates*
choose to install automatically, to be asked first, or never to check, and whether beta versions are offered too.

## Command line

- `--demo` runs with test cameras, generated video and a scripted series of alerts, with no
  console needed. Demo settings live in `settings-demo.json`.
- `--settings [page]` opens Settings at start-up.
- `--autostart` is used by the Windows start-up entry.

## Reporting a problem

Open an issue on [GitHub](https://github.com/bakedleo/Porchlight/issues). Everyone can read it, so take addresses and
camera names out of any log you post.

## Building

You need Rust (MSVC toolchain), and `libmpv-2.dll` from an
[mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases) `mpv-dev-x86_64`
build. Put the DLL next to the exe.

```powershell
cargo test --lib
cargo build --release
```

Releases are made with `tools/release.ps1`. It builds, signs the exe and the
installer with the code-signing certificate (`tools/codesign.ps1`), zips, signs with the release
key, and publishes. The app gets its updates from GitHub, and the mirror there gets commits and tags only, so the
last step (`tools/github-upload.ps1`) copies the release and its files to GitHub.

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

## License

Porchlight's source is [MIT](LICENSE). The settings and history windows are made with
[Slint](https://slint.dev), under its Royalty-free License 2.0 or the GPL 3.

The downloads also contain libmpv, the video player library of [mpv](https://mpv.io), as built by
[mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake). That build is under the GNU General Public
License, so the terms of its version 3 apply when you pass on a download as a whole. The `LICENSE` file in each
download has the license texts of everything inside, and says where the source of libmpv is.
