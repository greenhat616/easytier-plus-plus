# Hovers the tray icon of the tray_hover_probe example with real input, moves the
# pointer away and counts the probe's context switches before and after (topic#143).
# tray-icon 0.26.1 left a 15 ms timer running when the pointer was still on the
# icon at its first tick; the probe then woke up about 64 times a second for good.
# Fails if the probe wakes more than -MaxWakes times a second after the hover.
# Runs on a disposable CI runner: it moves the pointer and restarts Explorer.
param(
  [Parameter(Mandatory)][string]$Probe,
  [string]$Out = (Join-Path $env:RUNNER_TEMP 'tray-hover'),
  [int]$Seconds = 10,
  [double]$MaxWakes = 10
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null

Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public static class Probe {
  [DllImport("ntdll.dll")] static extern int NtQuerySystemInformation(int c, IntPtr b, int l, out int r);
  // Context switches of every thread of one process (SystemProcessInformation).
  public static long Switches(long pid) {
    int len = 1 << 22; IntPtr buf; int r;
    while (true) { buf = Marshal.AllocHGlobal(len); if (NtQuerySystemInformation(5, buf, len, out r) == 0) break; Marshal.FreeHGlobal(buf); len *= 2; }
    long sum = 0, off = 0;
    while (true) {
      IntPtr p = new IntPtr(buf.ToInt64() + off);
      int next = Marshal.ReadInt32(p); int n = Marshal.ReadInt32(p, 4);
      if (Marshal.ReadInt64(p, 0x50) == pid)
        for (int i = 0; i < n; i++) sum += (uint)Marshal.ReadInt32(new IntPtr(p.ToInt64() + 0x100 + i * 0x50), 64);
      if (next == 0) break; off += next;
    }
    Marshal.FreeHGlobal(buf); return sum;
  }
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public MOUSEINPUT mi; }
  [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
  [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
  // An absolute move on the primary screen, as a real mouse sends it.
  public static void MoveTo(int x, int y) {
    var i = new INPUT { type = 0 };
    i.mi.dx = x * 65535 / (GetSystemMetrics(0) - 1);
    i.mi.dy = y * 65535 / (GetSystemMetrics(1) - 1);
    i.mi.flags = 0x0001 | 0x8000; // MOVE | ABSOLUTE
    if (SendInput(1, new[] { i }, Marshal.SizeOf(typeof(INPUT))) != 1) throw new Exception("SendInput failed: " + Marshal.GetLastWin32Error());
  }
}
"@

function Measure-Wakes([int]$ProcId) {
  $a = [Probe]::Switches($ProcId); $t = [Diagnostics.Stopwatch]::StartNew()
  Start-Sleep $Seconds
  [math]::Round(([Probe]::Switches($ProcId) - $a) / $t.Elapsed.TotalSeconds, 1)
}

# Show every notification icon on the taskbar instead of in the overflow.
Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer' EnableAutoTray 0 -Type DWord
Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
for ($i = 0; $i -lt 30 -and -not (Get-Process explorer -ErrorAction SilentlyContinue); $i++) { Start-Sleep 1 }
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe }
Start-Sleep 5

$stdout = Join-Path $Out 'probe.out'
$p = Start-Process -FilePath $Probe -PassThru -NoNewWindow -RedirectStandardOutput $stdout -RedirectStandardError (Join-Path $Out 'probe.err')
try {
  $rect = $null
  for ($i = 0; $i -lt 30 -and -not $rect; $i++) {
    Start-Sleep 1
    if ($p.HasExited) { throw ("tray probe exited with 0x{0:X8}" -f $p.ExitCode) }
    $rect = Get-Content $stdout -ErrorAction SilentlyContinue | Where-Object { $_ -like 'rect *' } | Select-Object -First 1
  }
  if (-not $rect) { throw 'the probe never reported its icon rectangle' }
  $x, $y, $w, $h = ($rect -split ' ')[1..4] | ForEach-Object { [int]$_ }
  $cx = $x + [int]($w / 2); $cy = $y + [int]($h / 2)
  Write-Host "icon at $x,$y size ${w}x$h"

  Start-Sleep 2
  $idle = Measure-Wakes $p.Id
  Write-Host "idle: $idle wakes/s"

  # Enter the icon and rest on it, so the 15 ms leave timer ticks while the
  # pointer is still inside, then leave the taskbar.
  [Probe]::MoveTo($cx - 4, $cy); Start-Sleep -Milliseconds 100
  for ($i = 0; $i -lt 5; $i++) { [Probe]::MoveTo($cx + ($i % 2), $cy); Start-Sleep -Milliseconds 100 }
  Start-Sleep 1
  [Probe]::MoveTo(200, 200)
  Start-Sleep 2
  $after = Measure-Wakes $p.Id
  Write-Host "after hover and leave: $after wakes/s"

  $events = @(Get-Content $stdout | Where-Object { $_ -like 'event *' })
  Write-Host "tray events: $(($events | Select-Object -Unique) -join ', ')"
  [pscustomobject]@{ idle_wakes_per_s = $idle; after_wakes_per_s = $after; events = $events } |
    ConvertTo-Json | Set-Content (Join-Path $Out 'result.json')

  if (-not ($events -contains 'event Enter')) { throw 'the hover never reached the icon (no Enter event)' }
  if ($after -gt $MaxWakes) { throw "the probe still wakes $after times a second after the pointer left its icon (limit $MaxWakes)" }
} finally {
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
