"""Native MSI lifecycle on a disposable runner, including legacy service replacement."""

import ctypes
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import winreg
from contextlib import contextmanager
from pathlib import Path

from service import (
    Service,
    command,
    digest,
    eventually,
    packaged_core_dir,
    require_runner,
)

PAYLOAD = Path(os.environ["ProgramFiles"]) / "Easytier++"
MENU = Path(os.environ["ProgramData"]) / r"Microsoft\Windows\Start Menu\Programs\Easytier++"
MAINTENANCE = Path(os.environ["ProgramData"]) / "EasytierPP.maintenance"
APP_PATHS = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\edpp-ctl.exe"
MACHINE_ENV = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
URL_SCHEME = r"SOFTWARE\Classes\easytierpp"
UNINSTALL = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"
SERVICE = "edpp-host"
OLD_ROOT = PAYLOAD.with_name("EasytierPP")
POWERSHELL = Path(os.environ["SystemRoot"]) / r"System32\WindowsPowerShell\v1.0\powershell.exe"
# A well-formed SID enrolled through ETD_ALLOW_USER; no account needs it.
ALLOWED = "S-1-5-21-1111111111-2222222222-3333333333-4242"
LOGS = Path(os.environ.get("RUNNER_TEMP", ".")) / "msi-logs"


def products():
    """(product code, version) of every installed Easytier++."""
    found = []
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, UNINSTALL, 0,
                        winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as root:
        for index in range(winreg.QueryInfoKey(root)[0]):
            code = winreg.EnumKey(root, index)
            with winreg.OpenKey(root, code) as key:
                try:
                    name = winreg.QueryValueEx(key, "DisplayName")[0]
                except FileNotFoundError:
                    continue
                if name == "Easytier++":
                    found.append((code, winreg.QueryValueEx(key, "DisplayVersion")[0]))
    return sorted(found)


def product_icon(code):
    """The icon Windows Installer published for the product (ARPPRODUCTICON):
    MsiGetProductInfoW's ProductIcon, the cached icon file."""
    import ctypes
    from ctypes import wintypes
    info = ctypes.WinDLL("msi").MsiGetProductInfoW
    info.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.LPWSTR,
                     ctypes.POINTER(wintypes.DWORD)]
    info.restype = wintypes.UINT
    size = wintypes.DWORD(1024)
    buffer = ctypes.create_unicode_buffer(size.value)
    code_ = info(code, "ProductIcon", buffer, ctypes.byref(size))
    assert code_ == 0, f"MsiGetProductInfoW(ProductIcon) failed: {code_}"
    return buffer.value


def app_path():
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, APP_PATHS, 0,
                            winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
            return winreg.QueryValueEx(key, "")[0], winreg.QueryValueEx(key, "Path")[0]
    except FileNotFoundError:
        return None


def machine_path_has_payload(folder=PAYLOAD):
    """Whether HKLM machine PATH contains the Easytier++ install folder."""
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, MACHINE_ENV, 0,
                        winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        raw = winreg.QueryValueEx(key, "Path")[0]
    wanted = os.path.normcase(str(folder)).rstrip("\\")
    return any(
        os.path.normcase(part.strip()).rstrip("\\") == wanted
        for part in raw.split(";")
        if part.strip()
    )


def url_handler():
    """The easytierpp:// command, if the scheme is registered as a URL protocol."""
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, URL_SCHEME, 0,
                            winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
            assert winreg.QueryValueEx(key, "URL Protocol")[0] == "", "no URL Protocol value"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, URL_SCHEME + r"\shell\open\command", 0,
                            winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
            return winreg.QueryValueEx(key, "")[0]
    except FileNotFoundError:
        return None


