"""Exercise the actual product archive on a disposable macOS runner."""
import os
import plistlib
import re
import sys
from pathlib import Path

import psutil
from packaged_runtime import install_key, serving
from product import run_installed_network
from service import (
    Service,
    command,
    digest,
    eventually,
    packaged_core_dir,
    require_runner,
)

ROOT = Path("/Library/Application Support/easytierpp")
PLIST = Path("/Library/LaunchDaemons/edpp-host.plist")
APP = Path("/Applications/Easytier++.app")
TOOL = ROOT / "uninstall"
RECEIPTS = ["org.easytier.easytierpp." + part for part in ("service", "gui")]


def install(pkg, success=True):
    result = command("/usr/sbin/installer", "-pkg", pkg, "-target", "/", check=False, timeout=360)
    print(f"{pkg.name}: installer exit {result.returncode}", flush=True)
    assert (result.returncode == 0) == success, result.stdout[-500:]


def pid():
    job = command("launchctl", "print", "system/edpp-host").stdout
    current = int(re.search(r"(?m)^\s*pid = (\d+)$", job)[1])
    process = psutil.Process(current)
    assert process.exe() == str(ROOT / "edpp-host")
    assert process.cmdline()[1:] == ["run", "--mode", "service"]
    assert [p.pid for p in psutil.process_iter(["exe"]) if p.info["exe"] == process.exe()] == [current]
    assert command("launchctl", "print", "system/easytier-desk-host", check=False).returncode == 113
    return current


def stopped():
    assert command("launchctl", "print", "system/edpp-host", check=False).returncode == 113
    eventually("host exit", lambda: [p.pid for p in psutil.process_iter(["exe"])
                                     if p.info["exe"] == str(ROOT / "edpp-host")], lambda p: not p)


def verify(service, package):
    status = serving(service)
    assert status["host"]["build"] == (ROOT / "package-version").read_text()
    assert package.name.startswith(f"easytierpp-{status['host']['build']}-")
    assert (APP / "Contents/MacOS/edpp-ui").is_file()
    for receipt in RECEIPTS:
        command("pkgutil", "--pkg-info", receipt)
    assert (ROOT / "package-managed-service").read_bytes() == b""
    assert (ROOT / "run").is_dir() and service.runtime.is_dir()
    job = plistlib.loads(PLIST.read_bytes())
    assert job["Label"] == "edpp-host" and job["RunAtLoad"] and job["KeepAlive"]
    assert job["ProgramArguments"] == [str(service.host), "run", "--mode", "service"]
    for path in [ROOT, service.host, service.client, TOOL, PLIST, service.cores,
                 packaged_core_dir(ROOT), service.core]:
        assert not path.is_symlink() and path.stat().st_uid == 0 and not path.stat().st_mode & 0o022
    assert not service.core.stat().st_mode & 0o222
    service.verify_bundle(packaged=True)
    return pid()


def lifecycle():
    require_runner()
    assert sys.platform == "darwin" and not APP.exists() and not PLIST.exists()
    first, newer = (Path(os.environ[key]) for key in ("ETD_PKG_A", "ETD_PKG_B"))
    os.environ["ETD_G2_PACKAGE_BIN"] = str(first.parent / "payload")
    service = Service(package_payload=ROOT)
    index = service.state / "repair-index.json"
    ledger = service.state / "ledger.sqlite3"
    foreign = ROOT / "administrator-file"

    def replace_cli():
        cli = Service()
        command(cli.installer, "install", timeout=300)
        serving(cli)
        old = install_key(index)
        previous = pid()
        install(first)
        assert verify(service, first) != previous
        assert install_key(index) != old and not serving(service)["instances"]

    def remove():
        return command(TOOL, timeout=300, check=False)

    with service.installed(install=replace_cli, uninstall=remove):
        original = install_key(index)
        # Moving the application to Trash must not stop the daemon.
        current = pid()
        moved = APP.with_name("Easytier++-removed.app")
        assert not moved.exists()
        APP.rename(moved)
        try:
            assert pid() == current
            serving(service)
        finally:
            moved.rename(APP)
        install(first)
        assert verify(service, first) != current and install_key(index) == original
        run_installed_network(service)
        key = install_key(index)
        old_host = digest(service.host)
        install(newer)
        current = verify(service, newer)
        assert install_key(index) == key and digest(service.host) != old_host
        install(first, success=False)
        assert verify(service, newer) == current
        foreign.write_bytes(b"keep")
        service.stop()
        stopped()
        saved = index.with_suffix(".saved")
        index.rename(saved)
        before = digest(ledger)
        try:
            install(newer, success=False)
            stopped()
            assert digest(ledger) == before and install_key(saved) == key
        finally:
            saved.rename(index)
        install(newer)
        verify(service, newer)
        service.stop()
        stopped()
        before = digest(ledger)
        index.rename(saved)
        try:
            assert remove().returncode != 0
            stopped()
            assert digest(ledger) == before and install_key(saved) == key
            assert TOOL.exists() and PLIST.exists() and service.host.exists()
        finally:
            saved.rename(index)
        # Cleaning is terminal for serving. The context retries uninstall.
    stopped()
    assert foreign.read_bytes() == b"keep"
    foreign.unlink()
    ROOT.rmdir()
    assert not PLIST.exists() and not APP.exists()
    assert command("dscl", ".", "-read", "/Groups/easytierpp", check=False).returncode != 0
    for receipt in RECEIPTS:
        assert command("pkgutil", "--pkg-info", receipt, check=False).returncode != 0
    with service.installed(install=lambda: install(first), uninstall=remove):
        verify(service, first)
        assert not serving(service)["instances"]
    assert not ROOT.exists() and not PLIST.exists() and not APP.exists()


if __name__ == "__main__":
    lifecycle()
