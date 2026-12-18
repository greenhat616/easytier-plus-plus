"""Native package transactions on disposable systemd runners. rpm and Arch
reuse the same service, filesystem, upgrade and cleanup checks."""
import json
import os
import sqlite3
import stat
import sys
from contextlib import contextmanager
from pathlib import Path

from packaged_runtime import serving
from product import run_installed_network
from service import Service, command, digest, packaged_core_dir, require_runner

PACKAGE = "easytierpp"
PAYLOAD = Path("/usr/lib/easytierpp")
LINKS = {Path("/usr/bin/easytierpp"): PAYLOAD / "edpp-ui",
         Path("/usr/bin/edpp-ctl"): PAYLOAD / "edpp-ctl"}
DESKTOP = Path("/usr/share/applications/easytierpp.desktop")
SHARE = Path("/usr/share/easytierpp")
SKILL_FILES = [
    SHARE / "skills/edpp-ctl/SKILL.md",
    SHARE / "skills/edpp-ctl/references/apply-file.md",
]
ICONS = [Path(f"/usr/share/icons/hicolor/{size}/apps/easytierpp.png")
         for size in ("16x16", "24x24", "32x32", "48x48", "64x64", "128x128", "256x256")]
ICONS.append(Path("/usr/share/icons/hicolor/scalable/apps/easytierpp.svg"))
UNIT = Path("/usr/lib/systemd/system/edpp-host.service")
LOCAL_UNIT = Path("/etc/systemd/system") / UNIT.name
MARKER = PAYLOAD / "package-managed-service"
MAINTENANCE = Path("/var/lib/easytierpp-maintenance")
APT = {**os.environ, "DEBIAN_FRONTEND": "noninteractive"}


def run(*args, name):
    """A package manager command; prints what the hooks said."""
    result = command(*args, check=False, timeout=900, env=APT)
    print(f"{name}: {' '.join(str(a) for a in args)} -> exit {result.returncode}", flush=True)
    for line in (result.stdout + result.stderr).splitlines():
        if "easytierpp:" in line or "edpp-host" in line or "dpkg:" in line or line.startswith("E:"):
            print(f"  {line.strip()[:300]}", flush=True)
    return result


def apt_install(deb, name):
    return run("apt-get", "install", "-y", "--no-install-recommends", deb, name=name)


def status():
    """dpkg's two-letter state, desired then current (`ii` installed, `iF`
    half-configured, `in` wanted but not installed), or None when dpkg does
    not know the package."""
    result = command("dpkg-query", "-W", "-f=${db:Status-Abbrev}", PACKAGE, check=False)
    return result.stdout.strip() or None if result.returncode == 0 else None


def not_installed():
    state = status()
    return state is None or state[1:2] == "n"


def version():
    return command("dpkg-query", "-W", "-f=${Version}", PACKAGE).stdout.strip()


def settings(service):
    db = sqlite3.connect((service.state / "ledger.sqlite3").as_uri() + "?mode=ro", uri=True)
    try:
        payload = db.execute("SELECT payload FROM settings WHERE singleton = 1").fetchone()[0]
    finally:
        db.close()
    return payload.encode() if isinstance(payload, str) else bytes(payload)


def owned_by_root(path, mode):
    info = path.lstat()
    assert (info.st_uid, info.st_gid) == (0, 0), f"{path} is owned by {info.st_uid}:{info.st_gid}"
    assert stat.S_IMODE(info.st_mode) == mode, f"{path} has mode {stat.S_IMODE(info.st_mode):o}"


def package_files_present():
    core = packaged_core_dir(PAYLOAD)
    for file in (PAYLOAD / "edpp-ui", PAYLOAD / "edpp-host", PAYLOAD / "edpp-ctl", core / "easytier-core"):
        assert file.is_file(), f"payload misses {file}"
        owned_by_root(file, 0o755)
    for folder in (
        PAYLOAD,
        PAYLOAD / "cores",
        core,
        SHARE,
        SHARE / "skills",
        SHARE / "skills/edpp-ctl",
        SHARE / "skills/edpp-ctl/references",
    ):
        owned_by_root(folder, 0o755)
    assert MARKER.stat().st_size == 0 and stat.S_ISREG(MARKER.lstat().st_mode)
    for data in (UNIT, MARKER, DESKTOP, *SKILL_FILES, *ICONS):
        owned_by_root(data, 0o644)
    for link, target in LINKS.items():
        assert link.is_symlink() and link.resolve() == target, f"{link} -> {os.readlink(link)}"
    assert DESKTOP.is_file(), "no desktop entry"
    entry = DESKTOP.read_text(encoding="utf-8").splitlines()
    assert "MimeType=x-scheme-handler/easytierpp;" in entry, "the desktop entry has no easytierpp:// handler"
    assert "Exec=easytierpp %u" in entry, "the desktop entry does not pass the link on"
    assert all(skill.is_file() for skill in SKILL_FILES), [str(s) for s in SKILL_FILES if not s.is_file()]
    assert all(icon.is_file() for icon in ICONS), [str(i) for i in ICONS if not i.is_file()]


def package_files_absent():
    leftovers = [str(p) for p in [PAYLOAD, SHARE, DESKTOP, UNIT, LOCAL_UNIT, *LINKS, *ICONS,
                 Path("/var/lib/easytierpp"), MAINTENANCE / "package-gid",
                 MAINTENANCE / "packaged-runtime.json"] if p.exists() or p.is_symlink()]
    assert not leftovers, f"package files remain: {leftovers}"
    assert command("getent", "group", PACKAGE, check=False).returncode == 2