def startup_diagnostics():
    """Report startup milestones and SCM errors after Windows Installer rolls back."""
    state = MAINTENANCE.with_name("EasytierPP")
    for path in (MAINTENANCE / "packaged-runtime.json", MAINTENANCE / "lifecycle.json",
                 state / "repair-index.json", state / "ledger.sqlite3"):
        print(f"  {path.name} present: {path.is_file()}", flush=True)
    events = command(POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", r"""
        $filter = @{LogName='System'; ProviderName='Service Control Manager'
                    StartTime=(Get-Date).AddMinutes(-15); Level=2}
        Get-WinEvent -FilterHashtable $filter -ErrorAction SilentlyContinue |
            Where-Object { $_.Properties[0].Value -in 'edpp-host','Easytier++' } |
            Select-Object -First 5 | ForEach-Object {
                "SCM $($_.Id): " + ($_.Message -replace '[\r\n]+',' ')
            }
    """, check=False)
    print(events.stdout, flush=True)


def stage(name):
    LOGS.mkdir(parents=True, exist_ok=True)
    line = f"{time.strftime('%H:%M:%S')} MSI: {name}"
    print(line, flush=True)
    with (LOGS / "stages.txt").open("a", encoding="utf-8") as output:
        print(line, file=output)


def run_stage(name, args, *, timeout, cwd=None):
    stage(name)
    # A descendant can keep a captured pipe open after its parent exits.
    # Wait on the process alone and leave partial output for artifact upload.
    with (LOGS / f"{name}.txt").open("wb") as output:
        child = subprocess.Popen(args, cwd=cwd, stdin=subprocess.DEVNULL, stdout=output,
                                 stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            return subprocess.CompletedProcess(args, child.wait(timeout=timeout))
        except subprocess.TimeoutExpired:
            stage(f"{name} timed out after {timeout}s, stopping tree {child.pid}")
            if child.poll() is None:
                try:
                    subprocess.run(["taskkill.exe", "/PID", str(child.pid), "/T", "/F"],
                                   stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
                                   creationflags=subprocess.CREATE_NO_WINDOW, timeout=5, check=True)
                except (OSError, subprocess.SubprocessError) as error:
                    stage(f"taskkill failed: {error}")
                    if child.poll() is None:
                        child.kill()
            raise


def msiexec(action, target, name, *properties):
    log = LOGS / f"{name}.log"
    started = time.monotonic()
    # msiexec expects PROPERTY="a path", while Popen's argv conversion
    # quotes the entire "PROPERTY=a path" token before MSI logging starts.
    line = subprocess.list2cmdline(["msiexec.exe", action, target, "/qn", "/norestart", "/l*v!", log])
    for prop in properties:
        key, value = prop.split("=", 1)
        value = value.replace('"', '""')
        line += f' {key}="{value}"'
    result = run_stage(name, line, timeout=180)
    print(f"msiexec {action} {Path(target).name} ({name}): exit {result.returncode} "
          f"after {time.monotonic() - started:.1f}s", flush=True)
    # Keep encoded custom action bodies out of the diagnostic summary.
    raw = log.read_bytes() if log.exists() else b""
    text = raw.decode("utf-16" if raw.startswith(b"\xff\xfe") else "mbcs", errors="replace")
    for line in text.splitlines():
        if "-EncodedCommand" in line:
            continue
        if "WixQuietExec" in line or "Return value 3" in line or "Product: Easytier++" in line:
            print(f"  {line.strip()[:400]}", flush=True)
    if result.returncode and "Error 1920" in text:
        startup_diagnostics()
    return result


def failed_action(name, action, reason=None):
    raw = (LOGS / f"{name}.log").read_bytes()
    text = raw.decode("utf-16" if raw.startswith(b"\xff\xfe") else "mbcs", errors="replace")
    assert any(f"CustomAction {action} returned actual error code" in line or
               f"{action}. Return value 3" in line for line in text.splitlines()), action
    if reason:
        assert any(f"{action} failed at line " in line and reason in line
                   for line in text.splitlines()), reason


def service_registered():
    return command("sc.exe", "query", SERVICE, check=False).returncode != 1060


def package_service(*, release=False):
    service = Service(package_payload=PAYLOAD if release else None)
    service.host = PAYLOAD / "edpp-host.exe"
    service.client = PAYLOAD / "edpp-ctl.exe"
    service.cores = PAYLOAD / "cores"
    service.core = service.cores / os.environ["ETD_G2_SHA"] / "easytier-core.exe"
    return service


def assert_native_service(service):
    """Check the SCM record and the actual live process independently of the client."""
    result = command(POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", """
        $ErrorActionPreference = 'Stop'
        $services = @(Get-CimInstance Win32_Service -Filter "Name='edpp-host' OR Name='easytier-desk-host'")
        if ($services.Count -ne 1) { throw 'expected exactly one registration' }
        $s = $services[0]
        $image = (Get-Process -Id $s.ProcessId).MainModule.FileName
        @($s.Name,$s.StartName,$s.State,$s.PathName,$image) | ConvertTo-Json -Compress
    """)
    assert json.loads(result.stdout) == [
        SERVICE, "LocalSystem", "Running", f'"{service.host}" run --mode service', str(service.host)
    ], result.stdout
    assert not OLD_ROOT.exists(), "a second service image remains"
    assert (service.host.parent / "package-managed-service").read_bytes() == b""
    assert not (MAINTENANCE / "lifecycle.json").exists()
    assert json.loads((MAINTENANCE / "packaged-runtime.json").read_text()) == "Ready"
    assert machine_path_has_payload(service.host.parent)


def settings(service):
    """The ledger's settings row (allow list included), as stored."""
    db = sqlite3.connect((service.state / "ledger.sqlite3").as_uri() + "?mode=ro", uri=True)
    try:
        payload = db.execute("SELECT payload FROM settings WHERE singleton = 1").fetchone()[0]
    finally:
        db.close()
    return payload.encode() if isinstance(payload, str) else bytes(payload)


def serving(service, what):
    stage(what)
    status = eventually(what, lambda: service.ctl("status"),
                        lambda body: body["host"]["phase"] == "serving")
    assert status["host"]["mode"] == "service", status
    assert status["default_core_version"] == "2.7.1", status
    assert_native_service(service)
    assert status["host"]["build"] == service.call(service.host, "--version").strip().split()[1]
    return status


def payload_image(msi):
    return Path(msi).parent / "payload" / "edpp-host.exe"


def no_backups(service):
    for leftover in (service.host.with_suffix(".prev"), service.host.with_suffix(".new")):
        assert not leftover.exists(), f"upgrade left {leftover}"


def probe_driver_references(service, msi):
    """Repair leaves unrelated registered or open driver files alone."""
    root = PAYLOAD / "driver-probe"
    # Use the verified upstream fixture beside the test binary. The MSI
    # deliberately leaves the driver out of the installed kernel store.
    source = service.installer.parent / "cores" / "2.7.1"
    directory = root / "cores" / os.environ["ETD_G2_SHA"]
    directory.mkdir(parents=True)
    driver = directory / "WinDivert64.sys"
    shutil.copy2(source / "WinDivert64.sys", driver)
    name = "etd-driver-probe"
    command("sc.exe", "create", name, "type=", "kernel", "start=", "demand", "binPath=", driver)
    try:
        with driver.open("rb"):
            assert msiexec("/fa", msi, "registered-driver").returncode == 0
        serving(service, "repair with foreign driver")
        assert digest(driver) == digest(source / driver.name)
        assert service.host.is_file() and service_registered()
    finally:
        command("sc.exe", "delete", name, check=False)
        eventually("probe driver service removed", lambda: command("sc.exe", "query", name, check=False).returncode,
                   lambda code: code == 1060, timeout=30)
        shutil.rmtree(root)


def failed_first_install(service, msi):
    """An unverified legacy directory must never be adopted or removed."""
    foreign = OLD_ROOT
    assert not foreign.exists() and not products()
    foreign.mkdir()
    marker = foreign / "foreign.txt"
    marker.write_text("not ours", encoding="utf-8")
    try:
        result = msiexec("/i", msi, "install-refused")
        assert result.returncode == 1603, f"msiexec exited {result.returncode}"
        failed_action("install-refused", "PrepareService")
        assert marker.read_text(encoding="utf-8") == "not ours"
        assert sorted(p.name for p in foreign.iterdir()) == ["foreign.txt"], list(foreign.iterdir())
        assert not products(), products()
        assert not PAYLOAD.exists(), f"rollback left {PAYLOAD}"
        assert not MENU.exists() and app_path() is None and not machine_path_has_payload()
        assert not service_registered(), "a refused install registered the service"
        assert not service.state.exists(), f"a refused install created {service.state}"
    finally:
        shutil.rmtree(foreign)
    print("refused first install: msiexec 1603, no payload, product, service or state; "
          "the foreign directory untouched", flush=True)


def refuse_redirected_state(msi):
    """A reparse point under ProgramData must fail before opening its children."""
    link = MAINTENANCE.with_name("EasyTierDesk.maintenance")
    assert not os.path.lexists(link)
    link.symlink_to(LOGS, target_is_directory=True)
    try:
        assert msiexec("/i", msi, "redirected-state").returncode == 1603
        failed_action("redirected-state", "PrepareService")
        assert not products() and not service_registered()
    finally:
        link.unlink()


def replace_previous(service, older, current, beta):
    """Replacing a CLI or beta service starts with fresh credentials and grants."""
    rc = Path(os.environ["ETD_MSI_RC"])
    for kind in ("cli", "beta2"):
        if kind == "cli":
            run_stage("install-cli", [service.installer, "install", "--allow-user", ALLOWED],
                      timeout=180).check_returncode()
        else:
            assert msiexec("/i", beta, "install-beta2", f"ETD_ALLOW_USER={ALLOWED}").returncode == 0
        previous = Service()
        if kind == "beta2":
            previous.client = PAYLOAD / "edpp-ctl.exe"
        status = eventually("previous service", lambda previous=previous: previous.ctl("status"),
                            lambda body: body["host"]["phase"] == "serving")
        assert status["host"]["build"] == ("0.2.0" if kind == "cli" else "0.2.0-beta.2")
        index = service.state / "repair-index.json"
        before = digest(index)
        assert ALLOWED.encode() in settings(service)
        if kind == "cli":
            previous.stop()
        target = older if kind == "cli" else rc
        assert msiexec("/i", target, f"replace-{kind}").returncode == 0
        status = serving(service, f"replaced {kind}")
        assert not status["instances"]
        assert digest(index) != before and ALLOWED.encode() not in settings(service)
        if kind == "beta2":
            # All three releases have the same first three MSI fields.
            assert msiexec("/i", current, "rc-to-stable").returncode == 0
            assert msiexec("/i", rc, "stable-to-rc").returncode == 0
            serving(service, "RC after stable")
            assert digest(service.host) == digest(payload_image(rc))
        [(code, _)] = products()
        assert msiexec("/x", code, f"remove-after-{kind}").returncode == 0
        nothing_left(service, kind)


def delete_service(hold=False):
    """Stop and delete the service with sc.exe, as a user might. With
    `hold`, a handle opened first keeps the registration, marked for
    deletion, until close_service_handle."""
    advapi = ctypes.WinDLL("advapi32", use_last_error=True)
    advapi.OpenSCManagerW.restype = ctypes.c_void_p
    advapi.OpenServiceW.restype = ctypes.c_void_p
    advapi.OpenServiceW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_uint]
    advapi.CloseServiceHandle.argtypes = [ctypes.c_void_p]
    held = None
    if hold:
        manager = advapi.OpenSCManagerW(None, None, 0x0001)  # CONNECT
        assert manager, f"OpenSCManager: {ctypes.get_last_error()}"
        held = advapi.OpenServiceW(manager, SERVICE, 0x0004)  # QUERY_STATUS
        advapi.CloseServiceHandle(manager)
        assert held, f"OpenService: {ctypes.get_last_error()}"
    command("sc.exe", "stop", SERVICE, check=False)
    eventually("service stopped", lambda: command("sc.exe", "query", SERVICE, check=False).stdout,
               lambda out: "STOPPED" in out, timeout=60)
    assert command("sc.exe", "delete", SERVICE, check=False).returncode == 0
    if hold:
        assert service_registered(), "the held service disappeared"
        return lambda: advapi.CloseServiceHandle(held)
    eventually("service deleted", service_registered, lambda present: not present, timeout=30)
    return None


