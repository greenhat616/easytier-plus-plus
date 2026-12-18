"""Smoke test of the release packages on a fresh hosted runner (PK5, doc#16).

release-package.yml runs this file directly (not through the tier3 test
binary) on the packages it is about to publish:

- ETD_RELEASE: the release package (.msi on Windows, .deb on Linux), byte
  for byte what the release carries;
- ETD_RELEASE_NEXT: the same source built and stamped as the next patch
  version, so the upgrade replaces the service image. It is a test artifact
  and never published.

ETD_G2_PACKAGE_BIN names the release payload extracted to a folder that
outlives the uninstall, and ETD_G2_SHA is the upstream kernel digest.
The installed package's edpp-ctl talks to the running service. Each case installs the
release package, checks the service serves from the payload image as owned
by the package, upgrades to the next version keeping the install
key and ledger settings, and removes the package; Service.installed compares
the machine with before the install (zero drift but the maintenance lock).
"""

import os
import sys
from pathlib import Path

from product import run_installed_network
from service import Service, digest, packaged_core_dir, require_runner


def build_version(package_version):
    """The SemVer build version a package version stands for (topic#159).

    MSI 0.2.0.N is beta N and 0.2.0.(100+N) release candidate N; Debian
    0.2.0~beta.1-1 is 0.2.0-beta.1 with package revision 1.
    """
    if sys.platform == "win32":
        fields = package_version.split(".")
        if len(fields) == 4:
            n = int(fields[3])
            pre = f"beta.{n}" if n < 100 else f"rc.{n - 100}"
            return ".".join(fields[:3]) + "-" + pre
        return package_version
    return package_version.rsplit("-", 1)[0].replace("~", "-")


def assert_package_build(service, payload, package_version):
    """The installed UI, CLI and answering host must report the package version."""
    version = build_version(package_version)
    suffix = ".exe" if sys.platform == "win32" else ""
    for name in ("edpp-host", "edpp-ctl"):
        reported = service.call(payload / (name + suffix), "--version").strip()
        assert reported == f"{name} {version}", reported
    # The Windows UI is a GUI binary without stdout; check the exact compiled
    # About version label in the installed image instead of launching it.
    label = f"Easytier++ {version}".encode()
    assert label in (payload / ("edpp-ui" + suffix)).read_bytes(), label
    reported = service.ctl("status")["host"]["build"]
    assert reported == version, reported
    print(f"UI About, host and CLI version and serving host build: {version}", flush=True)


def msi_release():
    import package as msi

    service = msi.package_service(release=True)
    release, next_ = Path(os.environ["ETD_RELEASE"]), Path(os.environ["ETD_RELEASE_NEXT"])
    removed = []

    def install():
        result = msi.msiexec("/i", release, "install")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"

    def uninstall():
        result = None
        for code, version in msi.products():
            removed.append(version)
            result = msi.msiexec("/x", code, f"uninstall-{version}")
        assert result is not None, "no Easytier++ product to uninstall"
        return result

    with service.installed(install=install, uninstall=uninstall):
        [(code, version)] = msi.products()
        for name in ("edpp-ui.exe", "edpp-host.exe", "edpp-ctl.exe"):
            assert (msi.PAYLOAD / name).is_file(), f"payload misses {name}"
        core = packaged_core_dir(msi.PAYLOAD) / "easytier-core.exe"
        assert digest(core) == digest(service.bundle / core.name), "the MSI core differs from the release payload"
        assert (msi.MENU / "Easytier++.lnk").is_file(), "no Start menu shortcut"
        msi.assert_native_service(service)
        assert digest(service.host) == digest(service.installer)
        if os.environ.get("ETD_SIGNING_ENABLED") == "true":
            signature = service.call(msi.POWERSHELL, "-NoProfile", "-NonInteractive", "-Command",
                                     "([string](Get-AuthenticodeSignature -LiteralPath "
                                     "([Environment]::GetFolderPath('ProgramFiles') + "
                                     r"'\Easytier++\edpp-host.exe')).Status)")
            assert signature.strip() == "Valid", signature
        assert_package_build(service, msi.PAYLOAD, version)
        run_installed_network(service)
        key = digest(service.state / "repair-index.json")
        kept = msi.settings(service)
        assert msi.msiexec("/fa", release, "repair").returncode == 0
        msi.serving(service, "repaired package")
        assert_package_build(service, msi.PAYLOAD, version)
        assert digest(service.state / "repair-index.json") == key and msi.settings(service) == kept

        result = msi.msiexec("/i", next_, "upgrade")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"
        [(code_next, version_next)] = msi.products()
        assert code_next != code and version_next != version, msi.products()
        msi.serving(service, "upgraded service")
        assert_package_build(service, msi.PAYLOAD, version_next)
        assert digest(service.state / "repair-index.json") == key, "the install key changed"
        assert msi.settings(service) == kept, "the ledger settings changed"
        msi.no_backups(service)
        print(f"upgraded to {version_next} ({code_next}): install key and settings kept", flush=True)
    assert removed == [version_next], removed
    msi.nothing_left(service, "release uninstall")
    assert not msi.machine_path_has_payload()
    assert not msi.service_registered(), "the service is still registered"
    print("uninstalled: no product, payload, shortcut or service", flush=True)


