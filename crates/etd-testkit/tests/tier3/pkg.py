"""Exercise the actual product archive on a disposable macOS runner."""
import fcntl
import os
import plistlib
import re
import shutil
import sys
import tempfile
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
MAINTENANCE = ROOT.with_name("easytierpp-maintenance")
PLIST = Path("/Library/LaunchDaemons/edpp-host.plist")
APP = Path("/Applications/Easytier++.app")
TOOL = ROOT / "uninstall"
RECEIPTS = ["org.easytier.easytierpp." + part for part in ("service", "gui")]


def diagnostic_tail(text):
    lines = [line[:500] for line in text.splitlines()
             if not re.search(r"secret|password|token|credential|keychain|authorization", line, re.IGNORECASE)]
    return "\n".join(lines[-40:])


def install(pkg, success=True, *, rejection=None):
    log = Path("/var/log/install.log")
    before = log.stat() if log.exists() else None

    def transaction_log():
        if not log.exists():
            return ""
        with log.open("rb") as stream:
            current = os.fstat(stream.fileno())
            same = before and before.st_ino == current.st_ino and before.st_size <= current.st_size
            start = before.st_size if same else 0
            stream.seek(max(start, current.st_size - 128 * 1024))
            lines = stream.read().decode(errors="replace").splitlines()
        return diagnostic_tail("\n".join(line for line in lines if re.search(
            r"easytier|edpp-host|preinstall|postinstall|package_script_service|installer\[", line, re.IGNORECASE)))

    result = command("/usr/sbin/installer", "-pkg", pkg, "-target", "/", check=False, timeout=360)
    print(f"{pkg.name}: installer exit {result.returncode}", flush=True)
    if result.returncode:
        print(diagnostic_tail(result.stdout + "\n" + result.stderr), flush=True)
        print(f"{log} (this transaction):\n{transaction_log()}", flush=True)
    assert (result.returncode == 0) == success
    if rejection:
        eventually("specific installer refusal: " + rejection, transaction_log,
                   lambda tail: "Easytier++: " + rejection in tail, timeout=5)


def pid():
    job = command("launchctl", "print", "system/edpp-host").stdout
    current = int(re.search(r"(?m)^\s*pid = (\d+)$", job)[1])
    process = psutil.Process(current)
    assert process.exe() == str(ROOT / "edpp-host")
    assert process.cmdline()[1:] == ["run", "--mode", "service"]
    assert [p.pid for p in psutil.process_iter(["exe"]) if p.info["exe"] == process.exe()] == [current]
    assert command("launchctl", "print", "system/easytier-desk-host", check=False).returncode == 113
    return current


def disabled():
    settings = command("launchctl", "print-disabled", "system").stdout
    return bool(re.search(r'"edpp-host"\s*=>\s*(disabled|true)', settings))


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
    with tempfile.TemporaryDirectory() as directory:
        common = Path(os.environ["GITHUB_WORKSPACE"]) / "packaging/macos/common.sh"
        command("/bin/bash", "-p", Path(__file__).with_name("pkg-policy.sh"), common, directory)
    first, newer = (Path(os.environ[key]) for key in ("ETD_PKG_A", "ETD_PKG_B"))
    os.environ.setdefault("ETD_G2_PACKAGE_BIN", str(first.parent / "payload"))
    service = Service(package_payload=ROOT)
    index = service.state / "repair-index.json"
    ledger = service.state / "ledger.sqlite3"
    foreign = ROOT / "administrator-file"

    def replace_cli():
        cli = Service()
        command(cli.installer, "install", timeout=300)
        serving(cli)
        assert (cli.state / "native-adapter-history.json").is_file()
        old = install_key(index)
        # Same path and version but a different executable inode. The live
        # peer must remain untouched until its actual image is restored.
        previous = pid()
        original_image = cli.host.with_suffix(".original")
        cli.host.rename(original_image)
        try:
            shutil.copy2(original_image, cli.host)
            install(first, success=False, rejection="running service differs from installed file")
            assert psutil.pid_exists(previous)
        finally:
            original_image.replace(cli.host)
        assert pid() == previous
        # The historical uninstaller recursively removes its installation.
        # A foreign file, even below a known directory, must stop the handoff.
        extra = cli.cores / ".administrator-file"
        extra.write_bytes(b"keep")
        install(first, success=False, rejection="unexpected old kernel directory: cores/.administrator-file")
        assert extra.read_bytes() == b"keep" and install_key(index) == old
        assert pid() == previous
        serving(cli)
        extra.unlink()
        install(first)
        assert verify(service, first) != previous
        assert install_key(index) != old and not serving(service)["instances"]

    def remove():
        return command(TOOL, timeout=300, check=False)

    with service.installed(install=replace_cli, uninstall=remove):
        original = install_key(index)
        with (MAINTENANCE / "pkg.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            blocked = remove()
            assert blocked.returncode != 0 and "Easytier++: package maintenance busy" in blocked.stderr
            install(first, success=False, rejection="package maintenance busy")
        # Simulate the interval between Installer scripts.
        intent = MAINTENANCE / "package-installing"
        intent.write_text("enabled")
        try:
            assert remove().returncode != 0
        finally:
            intent.unlink()
        serving(service)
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
            assert not (MAINTENANCE / "package-removing").exists()
            assert not disabled()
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
    def interrupted_initialization():
        command("launchctl", "disable", "system/edpp-host")
        install(first)
        assert disabled()
        stopped()
        command("launchctl", "enable", "system/edpp-host")
        service.state.mkdir(mode=0o700)
        record = service.state / "installed-group"
        record.touch(mode=0o600)
        phase = MAINTENANCE / "packaged-runtime.json"
        phase.write_text('"Initializing"')
        service.start()
        serving(service)
        gid = int(record.read_text())
        service.stop()
        stopped()
        # DirectoryService already committed creation, but Ready was never saved.
        phase.write_text('"Initializing"')
        service.start()
        serving(service)
        assert int(record.read_text()) == gid

    with service.installed(install=interrupted_initialization, uninstall=remove):
        verify(service, first)
        assert not serving(service)["instances"]
        service.stop()
        stopped()
        command("launchctl", "disable", "system/edpp-host")
        # Even a direct run during the destructive window must fail.
        guard = MAINTENANCE / "package-removing"
        guard.write_text("disabled")
        assert command(service.host, "run", "--mode", "service", check=False).returncode != 0
        install(first, success=False)
    assert disabled()
    command("launchctl", "enable", "system/edpp-host")
    assert not ROOT.exists() and not PLIST.exists() and not APP.exists()


if __name__ == "__main__":
    lifecycle()