def nothing_left(service, what):
    assert not products(), f"{what}: {products()}"
    assert not service_registered(), f"{what}: the service is registered"
    for path in (PAYLOAD, MENU, OLD_ROOT, service.state, MAINTENANCE / "lifecycle.json",
                 MAINTENANCE / "packaged-runtime.json"):
        assert not path.exists(), f"{what}: {path} left"


def retry_cleanup(service, msi):
    """Missing credentials cannot strand an installed MSI, even without rollback."""
    assert msiexec("/i", msi, "retry-install").returncode == 0
    serving(service, "before cleanup fault")
    [(code, _)] = products()
    service.stop()
    index = service.state / "repair-index.json"
    backup = index.with_suffix(".saved")
    index.rename(backup)
    try:
        assert msiexec("/x", code, "cleanup-incomplete", "DISABLEROLLBACK=1").returncode == 0
        assert not service_registered() and not service.host.exists() and not products()
        assert (service.state / "ledger.sqlite3").exists()
    finally:
        backup.rename(index)
    assert msiexec("/i", msi, "reinstall-after-cleanup").returncode == 0
    assert msiexec("/x", code, "retry-cleanup").returncode == 0
    nothing_left(service, "cleanup retry")


def serviceless_product(service, a, b):
    assert msiexec("/i", a, "serviceless-install").returncode == 0
    serving(service, "service before deleting it")
    kept = settings(service)
    release = delete_service(hold=True)
    try:
        started = time.monotonic()
        assert msiexec("/i", b, "deletion-pending").returncode == 1603
        assert 60 <= time.monotonic() - started < 180
    finally:
        release()
    eventually("pending deletion completed", service_registered, lambda present: not present)
    assert msiexec("/i", b, "upgrade-over-deleted-service").returncode == 0
    serving(service, "service repaired by the upgrade")
    assert settings(service) == kept
    [(code, _)] = products()
    delete_service()
    assert msiexec("/x", code, "uninstall-deleted-service").returncode == 0
    nothing_left(service, "uninstall with the service deleted")