def deb_release():
    import deb

    service = Service(package_payload=deb.PAYLOAD)
    release, next_ = Path(os.environ["ETD_RELEASE"]), Path(os.environ["ETD_RELEASE_NEXT"])

    def install():
        result = deb.apt_install(release, "install")
        assert result.returncode == 0, f"apt-get exited {result.returncode}"

    def purge():
        return deb.run("apt-get", "purge", "-y", deb.PACKAGE, name="purge")

    with service.installed(install=install, uninstall=purge):
        assert deb.status() == "ii", deb.status()
        version = deb.version()
        deb.package_files_present()
        assert digest(service.host) == digest(deb.PAYLOAD / "edpp-host")
        assert_package_build(service, deb.PAYLOAD, version)
        record = deb.journal()
        assert record.get("owner") == deb.OWNER, record
        install_id = record["install_id"]
        key = digest(service.state / "repair-index.json")
        kept = deb.settings(service)
        print(f"installed {version}: the service serves from the payload image, owned by "
              f"{deb.OWNER}", flush=True)

        result = deb.apt_install(next_, "upgrade")
        assert result.returncode == 0, f"apt-get exited {result.returncode}"
        version_next = deb.version()
        assert deb.status() == "ii" and version_next != version, (deb.status(), version_next)
        # dpkg itself orders them: the release before the next build, and
        # a beta or release candidate before its release.
        ordered = [(version, version_next)]
        if "~" in version:
            ordered.append((version, version.split("~", 1)[0] + "-1"))
        for older, newer in ordered:
            deb.command("dpkg", "--compare-versions", older, "lt", newer)
        print(f"dpkg orders {', '.join(f'{a} < {b}' for a, b in ordered)}", flush=True)
        deb.serving(service, "upgraded service")
        assert digest(service.host) == digest(deb.PAYLOAD / "edpp-host")
        assert_package_build(service, deb.PAYLOAD, version_next)
        record = deb.journal()
        assert record["install_id"] == install_id and "upgrade" not in record, record
        assert digest(service.state / "repair-index.json") == key, "the install key changed"
        assert deb.settings(service) == kept, "the ledger settings changed"
        deb.no_backups(service)
        print(f"upgraded to {version_next}: install id, install key and settings kept", flush=True)
    assert deb.not_installed(), deb.status()
    deb.package_files_absent()
    assert not deb.UNIT.exists(), "purge left the unit"
    print("purged: no payload, link, desktop entry, icon, unit or package", flush=True)


if __name__ == "__main__":
    require_runner()
    cases = {"msi_release": msi_release, "deb_release": deb_release}
    cases[sys.argv[1]]()
