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
version to it and replace each other through `AllowDowngrades`. nfpm's own
version parsing is off (`version_schema: none`): its Arch packager drops the
pre-release from `.PKGINFO` (nfpm 2.49.0). File names keep the SemVer form
(`easytierpp_0.2.0-beta.1-1_amd64.deb`). The smoke jobs check the order with dpkg, rpm
and pacman themselves.

## Two folders

A package owns only its **payload folder**; the service owns its **protected folder**.

| | Windows | Owner |
| --- | --- | --- |
| Payload | `C:\Program Files\Easytier++` by default, including the host, UI, CLI and cores | Windows Installer |
| Runtime | `C:\ProgramData\EasytierPP` and `C:\ProgramData\EasytierPP.maintenance` | The host and its maintenance lock |

The service runs the packaged image and uses the protected kernel bundle verified
against its embedded `cores.lock`. MSI, PKG and Linux packages allow replacement
in either direction. When the schema number is higher, startup rebuilds only if
the entire schema and all rows are understood and all effects are closed.
The host first saves the checkpointed database in a new
`ledger-v<version>-<index>.bak/` inside the private state directory. It carries
the existing grants, epoch counters and state into the rebuilt database.
Unknown layouts or pending effects require the newer host to recover first.
Preserve backups separately before uninstalling.

## Windows MSI