def preserve_disabled(service, a, b):
    assert msiexec("/i", a, "policy-install").returncode == 0
    serving(service, "before disabling the service")
    service.stop()
    command("sc.exe", "config", SERVICE, "start=", "disabled")
    for action, package in (("/fa", a), ("/i", b)):
        assert msiexec(action, package, f"policy-{action[1:]}").returncode == 0
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, rf"SYSTEM\CurrentControlSet\Services\{SERVICE}") as key:
            assert winreg.QueryValueEx(key, "Start")[0] == 4
        assert "STOPPED" in command("sc.exe", "query", SERVICE).stdout
    [(code, _)] = products()
    assert msiexec("/x", code, "policy-uninstall").returncode == 0
    nothing_left(service, "disabled service uninstall")


def probe_shortcut():
    # Run once in a disposable process. Shell calls can block in COM even
    # when the parent has a deadline for AppsFolder publication.
    ole = ctypes.WinDLL("ole32")
    ole.CoTaskMemFree.argtypes = [ctypes.c_void_p]
    ole.CoTaskMemFree.restype = ole.CoUninitialize.restype = None
    shell = ctypes.WinDLL("shell32")
    parse = shell.SHParseDisplayName
    parse.argtypes = [ctypes.c_wchar_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p),
                      ctypes.c_ulong, ctypes.c_void_p]

    initialized = ole.CoInitializeEx(None, 0)  # COINIT_MULTITHREADED
    assert initialized >= 0, f"CoInitializeEx failed: 0x{initialized & 0xffffffff:08x}"
    try:
        item = ctypes.c_void_p()
        hr = parse(r"shell:AppsFolder\EasytierPP.App", None, ctypes.byref(item), 0, None)
        if item.value:
            ole.CoTaskMemFree(item)
        print(hr)
    finally:
        ole.CoUninitialize()


