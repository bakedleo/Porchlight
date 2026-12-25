# Checks the shared popup stack (docs/popup-stack.md) with two programs: a Porchlight demo with
# a folder of its own, and examples/popup_stack_peer.rs in the part of the other app.
#   cargo build --example popup_stack_peer
#   pwsh tools/popup-stack-check.ps1 [-Exe target\debug\porchlight.exe] [-Old <1.6.1 exe>] [-Only name]
# It moves the mouse for the drags: leave the PC alone meanwhile. libmpv-2.dll must be beside the exe.
param([string]$Exe, [string]$Peer, [string]$Old, [string]$Only)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not $Exe) { $Exe = Join-Path $repo "target\debug\porchlight.exe" }
if (-not $Peer) { $Peer = Join-Path $repo "target\debug\examples\popup_stack_peer.exe" }

Add-Type -TypeDefinition @'
using System; using System.Collections.Generic; using System.Linq; using System.Runtime.InteropServices; using System.Text;
public class Win { public long H; public int Pid; public string Cls, Title; public int X, Y, W, Ht; public ulong Ver, Order, Corner, Mon, Size;
  public string Rect { get { return X + "," + Y + "," + W + "," + Ht; } } }
public static class T {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [StructLayout(LayoutKind.Sequential)] public struct MI { public int cb; public RECT mon, work; public int flags; }
  [StructLayout(LayoutKind.Sequential)] public struct ABD { public int cb; public IntPtr h; public uint msg, edge; public RECT rc; public IntPtr lp; }
  delegate bool EP(IntPtr h, IntPtr l);
  [DllImport("user32")] static extern bool EnumWindows(EP p, IntPtr l);
  [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h, string n);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32")] static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr h, uint f);
  [DllImport("user32")] public static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
  [DllImport("user32")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32")] static extern bool GetMonitorInfo(IntPtr m, ref MI i);
  [DllImport("user32")] static extern IntPtr MonitorFromPoint(POINT p, uint f);
  [DllImport("shcore")] static extern int GetDpiForMonitor(IntPtr m, int t, out uint x, out uint y);
  [DllImport("user32")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
  [DllImport("shell32")] static extern IntPtr SHAppBarMessage(uint m, ref ABD d);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowEx(uint ex, string c, string t, uint s, int x, int y, int w, int h, IntPtr p, IntPtr m, IntPtr i, IntPtr l);
  [DllImport("user32")] static extern bool DestroyWindow(IntPtr h);
  public static List<Win> All() {
    var o = new List<Win>();
    EnumWindows((h, l) => { if (!IsWindowVisible(h)) return true;
      var w = new Win { H = (long)h, Ver = (ulong)(long)GetProp(h, "PopupStack.Version"), Order = (ulong)(long)GetProp(h, "PopupStack.Order"), Corner = (ulong)(long)GetProp(h, "PopupStack.Corner"), Mon = (ulong)(long)GetProp(h, "PopupStack.Monitor"), Size = (ulong)(long)GetProp(h, "PopupStack.Size") };
      GetWindowThreadProcessId(h, out w.Pid); var s = new StringBuilder(99); GetClassName(h, s, 99); w.Cls = s.ToString();
      if (w.Cls == "PorchlightCamView") { s = new StringBuilder(99); GetWindowText(h, s, 99); w.Title = s.ToString(); }
      RECT r; GetWindowRect(h, out r); w.X = r.L; w.Y = r.T; w.W = r.R - r.L; w.Ht = r.B - r.T; o.Add(w); return true; }, IntPtr.Zero);
    return o; }
  public static MI Mon(out int dpi) { var m = MonitorFromPoint(new POINT(), 1); var i = new MI { cb = 40 }; GetMonitorInfo(m, ref i); uint x, y; GetDpiForMonitor(m, 0, out x, out y); dpi = (int)x; return i; }
  // the layout once more, from the rules
  public static List<string> Layout(int corner, int gap, List<int[]> sizes) {
    int dpi; var k = Mon(out dpi).work; int iw = k.R - k.L - 2 * gap, ih = k.B - k.T - 2 * gap, col = 0, wide = 0, y = 0; var o = new List<string>();
    foreach (var z in sizes) { int w = Math.Min(z[0], iw), h = Math.Min(z[1], ih);
      if (y > 0 && y + h > ih) { col += wide + gap; wide = 0; y = 0; }
      if (col + w > iw) col = 0;
      int px = corner == 2 || corner == 4 ? k.R - gap - col - w : k.L + gap + col, py = corner >= 3 ? k.B - gap - y - h : k.T + gap + y;
      o.Add(px + "," + py + "," + w + "," + h); y += h + gap; wide = Math.Max(wide, w); }
    return o; }
  // "" when every stacked window of these programs is at its place; skip: dragged or full screen
  public static string Check(int[] pids, long skip) {
    int dpi; var mi = Mon(out dpi); ulong mon = ((ulong)((uint)mi.mon.L ^ 0x80000000u) << 32) | ((uint)mi.mon.T ^ 0x80000000u);
    var all = All(); var bad = new StringBuilder();
    foreach (var w in all.Where(w => pids.Contains(w.Pid) && w.Ver != 0 && (w.Order == 0 || w.Corner < 1 || w.Corner > 4 || w.Mon != mon || w.Size == 0))) bad.Append("odd values on " + w.H + "; ");
    foreach (var g in all.Where(w => w.Ver != 0 && w.Mon == mon).GroupBy(w => w.Corner)) {
      var s = g.OrderBy(w => w.Order).ThenBy(w => (ulong)w.H).ToList();
      var want = Layout((int)g.Key, 12 * dpi / 96, s.Select(w => new[] { (int)(w.Size >> 32), (int)(w.Size & 0xffffffff) }).ToList());
      for (int i = 0; i < s.Count; i++) if (s[i].H != skip && s[i].Rect != want[i]) bad.Append("corner " + g.Key + " place " + i + ": " + s[i].Rect + " not " + want[i] + "; "); }
    return bad.ToString(); }
  public static bool Over(long h, int x, int y) { return (long)GetAncestor(WindowFromPoint(new POINT { X = x, Y = y }), 2) == h; }
  public static string ClassAt(int x, int y) { var s = new StringBuilder(99); GetClassName(GetAncestor(WindowFromPoint(new POINT { X = x, Y = y }), 2), s, 99); return s.ToString(); }
  static IntPtr bar;
  // reserves `px` at the bottom above the taskbar, as an app bar does, and gives it back with 0
  public static void Reserve(int px) {
    var d = new ABD { cb = Marshal.SizeOf(typeof(ABD)) };
    if (px == 0) { if (bar != IntPtr.Zero) { d.h = bar; SHAppBarMessage(1, ref d); DestroyWindow(bar); bar = IntPtr.Zero; } return; }
    int dpi; var k = Mon(out dpi).work;
    bar = CreateWindowEx(0x08000080, "Static", "", 0x80000000, k.L, k.B - px, k.R - k.L, px, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
    d.h = bar; d.msg = 0x8001; SHAppBarMessage(0, ref d); d.edge = 3; d.rc = new RECT { L = k.L, R = k.R, T = k.B - px, B = k.B }; SHAppBarMessage(3, ref d); }
}
'@
[void][T]::SetThreadDpiAwarenessContext([IntPtr]-4)

$script:results = @(); $script:porch = $null; $script:peerp = $null; $script:fails = @()
$homeDir = Join-Path ([IO.Path]::GetTempPath()) "porchlight-stack-check"

# (up to 1.7.0-m1 there were hotkeys by default: a test takes none from the PC)
$noKeys = @{ dismiss = ""; snooze = ""; answer = "" }
function Start-Porch([string]$exe = $Exe, [string]$demo = "quiet", $windows = @{}) {
    if (Test-Path $homeDir) { Remove-Item -Recurse -Force $homeDir }
    New-Item -ItemType Directory -Force "$homeDir\config" | Out-Null
    $json = @{ version = 3; hotkeys = $noKeys; windows = $windows } | ConvertTo-Json -Depth 5
    Set-Content "$homeDir\config\settings-demo.json" $json
    $i = [Diagnostics.ProcessStartInfo]::new($exe); $i.UseShellExecute = $false; $i.RedirectStandardInput = $true
    $i.WorkingDirectory = Split-Path $exe
    foreach ($a in "--demo", "--script", "-") { $i.ArgumentList.Add($a) }
    $i.Environment["PORCHLIGHT_HOME"] = $homeDir; $i.Environment["PORCHLIGHT_DEMO"] = $demo
    $script:porch = [Diagnostics.Process]::Start($i)
    Start-Sleep 2
}
function Start-Peer {
    $i = [Diagnostics.ProcessStartInfo]::new($Peer); $i.UseShellExecute = $false; $i.RedirectStandardInput = $true; $i.RedirectStandardOutput = $true
    $script:peerp = [Diagnostics.Process]::Start($i)
    Start-Sleep -Milliseconds 400
}
function Stop-Both {
    foreach ($p in $script:porch, $script:peerp) { if ($p -and -not $p.HasExited) { $p.Kill(); [void]$p.WaitForExit(5000) } }
    $script:porch = $null; $script:peerp = $null
}
function Porch([string]$c) { $script:porch.StandardInput.WriteLine($c); $script:porch.StandardInput.Flush() }
function Peer([string]$c) { $script:peerp.StandardInput.WriteLine($c); $script:peerp.StandardInput.Flush(); $script:peerp.StandardOutput.ReadLine() }
function Pids { @($script:porch, $script:peerp | Where-Object { $_ } | ForEach-Object Id) }
function PorchWins { @([T]::All() | Where-Object { $_.Pid -eq $script:porch.Id -and $_.Cls -eq "PorchlightCamView" }) }
function Win([long]$h) { [T]::All() | Where-Object H -eq $h }
# opens camera n (by name: 0 Back yard, 1 Driveway, 2 Front door, 3 Garage, 4 Porch, 5 Shed, 6 Side gate)
function Open-Cam([int]$n) {
    $had = @(PorchWins | ForEach-Object H)
    Porch "menu=$(3000 + $n)"
    $w = Wait-For { PorchWins | Where-Object H -notin $had | Select-Object -First 1 } 8
    if (-not $w) { throw "camera $n did not open" }
    $w.H
}
function Open-Peer([int]$w = 480, [int]$h = 270) { $a = (Peer "open $w $h") -split " "; [pscustomobject]@{ N = [int]$a[0]; H = [long]$a[1] } }
function Wait-For([scriptblock]$b, [double]$s) { $t = [Diagnostics.Stopwatch]::StartNew(); do { $r = & $b; if ($r) { return $r }; Start-Sleep -Milliseconds 20 } while ($t.Elapsed.TotalSeconds -lt $s) }
function Close-Win([long]$h) { [void][T]::PostMessage([IntPtr]$h, 0x10, 0, 0) }
function Key([long]$h, [int]$vk) { [void][T]::PostMessage([IntPtr]$h, 0x100, $vk, 0) }
function Fail([string]$t) { $script:fails += $t }
function Expect([bool]$ok, [string]$t) { if (-not $ok) { Fail $t } }
# everything at its place within $s seconds, and still there a moment later
function Settled([string]$what, [double]$s = 1.5, [long]$skip = 0, [int]$count = -1) {
    $t = [Diagnostics.Stopwatch]::StartNew()
    $n = { @([T]::All() | Where-Object { $_.Ver -ne 0 }).Count }
    $ok = Wait-For { -not [T]::Check((Pids), $skip) -and ($count -lt 0 -or (& $n) -eq $count) } $s
    $took = $t.Elapsed.TotalSeconds
    if ($ok) { Start-Sleep -Milliseconds 300; $ok = -not [T]::Check((Pids), $skip) }
    if (-not $ok) { Fail "${what}: $([T]::Check((Pids), $skip)) ($(& $n) windows, expected $count): $(([T]::All() | Where-Object Ver -ne 0 | Sort-Object Order | ForEach-Object { "$((Get-Process -Id $_.Pid -ErrorAction SilentlyContinue).Name) $($_.Rect)" }) -join ' | ')" }
    [math]::Round($took, 2)
}
# stacked windows in order
function Order-Is([string]$what, [long[]]$want) {
    $got = @([T]::All() | Where-Object { $_.Ver -ne 0 } | Sort-Object Order, H | ForEach-Object H)
    Expect (($got -join " ") -eq ($want -join " ")) "${what}: order is $got, not $want"
}
function Centre($w) { @([int]($w.X + $w.W / 2), [int]($w.Y + $w.Ht / 2)) }
function Press([long]$h, [int]$x, [int]$y) {
    [void][T]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 250
    # (a notification can lie over the bottom right corner for a while)
    if (-not (Wait-For { [T]::Over($h, $x, $y) } 20)) { throw "another window is at $x,${y}: $([T]::ClassAt($x, $y))" }
    [T]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 80
}
function Glide([int]$x, [int]$y) {
    $p = New-Object T+POINT; [void][T]::GetCursorPos([ref]$p)
    foreach ($i in 1..12) { [void][T]::SetCursorPos([int]($p.X + ($x - $p.X) * $i / 12), [int]($p.Y + ($y - $p.Y) * $i / 12)); Start-Sleep -Milliseconds 25 }
    Start-Sleep -Milliseconds 150
}
function Release { [T]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 150 }
# drags window $h so that its top left is at $x,$y, and runs $held before letting go
function Drag([long]$h, [int]$x, [int]$y, [scriptblock]$held) {
    $w = Win $h; $c = Centre $w
    Press $h $c[0] $c[1]
    # (a small first step, as by hand: the window follows from where the drag is noticed)
    [void][T]::SetCursorPos($c[0] - 6, $c[1]); Start-Sleep -Milliseconds 60
    try { Glide ($x + $c[0] - $w.X) ($y + $c[1] - $w.Y); if ($held) { & $held } } finally { Release }
}
function Outline { [T]::All() | Where-Object { $_.Pid -eq $script:porch.Id -and $_.Cls -eq "PorchlightSlot" } }

function Scenario([string]$name, [scriptblock]$body) {
    if ($Only -and $name -notmatch $Only) { return }
    $script:fails = @(); $note = ""
    try { $note = (& $body) -join "; " } catch { Fail "$_ (line $($_.InvocationInfo.ScriptLineNumber))" } finally { [T]::Reserve(0); Release; Stop-Both }
    $ok = -not $script:fails
    $script:results += [pscustomobject]@{ Name = $name; Ok = $ok }
    Write-Host ("{0}  {1}{2}" -f $(if ($ok) { "ok  " } else { "FAIL" }), $name, $(if ($note) { "  ($note)" }))
    $script:fails | ForEach-Object { Write-Host "        $_" }
}

$at = New-Object T+POINT; [void][T]::GetCursorPos([ref]$at)

Scenario "open and close on each side" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 2; $d = Open-Peer 640 360
    [void](Settled "opened" 2 0 4); Order-Is "opened" $a, $b.H, $c, $d.H
    Close-Win $a; [void](Settled "Porchlight's closed" 1.5 0 3); Order-Is "after its close" $b.H, $c, $d.H
    $e = Open-Cam 1; [void](Settled "reopened" 2 0 4)
    [void](Peer "close $($b.N)"); [void](Settled "the peer's closed" 1.5 0 3); Order-Is "after the peer's close" $c, $d.H, $e
}
Scenario "resize on each side" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 1; [void](Settled "opened" 2 0 3)
    [void](Peer "size $($b.N) 640 360"); [void](Settled "peer resized" 1.5 0 3)
    $w = Win $a; Press $a ($w.X + 2) ($w.Y + 135)
    try { Glide ($w.X - 118) ($w.Y + 135) } finally { Release }
    [void](Settled "Porchlight's resized by its edge" 1.5 0 3); $n = Win $a
    Expect ($n.W -gt $w.W + 80) "it is $($n.W) wide, was $($w.W)"
    Expect (($n.Size -shr 32) -eq $n.W) "published width is not the real one"
    Order-Is "after resizing" $a, $b.H, $c
    "$($w.W) to $($n.W) wide"
    # bigger than the screen: limited in its shape
    [void](Peer "size $($b.N) 4000 1000"); [void](Settled "peer too big" 1.5 0 3)
}
# (at the top for all that drags: the demo's notification stays over the bottom right while nobody uses the PC)
Scenario "drag out, others change meanwhile" {
    Start-Porch -windows @{ corner = "topRight" }; Start-Peer; [void](Peer "corner 2")
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 1; [void](Settled "opened" 2 0 3)
    Drag $b.H 60 500 $null; [void](Settled "the peer's dragged out" 1.5 0 2)
    [void](Peer "back $($b.N)"); [void](Settled "the peer's back" 1.5 0 3); Order-Is "back at the end" $a, $c, $b.H
    Drag $a 300 200 {
        $r = (Win $a).Rect; Expect ((Win $a).Ver -ne 0) "left the stack before it was dropped"
        $script:x = Open-Peer
        [void](Settled "opened while one is held" 1.5 $a 4); Start-Sleep 3
        Expect ((Win $a).Rect -eq $r) "the held window moved from $r to $((Win $a).Rect)"
    }
    [void](Settled "dragged out" 1.5 0 3); $w = Win $a
    Expect ($w.Ver -eq 0 -and $w.Order -eq 0 -and $w.Corner -eq 0 -and $w.Mon -eq 0 -and $w.Size -eq 0) "values stayed on it"
    Expect ([math]::Abs($w.X - 300) -le 14 -and [math]::Abs($w.Y - 200) -le 14) "it is at $($w.Rect)"
    Order-Is "without it" $c, $b.H, $x.H
}
Scenario "hardly moved while the stack changes" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $b = Open-Peer; $a = Open-Cam 0; [void](Settled "opened" 2 0 2); $w = Win $a
    Press $a ($w.X + 240) ($w.Y + 135)
    try {
        Glide ($w.X + 210) ($w.Y + 135); Glide ($w.X + 238) ($w.Y + 135)
        [void](Peer "close $($b.N)"); Start-Sleep 1
        Expect ([math]::Abs((Win $a).Y - $w.Y) -le 6) "the held window moved"
    } finally { Release }
    [void](Settled "let go" 1.5 0 1)
}
Scenario "pressed and held still while the stack changes" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $a = $null
    foreach ($end in "let go", "capture lost", "dragged") {
        $b = Open-Peer 320 120; if (-not $a) { $a = Open-Cam 0 } else { $t = Win $b.H; Drag $b.H ($t.X + 5) 4 $null }
        [void](Settled "opened" 2 0 2); Order-Is "opened" $b.H, $a; $w = Win $a; $c = Centre $w
        Press $a $c[0] $c[1]
        [void](Peer "close $($b.N)"); Start-Sleep -Milliseconds 2500
        Expect ((Win $a).Rect -eq $w.Rect) "${end}: the pressed window moved from $($w.Rect) to $((Win $a).Rect)"
        if ($end -eq "capture lost") { [void][T]::PostMessage([IntPtr]$a, 0x1F, 0, 0); [void](Settled $end 1.5 0 1) }
        if ($end -eq "dragged") {
            [void][T]::SetCursorPos($c[0] - 6, $c[1]); Start-Sleep -Milliseconds 60; Glide ($c[0] + 700) ($c[1] + 300)
            $n = Win $a; Expect ([math]::Abs($n.X - $w.X - 700) -le 14 -and [math]::Abs($n.Y - $w.Y - 300) -le 14) "dragged to $($n.Rect)"
        }
        Release; [void](Settled $end 1.5 0 $(if ($end -eq "dragged") { 0 } else { 1 }))
    }
}
Scenario "pressed during a slide" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $a = Open-Cam 0; [void](Settled "opened" 2 0 1); $home1 = Win $a; $between = 0
    $places = foreach ($n in 1..6) {
        $b = Open-Peer 320 120; $t = Win $b.H; Drag $b.H ($t.X + 5) 4 $null; [void](Settled "opened $n" 2 0 2); $w = Win $a
        [void][T]::SetCursorPos($w.X + 200, $w.Y + 60); Start-Sleep -Milliseconds 300
        [void](Peer "close $($b.N)"); Start-Sleep -Milliseconds (15 * $n)
        [T]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 60; $p = Win $a
        if ($p.Y -gt $home1.Y) { $between++ }
        Start-Sleep -Milliseconds 700; Expect ((Win $a).Rect -eq $p.Rect) "${n}: it slid on from $($p.Rect) to $((Win $a).Rect)"
        Release; [void](Settled "let go $n" 1.5 0 1); $p.Y - $home1.Y
    }
    Expect ($between -ge 3) "only $between of 6 presses came before the end of the slide"
    "held $($places -join ', ') px before its place"
}
Scenario "clicks, double-clicks, a zoomed picture" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $a = Open-Cam 0; $b = Open-Peer 320 120; [void](Settled "opened" 2 0 2); $w = Win $a; $c = Centre $w; $size = $w.Size
    foreach ($n in 1..5) {
        # (the button is up again before Windows begins the move)
        Press $a $c[0] $c[1]; [void][T]::SetCursorPos($c[0] - 6, $c[1] + 3); [T]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 700
    }
    [void](Settled "short moves" 1.5 0 2)
    Press $a $c[0] $c[1]; Release; [T]::mouse_event(2, 0, 0, 0, 0); Release
    Expect ([bool](Wait-For { (Win $a).W -ge 1920 } 2)) "a double-click: no full screen"; [void](Settled "full screen" 1.5 $a 2)
    Start-Sleep -Milliseconds 700; Press $a 900 500; Release; [T]::mouse_event(2, 0, 0, 0, 0); Release
    Expect ([bool](Wait-For { (Win $a).W -lt 1920 } 2)) "a double-click: still full screen"; [void](Settled "back" 2 0 2); Order-Is "back" $a, $b.H
    # zoomed in: a drag moves the picture, not the window, and afterwards the stack goes on
    $x = Open-Peer 320 120; $t = Win $x.H; Drag $x.H ($t.X + 5) 4 $null; [void](Settled "one before it" 2 0 3); $w = Win $a; $c = Centre $w
    foreach ($n in 1..4) { [void][T]::PostMessage([IntPtr]$a, 0x20A, (120 -shl 16), (($c[1] -shl 16) -bor $c[0])) }; Start-Sleep -Milliseconds 300
    Press $a $c[0] $c[1]; Glide ($c[0] - 100) ($c[1] - 40); Expect ((Win $a).Rect -eq $w.Rect) "the zoomed window moved"
    [void](Peer "close $($x.N)"); Start-Sleep -Milliseconds 600; Expect ((Win $a).Rect -eq $w.Rect) "it moved while its picture was held"
    Release; [void](Settled "picture let go" 1.5 0 2)
}
Scenario "the window's own buttons" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $a = Open-Cam 0; $b = Open-Peer; [void](Settled "opened" 2 0 2); $w = Win $a
    $dpi = 0; [void][T]::Mon([ref]$dpi); $in = { param($n) [int]($n * $dpi / 96) }
    function Click-At([int]$x, [int]$y) { [void][T]::SetCursorPos($x - 9, $y); Start-Sleep -Milliseconds 400; Press $a $x $y; Release }
    # full screen is the second from the right at the bottom, close is at the top right
    Click-At ($w.X + $w.W - (& $in 67)) ($w.Y + $w.Ht - (& $in 27))
    Expect ([bool](Wait-For { (Win $a).W -ge 1920 } 2)) "no full screen"; Start-Sleep -Milliseconds 700; $f = Win $a
    Click-At ($f.X + $f.W - (& $in 67)) ($f.Y + $f.Ht - (& $in 27))
    Expect ([bool](Wait-For { (Win $a).W -lt 1920 } 2)) "still full screen"; [void](Settled "back" 2 0 2); Order-Is "back" $a, $b.H
    Start-Sleep -Milliseconds 700; Click-At ($w.X + $w.W - (& $in 27)) ($w.Y + (& $in 27))
    [void](Settled "closed" 2 0 1); Expect ($null -eq (Win $a)) "it is still open"
}
Scenario "drop between the other app's windows" {
    Start-Porch -windows @{ corner = "topLeft" }; Start-Peer; [void](Peer "corner 1")
    $b = Open-Peer; $c = Open-Peer; $a = Open-Cam 0; [void](Settled "opened" 2 0 3)
    $script:o = $null
    foreach ($round in 1..2) {
        # first from the stack, then from outside
        $t = Win $c.H
        Drag $a ($t.X + 30) ($t.Y + 20) {
            Start-Sleep -Milliseconds 200; $script:o = Outline
            Expect ($null -ne $o) "no outline"
            if ($o) { Expect ($o.Ver -eq 0 -and $o.Order -eq 0) "the outline has values" }
        }
        [void](Settled "dropped ($round)" 1.5 0 3); Order-Is "dropped ($round)" $b.H, $a, $c.H
        if ($o) { Expect ($o.Rect -eq (Win $a).Rect) "outline at $($o.Rect), window at $((Win $a).Rect)" }
        Expect ($null -eq (Outline)) "the outline stayed"
        if ($round -eq 1) { Drag $a 900 200 $null; [void](Settled "out" 1.5 0 2) }
    }
    # below the first one, then the peer's between Porchlight's
    $t = Win $b.H; Drag $a ($t.X + 10) ($t.Y + 20) $null; [void](Settled "dropped first" 1.5 0 3); Order-Is "dropped first" $a, $b.H, $c.H
    $d = Open-Cam 1; [void](Settled "one more" 2 0 4)
    $t = Win $b.H; Drag $c.H ($t.X + 5) ($t.Y - 8) $null; [void](Settled "the peer's dropped" 1.5 0 4)
}
Scenario "a window from outside joins a stack of only the other app" {
    Start-Porch -windows @{ corner = "topRight" }; Start-Peer; [void](Peer "corner 2")
    $a = Open-Cam 0; [void](Settled "opened" 2 0 1); Drag $a 200 200 $null; [void](Settled "out" 1.5 0 0)
    $b = Open-Peer; $c = Open-Peer; [void](Settled "peer only" 1.5 0 2)
    $t = Win $c.H; $script:o = $null
    Drag $a ($t.X - 30) ($t.Y + 10) { Start-Sleep -Milliseconds 200; $script:o = Outline }
    [void](Settled "joined" 1.5 0 3); Order-Is "joined" $b.H, $a, $c.H
    Expect ($o -and $o.Rect -eq (Win $a).Rect) "outline at $($o.Rect), window at $((Win $a).Rect)"
}
Scenario "full screen on each side" {
    Start-Porch; Start-Peer
    $b = Open-Peer; $a = Open-Cam 0; $c = Open-Peer; [void](Settled "opened" 2 0 3)
    Key $a 0x7A; $full = Wait-For { (Win $a).W -ge 1920 } 3; Expect ([bool]$full) "not full screen"
    [void](Settled "full screen" 1.5 $a 3); $v = Win $a
    Expect (($v.Size -shr 32) -eq 480) "published size is not the normal one"
    [void](Peer "close $($b.N)"); [void](Settled "the peer's closed meanwhile" 1.5 $a 2); Start-Sleep 3
    Expect ((Win $a).W -ge 1920) "it left full screen"
    Key $a 0x1B; [void](Settled "back from full screen" 2 0 2); Order-Is "back" $a, $c.H
    [void](Peer "full $($c.N)"); $d = Open-Cam 1; [void](Settled "the peer's in full screen" 2 $c.H 3)
    [void](Peer "full $($c.N)"); [void](Settled "the peer's back" 1.5 0 3)
}
Scenario "corner changed in one app" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 1; $d = Open-Peer; [void](Settled "opened" 2 0 4)
    $before = (Win $a).Order
    Porch "corner=1"; [void](Wait-For { (Win $a).Corner -eq 2 } 2); [void](Settled "Porchlight to the top right" 1.5 0 4)
    Expect ((Win $a).Order -eq $before) "the order number changed"
    [void](Peer "corner 2"); [void](Settled "the peer too" 1.5 0 4); Order-Is "together again" $a, $b.H, $c, $d.H
    foreach ($n in 0, 2, 3) { Porch "corner=$n"; [void](Wait-For { (Win $a).Corner -eq $n + 1 } 2); [void](Settled "corner $n" 1.5 0 4); [void](Peer "corner $($n + 1)"); [void](Settled "both in corner $n" 1.5 0 4) }
}
Scenario "the work area changes" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; [void](Settled "opened" 2 0 2); $y = (Win $a).Y
    [T]::Reserve(60); Start-Sleep -Milliseconds 300
    $dpi = 0; $k = [T]::Mon([ref]$dpi).work.B
    $t = Settled "smaller" 3 0 2; Expect ((Win $a).Y -eq $y - 60) "it moved by $($y - (Win $a).Y), not 60 (work area ends at $k)"
    [T]::Reserve(0); $u = Settled "back" 3 0 2; Expect ((Win $a).Y -eq $y) "not back"
    "after $t s and $u s"
}
Scenario "both open at once" {
    Start-Porch; Start-Peer
    foreach ($i in 0..5) {
        Porch "menu=$(3000 + $i)"; $b = Open-Peer 320 180
        [void](Settled "pair $i" 3 0 (2 * $i + 2))
    }
    $o = @([T]::All() | Where-Object Ver -ne 0 | ForEach-Object Order | Sort-Object)
    "$(@($o | Get-Unique).Count) different order numbers for $($o.Count) windows"
}
Scenario "the other app ended by force" {
    Start-Porch; Start-Peer
    $took = foreach ($i in 1..3) {
        if ($i -gt 1) { Start-Peer }
        $b = Open-Peer; $a = Open-Cam ($i - 1); [void](Settled "opened" 3 0 ($i + 1))
        $script:peerp.Kill(); $script:peerp.WaitForExit(); Settled "gap closed" 3.5 0 $i
    }
    "closed after $($took -join ', ') s"
}
Scenario "Porchlight quits" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 1; [void](Settled "opened" 2 0 3)
    Porch "quit"; "gap closed after $(Settled 'quit' 1.5 0 1) s"
    Expect ($script:porch.WaitForExit(8000)) "still running"
}
Scenario "no endless messages" {
    Start-Porch; Start-Peer
    $a = Open-Cam 0; $b = Open-Peer; $c = Open-Cam 1; $d = Open-Peer; [void](Settled "opened" 2 0 4); Start-Sleep 3
    $s = Peer "stats"; $cpu = $script:peerp.TotalProcessorTime; Start-Sleep 12; $script:peerp.Refresh(); $e = Peer "stats"
    Expect ($s -eq $e) "counts went from $s to $e while nothing happened"
    # one change here: how many arrive there
    Close-Win $c; [void](Settled "closed" 1.5 0 3); Start-Sleep 3; $f = Peer "stats"
    $n = [int]($f -split " ")[0] - [int]($e -split " ")[0]; Expect ($n -le 4) "$n messages for one close"
    "received, posted, moved: $e, steady for 12 s; one close brought $n"
}
Scenario "Porchlight's own gap only while alone" {
    Start-Porch -windows @{ corner = "topRight"; gap = 30 }; Start-Peer; [void](Peer "corner 2")
    $first = Open-Cam 0; $second = Open-Cam 1
    $gap = { (Win $second).Y - (Win $first).Y - (Win $first).Ht }
    Expect ([bool](Wait-For { (& $gap) -eq 30 } 2)) "alone: gap $(& $gap)"
    $c = Open-Peer; [void](Settled "shared" 1.5 0 3); Expect ((& $gap) -eq 12) "shared: gap $(& $gap)"
    [void](Peer "close $($c.N)"); Expect ([bool](Wait-For { (& $gap) -eq 30 } 2)) "alone again: gap $(& $gap)"
}
Scenario "the limit of five counts only Porchlight's" {
    Start-Porch -demo busy; Start-Peer
    1..3 | ForEach-Object { [void](Open-Peer 320 180) }
    # (alerts for six cameras within 7 s)
    [void](Wait-For { @(PorchWins).Count -eq 5 } 15); Start-Sleep 5
    $n = @(PorchWins).Count; Expect ($n -eq 5) "$n alert windows"
    [void](Settled "all" 3 0 8)
}
# the same steps with the version before: the windows must be at the same places
if ($Old) {
    Scenario "alone: the same as $([Diagnostics.FileVersionInfo]::GetVersionInfo($Old).FileVersion)" {
        $runs = foreach ($e in $Old, $Exe) {
            $i = $null; $seen = @()
            $env:PORCHLIGHT_HOME = $homeDir; $env:PORCHLIGHT_DEMO = "quiet"
            if (Test-Path $homeDir) { Remove-Item -Recurse -Force $homeDir }
            New-Item -ItemType Directory -Force "$homeDir\config" | Out-Null
            $json = @{ version = 3; hotkeys = $noKeys; windows = @{ corner = "topRight"; gap = 7; defaultWidth = 500 } } | ConvertTo-Json -Depth 5
            Set-Content "$homeDir\config\settings-demo.json" $json
            $script:porch = Start-Process $e -PassThru -WorkingDirectory (Split-Path $e) -ArgumentList "--demo", "--script", "2000:menu=3000,2600:menu=3001,3200:menu=3002,3800:menu=3003,4400:menu=3004,36000:menu=3001"
            $env:PORCHLIGHT_HOME = $null; $env:PORCHLIGHT_DEMO = $null
            $t = [Diagnostics.Stopwatch]::StartNew()
            $snap = { Start-Sleep -Milliseconds 700; (PorchWins | Sort-Object Title | ForEach-Object { "$($_.Title) $($_.Rect)" }) -join "; " }
            [void](Wait-For { @(PorchWins).Count -eq 5 } 20)
            $ids = @(foreach ($n in "Back yard", "Driveway", "Front door", "Garage", "Porch") { (PorchWins | Where-Object Title -eq $n).H })
            $seen += "opened: " + (& $snap)
            $w = Win $ids[0]; Press $ids[0] ($w.X + 2) ($w.Y + 135); try { Glide ($w.X - 118) ($w.Y + 135) } finally { Release }; $seen += "resized: " + (& $snap)
            Close-Win $ids[1]; $seen += "closed: " + (& $snap)
            Drag $ids[2] 200 300 $null; $seen += "out: " + (& $snap)
            $w = Win $ids[3]; Drag $ids[2] ($w.X - 20) ($w.Y + 15) $null; $seen += "dropped: " + (& $snap)
            $w = Win $ids[0]; Drag $ids[4] ($w.X + 30) ($w.Y + 5) $null; $seen += "reordered: " + (& $snap)
            Key $ids[3] 0x7A; $seen += "full screen: " + (& $snap); Key $ids[3] 0x1B; $seen += "and back: " + (& $snap)
            if ($t.Elapsed.TotalSeconds -gt 35) { Fail "the steps took too long" }
            while ($t.Elapsed.TotalSeconds -lt 38) { Start-Sleep -Milliseconds 100 }
            $seen += "opened again: " + (& $snap)
            Stop-Both; , $seen
        }
        foreach ($n in 0..($runs[0].Count - 1)) { Expect ($runs[0][$n] -eq $runs[1][$n]) "before: $($runs[0][$n])`n         now:    $($runs[1][$n])" }
        "$($runs[0].Count) stages compared"
    }
}
[void][T]::SetCursorPos($at.X, $at.Y)
if (Test-Path $homeDir) { Remove-Item -Recurse -Force $homeDir -ErrorAction SilentlyContinue }
$bad = @($script:results | Where-Object { -not $_.Ok }).Count
Write-Host "$($script:results.Count - $bad) of $($script:results.Count) passed"
exit $bad
