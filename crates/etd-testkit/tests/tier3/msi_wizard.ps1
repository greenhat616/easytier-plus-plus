<#
Drives an msiexec wizard on a disposable runner (wizard.py, topic#142).
Windows PowerShell 5.1.

The runner's desktop is not reachable through UI Automation, so the
wizard is driven through its Win32 windows: Windows Installer's dialog
controls are standard windows (buttons, static text, check boxes), owned
by the msiexec process started here.

Starts `msiexec <Action> <Target> /l*v <Log> <Properties...>` with its full
UI, then for each name in -Steps waits for an enabled, visible button whose
text starts with it, saves the page as <Shots>\<Prefix>-<n>-<step>.png
(PrintWindow), prints the page's visible text and check boxes, and clicks
the button. Prints `exit <code>` when msiexec has exited.
#>
param(
    [Parameter(Mandatory)] [string] $Action,
    [Parameter(Mandatory)] [string] $Target,
    [Parameter(Mandatory)] [string] $Log,
    [Parameter(Mandatory)] [string] $Shots,
    [Parameter(Mandatory)] [string] $Prefix,
    # Comma-separated: -File passes each parameter as one string.
    [Parameter(Mandatory)] [string] $Steps,
    [string] $Properties = ''
)
$ErrorActionPreference = 'Stop'
# The pages' text may be Chinese; wizard.py reads UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;

public static class Wizard {
    delegate bool EnumProc(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc callback, IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr window, int index);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }

    public static List<IntPtr> Pages(int pid) {
        var found = new List<IntPtr>();
        EnumWindows((window, data) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == (uint) pid && IsWindowVisible(window)) found.Add(window);
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static List<IntPtr> Controls(IntPtr page) {
        var found = new List<IntPtr>();
        EnumChildWindows(page, (window, data) => { if (IsWindowVisible(window)) found.Add(window); return true; }, IntPtr.Zero);
        return found;
    }
    public static string Text(IntPtr window) {
        var text = new StringBuilder(1024);
        GetWindowText(window, text, text.Capacity);
        return text.ToString();
    }
    public static string Class(IntPtr window) {
        var name = new StringBuilder(256);
        GetClassName(window, name, name.Capacity);
        return name.ToString();
    }
    // BS_CHECKBOX, BS_AUTOCHECKBOX, BS_3STATE, BS_AUTO3STATE.
    public static bool IsCheckBox(IntPtr window) {
        int kind = GetWindowLong(window, -16) & 0xF;
        return Class(window) == "Button" && (kind == 2 || kind == 3 || kind == 5 || kind == 6);
    }
    public static bool IsPushButton(IntPtr window) {
        int kind = GetWindowLong(window, -16) & 0xF;
        return Class(window) == "Button" && (kind == 0 || kind == 1);
    }
    // BM_CLICK, posted: a button's handler may run the whole install.
    public static void Click(IntPtr button) { PostMessage(button, 0x00F5, IntPtr.Zero, IntPtr.Zero); }
    public static void Shot(IntPtr window, string path) {
        Rect rect;
        GetWindowRect(window, out rect);
        using (var bitmap = new Bitmap(Math.Max(1, rect.Right - rect.Left), Math.Max(1, rect.Bottom - rect.Top))) {
            using (var graphics = Graphics.FromImage(bitmap)) {
                IntPtr dc = graphics.GetHdc();
                PrintWindow(window, dc, 2); // PW_RENDERFULLCONTENT
                graphics.ReleaseHdc(dc);
            }
            bitmap.Save(path, System.Drawing.Imaging.ImageFormat.Png);
        }
    }
}
'@
New-Item -ItemType Directory -Force $Shots | Out-Null

$arguments = @($Action, "`"$Target`"", '/l*v', "`"$Log`"") + @($Properties -split ',' | Where-Object { $_ })
# msiexec is a GUI program; its wizard window is what this test drives.
$msiexec = Start-Process msiexec.exe -ArgumentList $arguments -PassThru
$null = $msiexec.Handle  # keeps ExitCode readable after exit

# The msiexec started here, or a client it hands the UI to.
function Get-Pages {
    foreach ($process in @(Get-Process msiexec -ErrorAction SilentlyContinue)) { [Wizard]::Pages($process.Id) }
}
function Find-Button([string] $step) {
    foreach ($page in (Get-Pages)) {
        foreach ($control in [Wizard]::Controls($page)) {
            if ([Wizard]::IsPushButton($control) -and [Wizard]::IsWindowEnabled($control) -and
                [Wizard]::Text($control).Replace('&', '').StartsWith($step)) {
                return @($page, $control)
            }
        }
    }
    $null
}

$index = 0
foreach ($step in $Steps -split ',') {
    $index++
    $deadline = (Get-Date).AddSeconds(600)
    $found = $null
    while (-not ($found = Find-Button $step)) {
        if ($msiexec.HasExited) { throw "msiexec exited ($($msiexec.ExitCode)) before step $step" }
        if ((Get-Date) -gt $deadline) {
            $names = foreach ($p in (Get-Pages)) {
                "[$([Wizard]::Text($p))] " + ((([Wizard]::Controls($p)) | Where-Object { [Wizard]::IsPushButton($_) } | ForEach-Object { [Wizard]::Text($_) }) -join ', ')
            }
            throw "no enabled button '$step' (pages: $($names -join ' | '))"
        }
        Start-Sleep -Milliseconds 300
    }
    $page, $button = $found
    Start-Sleep -Milliseconds 500  # let the page finish painting
    $name = '{0}-{1}-{2}' -f $Prefix, $index, ($step -replace '[^\w]', '')
    try { [Wizard]::Shot($page, (Join-Path $Shots "$name.png")) } catch { Write-Output "screenshot $name failed: $($_.Exception.Message)" }
    $controls = [Wizard]::Controls($page)
    $texts = foreach ($c in $controls) { if (-not [Wizard]::IsPushButton($c)) { [Wizard]::Text($c) } }
    $boxes = @(foreach ($c in $controls) { if ([Wizard]::IsCheckBox($c)) { [Wizard]::Text($c) } })
    Write-Output "page $name [$([Wizard]::Text($page))]: $(($texts | Where-Object { $_ }) -join ' / ')"
    Write-Output "checkboxes $name`: $($boxes.Count) $($boxes -join ', ')"
    [Wizard]::Click($button)
    Start-Sleep -Seconds 1  # the next page replaces this one
    # Windows PowerShell reads this file as ANSI: the Chinese Install,
    # Repair and Remove are written as escapes.
    if ($step -match '^(Install|Repair|Remove|安装|修复|删除)') {
        Start-Sleep -Seconds 2
        foreach ($p in (Get-Pages)) {
            try { [Wizard]::Shot($p, (Join-Path $Shots "$Prefix-$index-progress.png")) } catch { }
        }
    }
}
if (-not $msiexec.WaitForExit(600000)) { throw 'msiexec did not exit after the last step' }
Write-Output "exit $($msiexec.ExitCode)"