def wait_for_shortcut():
    def resolve():
        result = run_stage("probe-shortcut", [sys.executable, "-B", __file__, "probe_shortcut"],
                           timeout=10)
        result.check_returncode()
        return int((LOGS / "probe-shortcut.txt").read_bytes())

    print("Waiting for EasytierPP.App in AppsFolder", flush=True)
    eventually("EasytierPP.App in AppsFolder", resolve, lambda hr: hr == 0, timeout=60)
    print("AppsFolder entry ready, testing the installed toast", flush=True)


@contextmanager
def installed_msi(service, msi, uninstall_version):
    # Keep separate transaction logs for each independently installed test.
    case = sys.argv[1]

    def install():
        result = msiexec("/i", msi, f"{case}-install", f"ETD_ALLOW_USER={ALLOWED}")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"

    def uninstall():
        # A timed-out installer may still own the Windows Installer lock.
        # Do not start a second transaction while unwinding on this disposable runner.
        if isinstance(sys.exc_info()[1], subprocess.TimeoutExpired):
            raise
        stage("enumerate products for uninstall")
        # Whatever is installed, even after an earlier failure; the version
        # is checked once the uninstall has run.
        result = None
        for code, version in products():
            removed.append(version)
            result = msiexec("/x", code, f"{case}-uninstall-{version}")
        assert result is not None, "no Easytier++ product to uninstall"
        return result

    removed = []

    with service.installed(install=install, uninstall=uninstall):
        [(code, version)] = products()
        assert version == "0.1.0", version
        assert ALLOWED.encode() in settings(service), "ETD_ALLOW_USER did not reach the allow list"
        yield code

    stage("verify uninstall")
    assert removed == [uninstall_version], f"uninstalled {removed}"
    assert not PAYLOAD.exists(), f"uninstall left {PAYLOAD}"
    assert not MENU.exists(), f"uninstall left {MENU}"
    assert app_path() is None, "uninstall left the App Paths entry"
    assert not machine_path_has_payload(), "uninstall left Easytier++ on machine PATH"
    assert url_handler() is None, "uninstall left the easytierpp:// URL scheme"
    assert not products(), products()
    assert not service_registered()
    print("uninstalled: no payload, shortcut, App Paths entry, URL scheme, product or service",
          flush=True)