`packaging/windows/Product.wxs.tmpl` is rendered by `cargo xtask dist` and built with
**WiX 7.0.1**: a per-machine MSI, signed on a release (see [Release workflow](#release-workflow)), with a fixed UpgradeCode for major upgrades and a Start menu
shortcut to `edpp-ui.exe`. The service name is `edpp-host`.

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
cargo build --locked --release --manifest-path tools/msi-ca/Cargo.toml --target-dir target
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
or removal. Administrators can choose a dedicated directory under a protected
parent with `INSTALLFOLDER="D:\Apps\Easytier++"` or a transform. The MSI records
the resolved path under `HKLM\SOFTWARE\EasytierPP.Package` for discovery,
repair, upgrade and removal. ProtectPayload blocks permission inheritance and
restricts modification to SYSTEM and administrators before service installation.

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
read by the service during initialization. LocalSystem and every member of the local
Administrators group may always use the service, elevated or not: an administrator's
Easytier++ window that is not run as administrator gets the Control role (networks), and
access control, the portal and host settings ask for it to be run as administrator. A
standard user needs an allow-list entry. Only a local or domain account SID is accepted
(`S-1-5-21-<domain>-<RID>`, RID 1000 or above): `etd-host` refuses groups and well-known
SIDs such as Everyone, Users or Administrators, and the package refuses a value with a
quote or a space before any change. It is not a Secure property, so set it from an
elevated prompt; from a non-elevated one Windows Installer drops it, and a standard
user's elevated (policy) install cannot pass it.

### Custom actions

Build the [native actions](../../tools/msi-ca/README.md) in the same Cargo target
directory as the product. The signing hook signs a staging copy of the DLL
before WiX embeds it in the Binary table. The package records SHA-256 digests
of the staged host and CLI. ProtectPayload verifies both before InstallServices
on every install and repair, including manual and disabled services. The
actions that invoke those images directly recheck their digests and keep
read-only handles open through process creation.

Windows Installer stops the old packaged service through ServiceControl. A
verified legacy CLI installation is removed with its own uninstaller, which
clears its networks and grants. Save these before migration. No running
service handshake or rollback policy is required for replacement.

Choose a new dedicated directory. Before removing an older product the
installer checks the resolved target and its parents against the machine
registration. It retains that result across removal and rechecks the paths
before writing files. An unrelated file in the registered directory can stay
through upgrades. First installation creates a protected leaf.

The MSI adds the install directory to machine PATH and registers the CLI
under App Paths. It checks the service registration, protects the payload
and verifies the new build. A readiness timeout logs a warning. On final
removal, CleanupRuntime runs after service stop and before service deletion.
Failure can leave private runtime data for recovery without rolling back
the uninstall. A major upgrade skips runtime cleanup.

## Linux packages

`packaging/linux/nfpm.yaml.tmpl` is rendered by `cargo xtask dist` and built with
**nfpm 2.49.0** into three packages from one definition: `easytier-desktop_<v>-1_amd64.deb`,
`easytier-desktop-<v>-1.x86_64.rpm` and `easytier-desktop-<v>-1-x86_64.pkg.tar.zst` (Arch).
They are not signed (the sign hook is `none` for Linux).

| Path | What |
| --- | --- |
| `/usr/lib/easytierpp/` | Host, CLI, UI and kernel bundle |
| `/usr/bin/easytierpp`, `/usr/bin/edpp-ctl` | Links into the payload |
| `/usr/lib/systemd/system/edpp-host.service` | Vendor unit |
| `/var/lib/easytierpp`, `/var/lib/easytierpp-maintenance` | Private runtime state and maintenance records |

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

Before replacing a packaged image the manager stops the service. Debian
configures in postinst, RPM activates in posttrans, and Arch uses a
pre-transaction hook and post_upgrade. A fresh Arch installation stays
disabled. Upgrades respect disabled and masked units and local overrides.
The hooks check the package marker and loaded vendor fragment before acting.
An unmasked full replacement unit blocks configuration and is left alone
on removal. Legacy migration remembers the previous enable and activity policy.

Existing easytierpp groups are reused. Only successful creation records a
GID for removal. The host gives the group control access, so administrators
should review its membership before installation. Removal attempts to stop
and disable the unit, clean the runtime and remove the matching package-created
group. Cleanup failures do not prevent package removal. Without systemd the
hooks leave service management to the booted system.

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
(Windows Installer compares the first three fields only). The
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
clears service-only profiles and grants. The PKG saves a private copy of the
previous CLI tree under the maintenance directory before that handoff. Reconnect through the GUI or the
installed `edpp-ctl`. A PKG repair or subsequent upgrade keeps runtime state.
The host grants administration to root and control to the local `easytierpp`
group. An administrator must explicitly add any users who need group access.

The two receipts cover `/Applications/Easytier++.app` and the LaunchDaemon
plus `/Library/Application Support/easytierpp/`. Moving the app to Trash leaves
the service running. To remove both, run
`sudo "/Library/Application Support/easytierpp/uninstall"`. Runtime cleanup failures are reported and
receipt-based file removal continues. The GUI package records the root-owned
bundle and file identities and hashes. An application replaced, changed or
taken over by another account is left in place. The installer and uninstaller never remove shared
directories recursively. The host owns its private state and IPC directory.

Build on the target Mac with Xcode command line tools. Set `ETD_BUILD_VERSION`
when compiling if overriding the package version. Unsigned manual runs exercise the PKG on a fresh smoke runner. Signed
runs (including tags) omit macOS unless the repository variable
`ETD_MACOS_SIGNING` is `true`. Enable it only after provisioning the
`apple-signing` environment with the two Developer ID identities in
`APPLE_IDENTITIES_P12_BASE64`, its `APPLE_IDENTITIES_PASSWORD`, the
`APPLE_ACCOUNT` and `APPLE_APP_PASSWORD` secrets, and the `APPLE_TEAM_ID`,
`APPLE_APPLICATION_IDENTITY` and `APPLE_INSTALLER_IDENTITY` variables. A failed
signature, ticket or smoke check then blocks publication. The checksum job
verifies the same archive digest as the smoke runner.

For a local signed build use `--sign-hook developer-id` with
`ETD_MACOS_APPLICATION` and `ETD_MACOS_INSTALLER` naming Developer ID identities
in the Keychain and `ETD_NOTARY_PROFILE` naming a stored notarytool profile.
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

On disposable Windows runners, `package.py` covers legacy migration, repair,
same-version rebuilds, upgrades and downgrades, service policy and removal
with damaged state and rollback disabled. `setup.py` tests the signed wrapper
and `wizard.py` checks administrator-selected folders, ACLs and language changes.
For the language tests the default install is English (1033) and `TRANSFORMS=:2052`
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

The deb, RPM and Arch suites check service replacement in both directions,
policy preservation and package removal. Debian also checks an existing
group, an administrator override and cleanup with missing ownership data.
The macOS suite covers PKG replacement, downgrade, receipt-based removal
and preservation of unrelated files.
