# Packaging

Release packages are built by `cargo xtask dist` (see [`xtask/README.md`](../../xtask/README.md)).
`.github/workflows/release-package.yml` builds, checks and smoke tests the Windows
MSI, Linux `.deb`/`.rpm`/Arch packages and macOS arm64 PKG.
The release workflow sets `ETD_BUILD_VERSION` to the package version before compiling
all three binaries; the UI About section, host handshake and CLI version use that
value. Unstamped source builds fall back to the Cargo package version. The test-only
next-patch package is rebuilt with its own version, too.

## Versions

A `v<version>` tag releases the workspace version; `v<version>-beta.N` and
`v<version>-rc.N` (N 1-99) release a beta or release candidate of it, drafted as a
GitHub prerelease that never becomes the latest release (topic#159). Each format
writes the version so that betas sort before release candidates and both before the
release:

| | `0.2.0-beta.1` | `0.2.0-rc.1` | `0.2.0` |
| --- | --- | --- | --- |
| Binaries (`ETD_BUILD_VERSION`) | `0.2.0-beta.1` | `0.2.0-rc.1` | `0.2.0` |
| MSI ProductVersion | `0.2.0.1` | `0.2.0.101` | `0.2.0` |
| deb, rpm | `0.2.0~beta.1-1` | `0.2.0~rc.1-1` | `0.2.0-1` |
| Arch | `0.2.0beta.1-1` | `0.2.0rc.1-1` | `0.2.0-1` |

Windows Installer ignores the fourth field, so all builds of one release are the same
version to it and replace each other through `AllowSameVersionUpgrades`. nfpm's own
version parsing is off (`version_schema: none`): its Arch packager drops the
pre-release from `.PKGINFO` (nfpm 2.49.0). File names keep the SemVer form
(`easytierpp_0.2.0-beta.1-1_amd64.deb`). The smoke jobs check the order with dpkg, rpm
and pacman themselves.

## Two folders

A package owns only its **payload folder**; the service owns its **protected folder**.

| | Windows | Owner |
| --- | --- | --- |
| Payload | `C:\Program Files\EasyTier Desktop\` (`etd-ui.exe`, `etd-host.exe`, `etd-ctl.exe`, `cores\<version>\*`) | Windows Installer: written, replaced and removed with the product |
| Protected | `C:\Program Files\EasyTierDesk\`, state in `C:\ProgramData\EasyTierDesk\`, lock in `C:\ProgramData\EasyTierDesk.maintenance\` | `etd-host`: created by `etd-host install` with its own ACLs, never in the MSI's file tables |

The package runs the payload's `etd-host` to install, upgrade or remove the service. The
kernel files in the payload are only the source `etd-host install`/`upgrade` imports and
verifies against its embedded `cores.lock`; the service never runs them from there.

## Windows MSI

`packaging/windows/Product.wxs.tmpl` is rendered by `cargo xtask dist` and built with
**WiX 7.0.1**: a per-machine MSI, signed on a release (see [Release workflow](#release-workflow)), with a fixed UpgradeCode for major upgrades and a Start menu
shortcut to `etd-ui.exe`. Users see the product as **Easytier++** (product name in Add or
Remove Programs, Start menu folder and shortcut, service display name); the internal
names stay: payload folder `EasyTier Desktop`, service `easytier-desk-host`, pipe,
AppUserModelID `EasyTier.Desktop` and UpgradeCode.

The MSI registers the `easytierpp://` URL scheme for all users
(`HKLM\SOFTWARE\Classes\easytierpp`, command `"etd-ui.exe" "%1"`), and the Linux
desktop entry declares `MimeType=x-scheme-handler/easytierpp;` with `Exec=... %u`. A link
`easytierpp://join?cfg=<payload>` carries the payload of the official
`https://easytier.cn/comp_cfg?cfg=<payload>` link: it starts Easytier++ (or hands the link to
the running window) and opens the simple-mode join form prefilled; it never joins by
itself. Uninstalling removes the registration. The macOS app declares the scheme in Info.plist.

The Windows binaries link the C runtime statically (`.cargo/config.toml` sets
`target-feature=+crt-static` for `x86_64-pc-windows-msvc`), so neither the MSI nor the
portable layout needs the VC++ Redistributable. The bundled `easytier-core.exe` imports
only system DLLs (its `msvcrt.dll` is the Windows one). The release workflow refuses a
binary that imports the VC++ runtime or the UCRT and starts the payload in a Server Core
container that has no runtime.

### Building

```powershell
dotnet tool install --global wix --version 7.0.1
wix eula accept wix7
wix extension add -g WixToolset.Util.wixext/7.0.1
wix extension add -g WixToolset.UI.wixext/7.0.1
cargo build --release -p etd-ui -p etd-host -p etd-ctl
cargo xtask fetch-cores --target host
cargo xtask dist        # target\dist\x86_64-pc-windows-msvc\easytier-desktop-<version>-x86_64.msi
```

One MSI carries both languages. `dist` builds `Product.wxs` as `-culture en-US` (the
package itself) and as `-culture zh-CN`, then `packaging/windows/embed-language.ps1`
(Windows PowerShell and the `WindowsInstaller.Installer` COM object) gives the Chinese
database the English one's ProductCode, stores the difference as a transform named `2052`
in the MSI's `_Storages` and adds 2052 to the summary Template (`x64;1033,2052`). Windows
Installer applies that transform on its own when the user's UI language is Chinese; this
behaviour is long established but not documented by Microsoft. `TRANSFORMS=:2052` applies
it explicitly. The script refuses to embed a transform that changes anything but text
(dialogs, messages, the launch check box's label and ProductLanguage), so the Chinese
install behaves like the English one. The upgrade search ignores language
(`MajorUpgrade IgnoreLanguage="yes"`): Windows registers the product as 1033 whichever
language it was installed in, and a Chinese package that looked only for 2052 products
refused to upgrade 0.1.21. The installer's own text is in `packaging/windows/en-US.wxl`
and `zh-CN.wxl`; the wizard's comes from WixToolset.UI.wixext.

WiX 6 and later binaries come under the Open Source Maintenance Fee EULA. This project
uses them as a non-commercial open source project and accepts the EULA explicitly:
`wix eula accept wix7` and `wix build -acceptEula wix7` (without it the build fails with
WIX7015). An organization with US$10,000 or more of annual revenue from using WiX that
rebuilds these packages must sponsor the WiX project; see
<https://docs.firegiant.com/wix/osmf/>.

### Installing

Opening the MSI shows a wizard: welcome, ready to install, progress, finish. There is no
licence page and no folder page. Opening it again on an installed product offers repair
or removal. The install folder is always `C:\Program Files\EasyTier Desktop`: the
elevated custom actions run the `etd-host.exe` in it, so a folder a standard user can
write would let them run code as LocalSystem. The package sets the folder again after
costing (`SetInstallFolder`), in both sequences, so `INSTALLFOLDER=...` on the command
line or in a transform's Property or Directory rows does not move it. A transform can
also delete that action, but transforms are chosen by whoever runs the elevated install,
who could change the custom actions just as well.

The finish page has a **Launch Easytier++** check box, checked by default, after a first
install or an upgrade. The wizard's dialogs run in the msiexec process the user started,
and only the execute sequence is elevated: opened from Explorer, Easytier++ starts as the
signed-in user without administrator rights. Started from an elevated prompt, msiexec
itself is elevated (`MsiRunningElevated`) and nothing would drop those rights, so the
check box is not shown and nothing is launched. Silent (`/qn`) and basic (`/qb`) installs
show no finish page and never launch.

```powershell
msiexec /i easytier-desktop-<version>-x86_64.msi /qn /l*v install.log
msiexec /i easytier-desktop-<version>-x86_64.msi /qn ETD_ALLOW_USER=S-1-5-21-...-1001
msiexec /x easytier-desktop-<version>-x86_64.msi /qn
msiexec /i easytier-desktop-<version>-x86_64.msi TRANSFORMS=:2052   # Chinese, whatever the UI language
```

`ETD_ALLOW_USER` (optional) enrolls one more account SID as a service administrator,
passed to `etd-host install --allow-user`. LocalSystem and every member of the local
Administrators group may always use the service, elevated or not: an administrator's
Easytier++ window that is not run as administrator gets the Control role (networks), and
access control, the portal and host settings ask for it to be run as administrator. A
standard user needs an allow-list entry. Only a local or domain account SID is accepted
(`S-1-5-21-<domain>-<RID>`, RID 1000 or above): `etd-host` refuses groups and well-known
SIDs such as Everyone, Users or Administrators, and the package refuses a value with a
quote or a space before any change. It is not a Secure property, so set it from an
elevated prompt; from a non-elevated one Windows Installer drops it, and a standard
user's elevated (policy) install cannot pass it.

A package installs only where no service exists or as an upgrade of an installed
product. If the service is already installed without a matching product (installed with
`etd-host install`, or the product registration was lost), the package refuses before
any change: uninstall it first (`etd-host uninstall`). If you just uninstalled it, restart
Windows first: while any program still holds the service open, Windows keeps it marked
for deletion and the package still finds it. Same-version rebuilds upgrade
(`AllowSameVersionUpgrades`), so a rebuilt package replaces the installed product instead
of installing beside it; ICE61 flags this by design, and `wix build` runs no ICE
validation.

`etd-ctl.exe` is registered under App Paths
(`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\etd-ctl.exe`), which serves
the Run dialog (Win+R) and other ShellExecute callers only. **cmd and PowerShell do not
search App Paths**, and the package does not change `PATH`: in a terminal, run
`"C:\Program Files\EasyTier Desktop\etd-ctl.exe"` or add that folder to `PATH` yourself.

### Custom actions

All four run the payload's `etd-host.exe` (one exception below) through `WixQuietExec` (no console window) as
LocalSystem (`Impersonate="no"`). That LocalSystem token lacks SeDebugPrivilege: the
Windows Installer service's RequiredPrivileges omit it. `etd-host uninstall` therefore
reads loaded-driver paths from the kernel module list there, and still fails closed when
a path is incomplete (see the `etd-sysfx-os` README). Each command's output goes to the MSI log
(`/l*v`, lines starting `WixQuietExec`).

| Action | When | Runs | Scheduled |
| --- | --- | --- | --- |
| `InstallHostService` | no service yet (`NOT Installed AND NOT ETD_SERVICE_PRESENT`): a first install, or an upgrade after the service was removed | `etd-host install --owner [ProductCode] [--allow-user <SID>]` | last, before `InstallFinalize` |
| `RollbackHostInstall` | rollback of that install | `etd-host uninstall --only-owner [ProductCode]` (failure ignored) | before `InstallHostService` |
| `UpgradeHostService` | major upgrade over a service (`WIX_UPGRADE_DETECTED AND ETD_SERVICE_PRESENT`) | `etd-host upgrade` | last, before `InstallFinalize` |
| `UninstallHostService` | full removal (`REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE`) while either host image exists | `etd-host uninstall`: the payload's, or if it is gone the service's own `C:\Program Files\EasyTierDesk\etd-host.exe` | before `RemoveFiles` |

`ETD_SERVICE_PRESENT` comes from a registry search for the service's key
(`HKLM\SYSTEM\CurrentControlSet\Services\easytier-desk-host`), whoever installed it; a
launch condition refuses a first install while it is set. `--owner` records the
package's ProductCode in `etd-host`'s journal, and the rollback removes only an
installation recorded with that ProductCode: it can never remove a service this package
did not install.

`ETD_PAYLOAD_HOST` and `ETD_PROTECTED_HOST` come from file searches for the two
`etd-host.exe` images; a tool that deletes program files can remove either. They are
used only as conditions: a command line can set them, so both uninstall commands are
fixed paths and never contain their values, and they are not secure properties. With
neither image there is nothing of ours to run; the next install removes what is left
(below). A repair (`/f`) runs no custom action.

`MajorUpgrade` removes the old product inside the new one's transaction
(`afterInstallInitialize`). That removal sets `UPGRADINGPRODUCTCODE`, so it never runs
`etd-host uninstall`: the ledger, allow list and install key stay. Install and upgrade
run last so that no MSI action after them can fail; a committed `etd-host upgrade` is
therefore never undone by Windows Installer. Undoing it would put the old payload beside
a newer service, and running the old `upgrade` to downgrade could meet a ledger the new
version already migrated.

### What a failed custom action leaves behind

Windows Installer reports error 1603 and rolls back its own changes (payload, shortcut,
App Paths, product registration). What happens to the service:

- **First install fails** (`etd-host install` exits non-zero, for example because
  `C:\Program Files\EasyTierDesk` already exists and is not ours, or the service does
  not report ready in time): `etd-host install` rolls back what it created, using its
  journal, before it exits; `RollbackHostInstall` then runs
  `etd-host uninstall --only-owner [ProductCode]`, which removes only an installation
  this package recorded and otherwise does nothing (its failure is ignored). A service
  that existed before never reaches this point: the launch condition refuses first.
  The machine is as before, except `C:\ProgramData\EasyTierDesk.maintenance\` and its
  `host.lock`, which are kept by design. A foreign `EasyTierDesk` folder is left
  untouched; remove it, then install again.
- **Upgrade fails** (`etd-host upgrade` exits non-zero): `etd-host upgrade` has already
  restored the previous host image, kernel manifest and service registration and
  restarted the previous service (see [`cli-and-install.md`](../../crates/etd-host/docs/cli-and-install.md#upgrade)).
  Windows Installer then restores the previous product and payload. The previous
  version stays installed and running, with its state. Kernel directories the new
  version imported stay in the protected folder until `etd-host remove-core` or
  uninstall. If the restore itself failed, the service stays disabled with the upgrade
  stage recorded: run the new MSI again, or uninstall; both finish the restore first.
- **The machine loses power during an upgrade**: the recorded upgrade stage stops
  any host from starting on a half-replaced image. Install the new MSI again (or
  uninstall): `etd-host upgrade` restores the previous version, then upgrades.
- **Uninstall fails** (`etd-host uninstall` exits non-zero, for example while it waits
  for the service to stop): the product, payload and service registration stay; the
  service may be left disabled with its data, as `etd-host uninstall` reports. Run the
  uninstall again; `etd-host uninstall` resumes from its journal.
- **Uninstall is rolled back after `etd-host uninstall` succeeded** (a later MSI action
  fails, or the user cancels): `UninstallHostService` has no rollback, so Windows
  Installer restores the product and payload but the service and its data are gone. A
  repair runs no custom action and does not bring the service back. Install the next
  version (or any upgrade package): with no service present it runs `etd-host install`
  instead of `upgrade`. Or uninstall the product and install it again.

## Linux packages

`packaging/linux/nfpm.yaml.tmpl` is rendered by `cargo xtask dist` and built with
**nfpm 2.49.0** into three packages from one definition: `easytier-desktop_<v>-1_amd64.deb`,
`easytier-desktop-<v>-1.x86_64.rpm` and `easytier-desktop-<v>-1-x86_64.pkg.tar.zst` (Arch).
They are not signed (the sign hook is `none` for Linux).

| Path | What |
| --- | --- |
| `/usr/lib/easytier-desktop/` | `etd-ui`, `etd-host`, `etd-ctl`, `cores/<version>/easytier-core` (the payload) |
| `/usr/bin/easytier-desktop`, `/usr/bin/etd-ctl` | links into the payload |
| `/usr/share/applications/easytier-desktop.desktop` | desktop entry |
| `/usr/share/icons/hicolor/*/apps/easytier-desktop.{png,svg}` | icons |

No systemd unit is packaged: `etd-host install` writes
`/etc/systemd/system/easytier-desk-host.service`, creates the `easytier-desk` group and the
protected folder `/usr/local/lib/easytier-desk`, and starts the service. State lives in
`/var/lib/easytier-desk`, the maintenance lock in `/var/lib/easytier-desk-maintenance`.

The protected copy under `/usr/local/lib/easytier-desk` is deliberately not owned by the
package: `etd-host` copies its own image there so that the running service never
depends on files the package manager replaces, and only `etd-host uninstall` removes it.
Debian Policy (9.1.2) and the Fedora guidelines forbid a package from creating files
under `/usr/local`, so these packages are fit for distribution from this project but
not for a distribution's own repository: that would need the protected folder moved
(an `etd-host` and sysfx layout change with a migration).

### Building

```sh
cargo build --release -p etd-ui -p etd-host -p etd-ctl
cargo xtask fetch-cores --target host
# nfpm 2.49.0 on PATH (https://github.com/goreleaser/nfpm/releases/tag/v2.49.0)
cargo xtask dist        # target/dist/x86_64-unknown-linux-gnu/*.deb, *.rpm, *.pkg.tar.zst
```

`dist` runs whatever `nfpm` is on `PATH` and checks only that it reports version 2.49.0;
verifying where that binary came from is up to you. CI (the privileged `deb` job, and
PK5's release workflow) downloads the release archive and checks its SHA-256 before
use.

Build on the oldest distribution you support (doc#16 plans Ubuntu 22.04 for PK5): the
binaries need that glibc or newer, and `dist` writes that floor into the packages
(see [Dependencies](#dependencies)).

### Maintainer scripts

`packaging/linux/scripts/maintainer.sh` is rendered once per format and hook. Every hook
runs the payload's `etd-host`; a service is tagged with the owner `easytier-desktop-package`
when the package installs it, and the package upgrades or removes only a service with that
tag.

| Step | deb | rpm | Arch | Runs |
| --- | --- | --- | --- | --- |
| before unpacking a first install | `preinst install` | `%pre` with `1` | none | refuses if the service already exists |
| first install, or its retry | `postinst configure` (no old version) | `%post` with `1` | `post_install` | `etd-host install --owner easytier-desktop-package` |
| upgrade | `postinst configure <old>` | `%post` with `2`+ | `post_upgrade` | `etd-host upgrade --only-owner easytier-desktop-package` |
| full removal | `prerm remove` | `%preun` with `0` | `pre_remove` | `etd-host uninstall --only-owner easytier-desktop-package` |
| the old package during an upgrade | `prerm upgrade` | `%preun` with `1` | (not called) | nothing: the ledger and allow list stay |

- **An upgrade with no service** (it was uninstalled by hand, or systemd was missing when
  the package was installed): the hook runs `etd-host install` instead and says so.
- **A service that already exists** (installed with the CLI): deb and rpm refuse before
  anything is unpacked and name the command to remove it
  (`/usr/local/lib/easytier-desk/etd-host uninstall`). pacman cannot abort from a hook, so
  on Arch `post_install` says plainly that this package will not manage that service,
  prints how to remove it or let the package manage it, and the package's upgrades and
  removal leave it alone.
- **A retried first install** (`dpkg --configure -a` after a configure that stopped once
  the service had registered): `install --owner` again finds an installation recorded
  with the same owner and only starts it. An installation recorded with no owner or
  another one is refused, so the retry fails rather than taking it over.
- **No systemd** (a container): every hook prints a notice and succeeds. On a systemd
  host, run `/usr/lib/easytier-desktop/etd-host install --owner easytier-desktop-package`
  so the package's later upgrades and removal manage that service. Without `--owner` the
  service is ownerless: the hooks leave it alone, and you upgrade and remove it with
  `etd-host` yourself.
- Every hook runs with `PATH=/usr/sbin:/usr/bin:/sbin:/bin`, whatever the package manager
  passed.

### What a failed hook leaves behind

Package managers do not restore files when a script fails, and they differ in what they
record:

| | deb | rpm | Arch |
| --- | --- | --- | --- |
| after a failed install or upgrade hook | the new files unpacked, the package half-configured (`iF`) | the transaction completes: the new files installed, the scriptlet failure reported | the transaction completes: the new files installed, the hook's error printed |
| rerun the hook | `dpkg --configure -a` | none: run the command yourself | none: run the command yourself |

**First install fails** (`etd-host install` exits non-zero). `etd-host install` rolls
back what it created; if its rollback is incomplete it says so, and
`/usr/lib/easytier-desktop/etd-host uninstall --only-owner easytier-desktop-package`
resumes the cleanup. Fix the cause, then
`dpkg --configure -a` on deb, or on rpm and Arch run
`/usr/lib/easytier-desktop/etd-host install --owner easytier-desktop-package`; or remove
the package.

**Upgrade fails** (`etd-host upgrade` exits non-zero). The new payload is in
`/usr/lib/easytier-desktop` but the service still runs from the protected folder.
`etd-host upgrade` ends in one of these states and prints which:

| What `etd-host upgrade` printed | The service | What to do |
| --- | --- | --- |
| `upgrade rolled back` / `upgrade stopped; the previous service was restarted` | the previous version, restored and serving | fix the cause, then rerun the upgrade (below) |
| `…the ledger was (or may have been) migrated by the new version, so the previous host runs diagnostics-only` (or `whether the new version migrated the ledger is unknown`) | the previous version, diagnostics only: networks do not start | rerun the upgrade (below); the new version opens the migrated ledger |
| `…the previous service did not restart` | stopped | rerun the upgrade, or `/usr/local/lib/easytier-desk/etd-host resume-service` (see below) |
| `rollback incomplete…; the service stays disabled` or `an interrupted upgrade could not be restored` | disabled | rerun the upgrade, or `/usr/local/lib/easytier-desk/etd-host uninstall --only-owner easytier-desktop-package` and install again |

`resume-service` only re-enables and starts an installation whose journal records no
upgrade in progress; it refuses while one is recorded (an incomplete rollback or an
interrupted upgrade), and then only rerunning the upgrade or uninstalling helps.

Rerunning the upgrade: `dpkg --configure -a` on deb; on rpm and Arch,
`/usr/lib/easytier-desktop/etd-host upgrade --only-owner easytier-desktop-package`. Until
then the new `etd-ui` and `etd-ctl` talk to the previous host; if their contract versions
differ they report a version mismatch instead of working.

The deb suite exercises only the first row, and only the same build with a CI fault
injected, not one release upgrading to another: it shows dpkg left at `iF`, the previous
service serving, and `dpkg --configure -a` completing the upgrade.

**Removal fails** (`etd-host uninstall` exits non-zero): dpkg and rpm keep the package
installed; run the removal again, `etd-host uninstall` resumes from its journal. pacman
removes the files anyway: run
`/usr/local/lib/easytier-desk/etd-host uninstall --only-owner easytier-desktop-package`.

**Downgrades are not supported.** apt, dnf and pacman will install an older package, but
its postinst runs the older `etd-host upgrade`, which may refuse the ledger the newer
version wrote or leave the host diagnostics-only, and on deb the package stays at `iF`.
Recover by installing the newer package again.

### Dependencies

The Depends lists in `xtask/src/dist/linux.rs` come from the privileged `deb` job,
which prints, per binary, the libraries it links (`ldd`, with the owning Ubuntu package
from `dpkg -S`) and the library names it holds for loading at run time:

| Binary | Links | Loads at run time |
| --- | --- | --- |
| `etd-ui` | glibc, libgcc, libxcb, libxcb-xkb, libxkbcommon, libxkbcommon-x11 | Vulkan, EGL, Wayland client and EGL (renderdoc is an optional debugging hook, not a dependency) |
| `etd-host`, `etd-ctl` | glibc, libgcc | nothing more |

`etd-host` also runs `nft` and `ip` (`nftables`, `iproute2`), and the icons go into
`hicolor-icon-theme`'s folders, so every format depends on that package, which owns them. The deb names are installed
by that job and by the release workflow's Ubuntu 22.04 smoke test; the rpm and Arch names
are installed by its Fedora and Arch Linux container smoke tests.

- **The C library floor:** `dist` reads the highest `GLIBC_x.y` symbol version the three
  binaries need and writes `libc6 (>= x.y)` (deb) and `glibc >= x.y` (rpm), so an older
  distribution refuses the package instead of failing in its postinst. Arch is rolling
  and gets no bound.
- **A Vulkan driver** is recommended, not required (the loader is a dependency):
  deb `Recommends: mesa-vulkan-drivers | vulkan-icd`, rpm `Recommends: mesa-vulkan-drivers`,
  Arch `optdepends` `vulkan-driver`. Without one, `etd-ui` cannot open its window.

### When a forced uninstall left the product registered

Third-party "uninstall tools" can delete the program files and Windows Installer's
cached copy of the package (`C:\Windows\Installer\*.msi`) but leave the product
registered. Installing a newer package then has to remove the old product, which needs
the old package: an interactive install asks for it ("Use source", the old file name),
and a quiet one fails with 1603 ("The older version of Easytier++ cannot be removed").
The package file name carries its version, so the request names exactly one package.

- **Find the old package**: the `release-<version>` artifact of the release-package
  run that built it (kept 90 days), or the maintainers' archive of the packages they
  handed out. Packages are not published elsewhere.
- **Only the program files are gone** (the service and `C:\Program Files\EasyTierDesk`
  still exist): install the new package and point the "Use source" dialog at the
  folder holding the old one (not a folder with the new file of the same name). Or
  repair the old product from its package, which restores the files and the cached
  copy, then uninstall normally: `msiexec /fvomus <old>.msi`, then Settings › Apps.
- **The service or `C:\Program Files\EasyTierDesk` is gone too**: the same, with a
  package of this version or later: its `etd-host` recognises an installation whose
  files are gone (no service, install folder not found), reclaims what its ledger in
  `C:\ProgramData\EasyTierDesk` records, removes it and installs afresh. Earlier
  versions fail there with "os error 2".
- **Microsoft's Program Install and Uninstall troubleshooter** removes only the Windows
  Installer registration; the state folder and journal stay, and only a package of
  this version or later removes them. It is the last resort. We do not edit Windows
  Installer's registry ourselves.

## Phase 1 packaged service integration

Dispatch `privileged.yml` with `packaged_runtime` enabled and `static_ipv6_only`
disabled on the integration ref that contains A, B, C and G. The Linux recovery cell
also registers a systemd service from the protected `/usr/lib/easytierpp` fixture.
It uses the `package-managed-service` marker and the hash-qualified core directory.
The case tests first boot, restart, the read-only core directory, integrity refusal,
a missing repair index and a killed cleanup process followed by retry. The recovery
cells on all three platforms, Windows stop and Windows session exclusion still
exercise the CLI-installed service. The package jobs use fault-enabled builds and
keep the plain CLI payload separate.

Dispatch `release-package.yml` unsigned on the same integration ref and record both
run URLs against their common commit SHA. The artifact checks require B's hash layout.
The new runtime case also needs A's `cleanup-runtime` and C's packaged image lookup.

## Release workflow

`.github/workflows/release-package.yml` runs on a `v*` tag (which must name the workspace
version) and by hand (`workflow_dispatch`). It builds from the tree alone, with no build
cache:

| Job | Runner | What |
| --- | --- | --- |
| `package-windows` | windows-latest | Release binaries and WiX 7.0.1 produce the MSI. Tag builds and `sign` dispatches verify PE and MSI signatures. The extracted MSI must have the upstream SHA-256 core directory, pass the CI fixture marker scan, and ship without VC++ runtime or UCRT imports. |
| `package-linux` | **ubuntu-22.04** | Release binaries and nfpm 2.49.0 produce deb, rpm and Arch. The C library floor is at most 2.35. Each extraction is checked for CI fixture markers, the upstream SHA-256 directory, matching kernel bytes, and core paths protected from group and world writes. |
| `smoke-windows-clean` | windows-2022, Server Core ltsc2022 container (by digest) | `.github/scripts/clean-windows-check.ps1`: in an image without the VC++ runtime (checked), `etd-host`, `etd-ctl` and `easytier-core` run `--version` and `etd-ui` gets past the loader |
| `smoke-windows` | windows-latest | `tests/tier3/release.py msi_release` installs the MSI, runs a network using the installed CLI and kernel, upgrades, uninstalls and compares the machine with its initial state. |
| `smoke-linux` | ubuntu-22.04 | `release.py deb_release`: the same with apt, on the oldest supported Ubuntu |
| `smoke-rpm` | Fedora 43 container | `.github/scripts/rpm-smoke.sh`: scriptlets parse, root-owned files and modes, upgrade, and erasing leaves the file system as before the install (empty folders included); no systemd, so the hooks only print their notice |
| `smoke-arch` | Arch Linux container (`base-20261122.0.629543`, by digest) | `.github/scripts/arch-smoke.sh`: the same for the Arch package with pacman (`.INSTALL` parses, files, upgrade, removal leaves nothing) |
| `checksums` | ubuntu-latest | read-only: the two package artifacts by name, which must hold exactly the four release packages, and `SHA256SUMS.txt` over them |
| `release` | ubuntu-latest | only on a `v*` tag, and the only job with `contents: write`: a **draft** GitHub release with the packages, the sums and notes saying the MSI is signed and the Linux packages are not (a beta or release candidate is drafted as a prerelease, never latest), which a maintainer reviews and publishes |

Every action is pinned by commit SHA and the Fedora image by digest; nfpm, the WiX
7.0.1, WixToolset.Util.wixext 7.0.1 and WixToolset.UI.wixext 7.0.1 packages (installed through a NuGet
configuration whose only source is the checked folder, and the extracted extension
compared with the package) and the smoke tests' Python dependencies
(`.github/scripts/tier3-requirements.txt`, `pip --require-hashes`) are SHA-256 checked.
A manual run never gets write permission.

A tag builds the workspace version. Every other run builds a smoke version,
`<major>.<minor>.<run number>`, so that each package and its file name are unique
(Windows Installer compares the first three fields only). A release must therefore
raise the minor or major version: a patch-only release would be lower than the smoke
builds of its line and refused as a downgrade where one is installed. The
`release-<version>` artifact (packages and sums) is kept for 90 days, the repository's
maximum.

The smoke upgrades go to a test-only package of the next patch version (the same
binaries with bytes appended to `etd-host`), which is never published and never signed.

A `v*` tag, or a dispatch with `sign`, signs the Windows package (topic#159): the job
runs in the `release-signing` environment, which needs a maintainer's approval and
allows only `v*` tags, and in the `certum-signing` concurrency group. It signs in to
Certum SimplySign, runs `dist --sign-hook signtool` (the payload's unsigned programs,
including our signed copy of the kernel, which must still pass `check_sign`, then the
MSI), and signs out before anything else runs. The Linux packages are not signed.

## macOS PKG

Back up the original network configuration and credentials before replacing a
CLI or legacy installation. The installer runs its default uninstall, which
clears service-only profiles and grants. Reconnect through the GUI or the
installed `edpp-ctl`. A PKG repair or subsequent upgrade keeps runtime state.
The host grants administration to root and control to the local `easytierpp`
group. An administrator must explicitly add any users who need group access.

The two receipts cover `/Applications/Easytier++.app` and the LaunchDaemon
plus `/Library/Application Support/easytierpp/`. Moving the app to Trash leaves
the service running. To remove both, run
`sudo "/Library/Application Support/easytierpp/uninstall"`. If runtime
cleanup fails, keep the installed files, address the reported problem and
retry the same command. The installer and uninstaller never remove shared
directories recursively. The host owns its private state and IPC directory.

Build on the target Mac with Xcode command line tools. Set `ETD_BUILD_VERSION`
when compiling if overriding the package version.

Unsigned manual runs build and smoke-test the PKG without environment approval.
For a v* tag or a dispatch with signing enabled, configure the following in
the same `release-signing` environment as Windows.

| Kind | Name | Value |
| --- | --- | --- |
| Secret | `APPLE_CERTIFICATE_BASE64` | Base64 of one .p12 with exactly one Developer ID Application and one Developer ID Installer identity, including their private keys |
| Secret | `APPLE_CERTIFICATE_PASSWORD` | Password for the .p12 |
| Secret | `APPLE_API_KEY_BASE64` | Base64 of the App Store Connect team API key (.p8) |
| Variable | `APPLE_TEAM_ID` | Apple developer team of both signing certificates |
| Variable | `APPLE_API_KEY_ID` | App Store Connect key ID |
| Variable | `APPLE_API_ISSUER_ID` | App Store Connect issuer ID |

With all six empty, signing runs warn and omit macOS from the release.
Partial configuration fails the run. With all six present, a failed signature,
notarization, ticket or smoke check blocks publication. The checksum job
verifies the same archive digest as the smoke runner.

For a local signed build, prepare the release binaries and core bundle as
above, build xtask with `cargo build --locked -p xtask` and provide the six
environment values securely to `bash packaging/macos/sign.sh`. It resolves
both identities in a temporary keychain and runs `dist --sign-hook developer-id`.
The build signs the app, host, CLI, uninstaller and installer, submits the
archive, staples and verifies the ticket before computing its digest. The
pinned upstream core must already satisfy Apple's signing requirements.
Re-signing it would invalidate the upstream hash.

## Application icons

The Triad application and tray icon assets live under `packaging/assets/icons/` (documented in [`packaging/assets/README.md`](../../packaging/assets/README.md)):

- **Windows:** `packaging/assets/icons/app.ico` (multi-size 16–256 px) is embedded into `etd-ui.exe` as resource ID `1` (giving Start Menu shortcuts and taskbar pins the Triad icon automatically) and serves as the MSI Add/Remove Programs (`ARPPRODUCTICON`) icon.
- **Linux:** `packaging/assets/icons/hicolor/` provides the freedesktop hicolor PNG sizes (`16x16`–`256x256`) and scalable SVG under `easytier-desktop.{png,svg}`, matching the window `app_id` (`easytier-desktop`).
- **macOS:** `packaging/assets/icons/app.icns` provides the squircle `.icns` bundle icon for the installed app.

## Tests

The privileged workflow's `msi` suite (`etd-testkit --test tier3`, `tests/tier3/package.py`)
builds four test MSIs with `cargo xtask dist --allow-test-fixtures` and runs them on a
fresh Windows runner: a refused first install leaves nothing; a package over a
CLI-installed service is refused before any change and the service keeps serving; a
first install with `ETD_ALLOW_USER`, recorded as owned by its ProductCode; a same-version
rebuild and a major upgrade, both keeping install id, install key and ledger settings;
an upgrade whose new host never serves (rolled back by `etd-host` and by Windows
Installer); and an uninstall compared with the machine before install. Those test
packages carry the CI upgrade fault (`ci-test-fixtures`) and a debug `etd-ui`; without
`--allow-test-fixtures`, `dist` refuses both, and the workflow checks that it refuses
that `etd-host` (PK5 also checks the release artifacts).

The same suite then runs `tests/tier3/wizard.py`: `INSTALLFOLDER` set to a folder users
can write, on the command line or through a transform, still installs to `Program
Files\EasyTier Desktop`; the default install is English (1033) and `TRANSFORMS=:2052`
Chinese (2052); a `/qb` install launches nothing; and the wizard, driven through UI
Automation (`msi_wizard.ps1`), goes through install, upgrade, repair and removal in
English and an install in Chinese, saving a screenshot of every page (artifact
`msi-wizard-screenshots`). It then upgrades across languages: the Chinese 0.1.1 over an
English 0.1.0, and the real 0.1.21 release to a 0.2.0 test package in English and through
the Chinese wizard. The 0.1.21 MSI is downloaded from release-package run 47635289055
(artifact `release-windows`) and checked against its SHA-256 in `privileged.yml`. **That
artifact expires on 2027-03-06**; after that the step fails, and the MSI has to be
re-hosted (same file, same digest) and the download step pointed at the new location.
msiexec runs elevated on the runner, so the test checks that the finish page has no
launch check box and that nothing starts. The unelevated launch,
and Windows Installer choosing the Chinese transform by itself, need a non-administrator
desktop or a Chinese UI language that the runner does not have.

The `deb` suite (`tests/tier3/deb.py`) builds three test packages the same way and runs
them on a fresh Ubuntu runner: a package over a CLI-installed service is refused by its
preinst and the service keeps serving; a retried first install (`dpkg --unpack`, then
`dpkg --configure`) that fails over a CLI-installed service without touching it and
resumes the package's own registered service; a first install with its payload, links,
desktop entry and icons (root-owned, with their modes), recorded as owned by the package; an upgrade keeping install id,
install key and ledger settings; an upgrade whose new host never serves (rolled back by
`etd-host`, the old service keeps serving, dpkg leaves the package half-configured) and
its completion by `dpkg --configure -a`; and a purge compared with the machine before
install. Every hook branch of the three formats, Arch `pre_remove` with a version
argument included, is run against a stub `etd-host` by xtask's unit tests on Linux. The job
also checks that every path in the deb and Arch packages is root's and every folder is 0755.