def msi_install_and_toast():
    service = package_service()
    a = Path(os.environ["ETD_MSI_A"])
    stage("failed first install")
    failed_first_install(service, a)
    stage("redirected state")
    refuse_redirected_state(a)
    stage("replace previous installations")
    replace_previous(service, a, Path(os.environ["ETD_MSI_D"]), Path(os.environ["ETD_MSI_BETA2"]))

    with installed_msi(service, a, "0.1.0") as code_a:
        stage("verify first install")
        for name in (
            "edpp-ui.exe",
            "edpp-host.exe",
            "edpp-ctl.exe",
            r"skills\edpp-ctl\SKILL.md",
            r"skills\edpp-ctl\references\apply-file.md",
        ):
            assert (PAYLOAD / name).is_file(), f"payload misses {name}"
        assert (packaged_core_dir(PAYLOAD) / "easytier-core.exe").is_file()
        assert machine_path_has_payload(), "install did not add Easytier++ to machine PATH"
        assert (MENU / "Easytier++.lnk").is_file(), "no Start menu shortcut"
        stage("wait for shortcut")
        wait_for_shortcut()
        run_stage(
            "installed-shortcut-toast",
            ["cargo", "nextest", "run", "--locked", "--profile", "privileged",
             "--run-ignored", "only", "-p", "etd-sysfx-os", "--lib", "-E",
             "test(=windows::desktop::tests::installed_shortcut_toast)"],
            cwd=os.environ["GITHUB_WORKSPACE"], timeout=120,
        ).check_returncode()
        stage("check installed metadata and service")
        assert app_path() == (str(PAYLOAD / "edpp-ctl.exe"), str(PAYLOAD) + "\\"), app_path()
        assert url_handler() == f'"{PAYLOAD / "edpp-ui.exe"}" "%1"', url_handler()
        icon = Path(product_icon(code_a))
        assert icon.is_file() and icon.read_bytes()[:4] == b"\0\0\1\0", f"product icon {icon}"
        print(f"product icon: {icon}", flush=True)
        assert digest(service.host) == digest(payload_image(a)), "the service image is not the payload's"
        assert_native_service(service)
        assert (PAYLOAD / "allow-user").read_text() == ALLOWED