def systemctl(*args, check=True):
    return command("systemctl", *args, UNIT.name, check=check).stdout.strip()


def assert_native(service):
    package_files_present()
    assert not LOCAL_UNIT.exists() and not Path("/usr/local/lib/easytierpp").exists()
    assert not (MAINTENANCE / "lifecycle.json").exists()
    assert json.loads((MAINTENANCE / "packaged-runtime.json").read_text()) == "Ready"
    assert systemctl("show", "--value", "-p", "FragmentPath") == str(UNIT)
    assert systemctl("show", "--value", "-p", "KillMode") == "control-group"
    assert systemctl("is-enabled") == "enabled"
    assert command("getent", "group", PACKAGE).stdout.split(":")[2] == (MAINTENANCE / "package-gid").read_text().strip()
    pid = systemctl("show", "--value", "-p", "MainPID")
    proc = Path("/proc") / pid
    assert (proc / "exe").readlink() == service.host
    assert (proc / "cmdline").read_bytes().split(b"\0") == [
        bytes(service.host), b"run", b"--mode", b"service", b""]
    hosts = [path.parent.name for path in Path("/proc").glob("[0-9]*/exe")
             if path.exists() and path.resolve().name == "edpp-host"]
    assert hosts == [pid], hosts
    build = serving(service)["host"]["build"]
    assert service.call(service.host, "--version").strip() == f"edpp-host {build}"
    print(f"one systemd service, PID {pid}, build {build}, packaged image verified", flush=True)


def package_service():
    os.environ["ETD_G2_PACKAGE_BIN"] = str(Path(os.environ["ETD_DEB_A"]).parent / "payload")
    return Service(package_payload=PAYLOAD)


def installed(result):
    assert result.returncode == 0, result.returncode


def replacement(service, install):
    cli = Service()
    command(cli.installer, "install", timeout=300)
    serving(cli)
    old = digest(cli.state / "repair-index.json")
    installed(install())
    assert_native(service)
    assert digest(service.state / "repair-index.json") != old
    assert not serving(service)["instances"]


def upgrade(service, install):
    key = digest(service.state / "repair-index.json")
    kept = settings(service)
    old = digest(service.host)
    installed(install())
    assert_native(service)
    assert digest(service.host) != old
    assert digest(service.state / "repair-index.json") == key and settings(service) == kept


def policy_upgrade(install, policy):
    systemctl("disable", "--now")
    if policy == "masked":
        systemctl("mask")
    installed(install())
    assert systemctl("is-enabled", check=False) == policy
    assert systemctl("is-active", check=False) == "inactive"
    if policy == "masked":
        systemctl("unmask")
    systemctl("enable", "--now")


def cleanup_retry(service, remove):
    service.stop()
    index = service.state / "repair-index.json"
    ledger = service.state / "ledger.sqlite3"
    saved = index.with_suffix(".saved")
    before = digest(ledger)
    index.rename(saved)
    try:
        assert remove().returncode != 0, "package manager ignored failed cleanup"
        assert digest(ledger) == before and not index.exists()
        package_files_present()
    finally:
        saved.rename(index)


@contextmanager
def override(text):
    directory = Path("/run/systemd/system/edpp-host.service.d")
    directory.mkdir()
    dropin = directory / "test.conf"
    dropin.write_text(text)
    command("systemctl", "daemon-reload")
    try:
        yield
    finally:
        dropin.unlink()
        directory.rmdir()
        command("systemctl", "daemon-reload")


def deb_lifecycle():
    service = package_service()
    a, b, c = (Path(os.environ["ETD_DEB_" + name]) for name in "ABC")
    installed(run("dpkg", "--unpack", a, name="unpack"))
    assert status() == "iU"
    with override("[Service]\nExecStart=\nExecStart=/bin/false\n"):
        assert run("dpkg", "--configure", PACKAGE, name="wrong-exec").returncode != 0
        assert status() == "iF" and not service.state.exists()
    installed(run("dpkg", "--configure", PACKAGE, name="retry"))
    assert_native(service)
    installed(run("dpkg", "--remove", PACKAGE, name="remove"))
    package_files_absent()
    installed(run("dpkg", "--purge", PACKAGE, name="purge"))

    def purge():
        return run("apt-get", "purge", "-y", PACKAGE, name="purge")

    with service.installed(install=lambda: replacement(service, lambda: apt_install(a, "replace")), uninstall=purge):
        run_installed_network(service)
        before = systemctl("show", "--value", "-p", "MainPID")
        with override("[Unit]\nRefuseManualStop=yes\n"):
            assert run("dpkg", "--unpack", b, name="stop-refused").returncode != 0
            assert systemctl("show", "--value", "-p", "MainPID") == before
        upgrade(service, lambda: apt_install(b, "upgrade"))
        assert run("dpkg", "--unpack", a, name="downgrade").returncode != 0
        assert_native(service)
        policy_upgrade(lambda: apt_install(c, "masked-upgrade"), "masked")
        serving(service)
        cleanup_retry(service, lambda: run("dpkg", "--remove", PACKAGE, name="missing-index"))
    assert not_installed()
    package_files_absent()


if __name__ == "__main__":
    require_runner()
    assert sys.platform == "linux" and sys.argv[1] == "deb_lifecycle"
    deb_lifecycle()