def msi_repair_and_upgrade():
    service = package_service()
    a, a2, b, c = (Path(os.environ[name])
                   for name in ("ETD_MSI_A", "ETD_MSI_A2", "ETD_MSI_B", "ETD_MSI_C"))
    stage("verify payloads")
    images = {msi: digest(payload_image(msi)) for msi in (a, a2, b, c)}
    assert len(set(images.values())) == 4, "the packages must carry distinct images"
    with installed_msi(service, a, "0.1.1") as code_a:
        kept = settings(service)
        key = digest(service.state / "repair-index.json")
        service.client.unlink()
        assert msiexec("/fa", a, "repair").returncode == 0
        serving(service, "repair restored the CLI")
        assert digest(service.state / "repair-index.json") == key and settings(service) == kept

        # A rebuild of the same version upgrades in place.
        result = msiexec("/i", a2, "same-version")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"
        [(code_a2, version)] = products()
        assert version == "0.1.0" and code_a2 != code_a, products()
        serving(service, "service after the same-version rebuild")
        assert digest(service.host) == digest(PAYLOAD / "edpp-host.exe") == images[a2]
        assert digest(service.state / "repair-index.json") == key
        assert settings(service) == kept
        no_backups(service)

        # Major upgrade.
        result = msiexec("/i", b, "upgrade")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"
        [(code_b, version)] = products()
        assert version == "0.1.1" and code_b != code_a, products()
        serving(service, "upgraded service self-check")
        assert digest(service.host) == digest(PAYLOAD / "edpp-host.exe") == images[b]
        assert digest(service.state / "repair-index.json") == key
        assert settings(service) == kept
        no_backups(service)

        assert msiexec("/i", a, "downgrade").returncode == 0
        assert products() == [(code_a, "0.1.0")]
        serving(service, "downgraded service")
        assert digest(service.host) == images[a] and settings(service) == kept
        assert msiexec("/i", b, "upgrade-again").returncode == 0

        # References and open handles to driver files inside the package.
        stage("probe driver references")
        probe_driver_references(service, b)


def msi_cleanup():
    service = package_service()
    a, b, c = (Path(os.environ[name]) for name in ("ETD_MSI_A", "ETD_MSI_B", "ETD_MSI_C"))
    stage("service deletion")
    serviceless_product(service, a, b)
    stage("retry cleanup")
    retry_cleanup(service, c)
    stage("preserve disabled service")
    preserve_disabled(service, a, b)


if __name__ == "__main__":
    require_runner()
    assert sys.platform == "win32", "the MSI case runs on Windows"
    {
        "msi_install_and_toast": msi_install_and_toast,
        "msi_repair_and_upgrade": msi_repair_and_upgrade,
        "msi_cleanup": msi_cleanup,
        "probe_shortcut": probe_shortcut,
    }[sys.argv[1]]()
