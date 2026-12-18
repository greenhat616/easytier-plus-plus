"""Native MSI lifecycle on a disposable runner, including legacy service replacement."""

import ctypes
import json
import os
import shutil
import sqlite3
import sys
import tempfile
import time
import winreg
from pathlib import Path

import psutil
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


def machine_path_has_payload():
    """Whether HKLM machine PATH contains the Easytier++ install folder."""
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, MACHINE_ENV, 0,
                        winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        raw = winreg.QueryValueEx(key, "Path")[0]
    wanted = os.path.normcase(str(PAYLOAD)).rstrip("\\")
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


def msiexec(action, target, name, *properties):
    LOGS.mkdir(parents=True, exist_ok=True)
    log = LOGS / f"{name}.log"
    started = time.monotonic()
    result = command("msiexec.exe", action, target, "/qn", "/norestart", "/l*v", log, *properties,
                     check=False, timeout=900)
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
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\EasytierPP.MsiPreflight") as key:
            winreg.QueryValueEx(key, "Evidence")
    except FileNotFoundError:
        pass
    else:
        raise AssertionError(f"{name} left service evidence behind")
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
    assert not (PAYLOAD / "edpp-msi-check.exe").exists()
    assert not OLD_ROOT.exists(), "a second service image remains"
    assert (PAYLOAD / "package-managed-service").read_bytes() == b""
    assert not (MAINTENANCE / "lifecycle.json").exists()
    assert json.loads((MAINTENANCE / "packaged-runtime.json").read_text()) == "Ready"
    assert machine_path_has_payload()


def settings(service):
    """The ledger's settings row (allow list included), as stored."""
    db = sqlite3.connect((service.state / "ledger.sqlite3").as_uri() + "?mode=ro", uri=True)
    try:
        payload = db.execute("SELECT payload FROM settings WHERE singleton = 1").fetchone()[0]
    finally:
        db.close()
    return payload.encode() if isinstance(payload, str) else bytes(payload)


def serving(service, what):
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


def module_path(raw):
    path = raw.removeprefix("\\??\\")
    if path.lower().startswith("\\systemroot\\"):
        return Path(os.environ["SystemRoot"]) / path[len("\\systemroot\\"):]
    return Path(path)


def probe_loaded_driver_paths(service, msi):
    """A WinDivert driver loaded from a path as long as the protected store's
    is reported completely to a process without SeDebugPrivilege."""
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
        # Stopped registration, then a loaded image whose SCM entry has
        # moved outside the package. Both must block repair before file I/O.
        assert msiexec("/fa", msi, "registered-driver").returncode == 1603
        failed_action("registered-driver", "CheckDrivers")
        command("sc.exe", "start", name)
        command("sc.exe", "config", name, "binPath=", source / driver.name)
        assert msiexec("/fa", msi, "loaded-driver").returncode == 1603
        failed_action("loaded-driver", "CheckDrivers")
        assert service.host.is_file() and service_registered()
        result = command(sys.executable, "-B", "-I", Path(__file__).with_name("driver_probe.py"))
        report = json.loads(result.stdout)
        found = [raw for raw in report["modules"]
                 if raw.lower().endswith("\\windivert64.sys") and module_path(raw).exists()
                 and module_path(raw).samefile(driver)]
        print(f"driver probe on Windows {report['display_version']} build {report['build']}: "
              f"SeDebugPrivilege removed={report['debug_privilege_removed']}, "
              f"enable refused={report['debug_privilege_enable_refused']}; "
              f"EnumDeviceDrivers {report['enum_count']} entries, {report['enum_null_bases']} with hidden bases; "
              f"SystemModuleInformation {report['module_count']} entries, path forms {report['shapes']}, problems={report['problems']}; "
              f"WinDivert: {found}", flush=True)
        assert report["debug_privilege_removed"] and report["debug_privilege_enable_refused"], report
        assert not report["problems"], report["problems"]
        assert report["module_count"] == report["enum_count"] == len(report["modules"]), report
        assert found, f"no complete path for {driver} in {report['modules']}"
    finally:
        command("sc.exe", "stop", name, check=False)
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
        failed_action("redirected-state", "CheckRoots")
        assert not products() and not service_registered()
    finally:
        link.unlink()


def service_process():
    pid = psutil.win_service_get(SERVICE).pid()
    assert pid
    return pid, psutil.Process(pid).create_time()


def refuse_restarted_service(msi):
    with tempfile.TemporaryDirectory() as temp:
        transform = Path(temp) / "restart.mst"
        command(POWERSHELL, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                "-File", Path(__file__).with_name("msi_transform.ps1"),
                "-Msi", msi, "-Restart", "-Out", transform)
        original = service_process()
        assert msiexec("/i", msi, "restart-after-check", f"TRANSFORMS={transform}").returncode == 1603
    failed_action("restart-after-check", "PrepareService", "Service changed after version verification")
    assert service_process() != original and not products()


def replace_previous(service, older, current, beta):
    """An older MSI cannot stop a newer CLI service. Same-version replacement
    and a real beta.2 upgrade both start with fresh credentials and grants."""
    rc = Path(os.environ["ETD_MSI_RC"])
    for kind in ("cli", "beta2"):
        if kind == "cli":
            command(service.installer, "install", "--allow-user", ALLOWED, timeout=300)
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
            assert msiexec("/i", older, "refuse-cli-downgrade").returncode == 1603
            failed_action("refuse-cli-downgrade", "CheckVersions")
            assert not products() and digest(index) == before
            assert previous.ctl("status")["host"]["phase"] == "serving"
            previous.stop()
            assert msiexec("/i", older, "refuse-offline-downgrade").returncode == 1603
            failed_action("refuse-offline-downgrade", "PrepareService", "Unknown or newer service version")
            assert digest(index) == before
            previous.start()
            eventually("CLI service restarted", lambda previous=previous: previous.ctl("status"),
                       lambda body: body["host"]["phase"] == "serving")
            refuse_restarted_service(current)
            assert digest(index) == before
            eventually("replacement refused after restart", lambda previous=previous: previous.ctl("status"),
                       lambda body: body["host"]["phase"] == "serving")
        target = current if kind == "cli" else rc
        assert msiexec("/i", target, f"replace-{kind}").returncode == 0
        status = serving(service, f"replaced {kind}")
        assert not status["instances"]
        assert digest(index) != before and ALLOWED.encode() not in settings(service)
        if kind == "beta2":
            # All three releases have the same first three MSI fields.
            assert msiexec("/i", current, "rc-to-stable").returncode == 0
            assert msiexec("/i", rc, "refuse-stable-to-rc").returncode == 1603
            serving(service, "stable after refused RC downgrade")
            assert digest(service.host) == digest(payload_image(current))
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
    """Failed reclamation must leave both service registration and repair tools."""
    assert msiexec("/i", msi, "retry-install").returncode == 0
    serving(service, "before cleanup fault")
    [(code, _)] = products()
    original = service_process()
    assert msiexec("/x", code, "rollback-disabled", "DISABLEROLLBACK=1").returncode == 1603
    assert service_process() == original and products()
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, rf"SYSTEM\CurrentControlSet\Services\{SERVICE}") as key:
        assert winreg.QueryValueEx(key, "Start")[0] == 2
    serving(service, "rollback disabled removal refused")
    service.stop()
    index = service.state / "repair-index.json"
    backup = index.with_suffix(".saved")
    index.rename(backup)
    try:
        assert msiexec("/x", code, "cleanup-blocked").returncode == 1603
        failed_action("cleanup-blocked", "CleanupRuntime")
        assert service_registered() and service.host.is_file() and products()
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, rf"SYSTEM\CurrentControlSet\Services\{SERVICE}") as key:
            assert winreg.QueryValueEx(key, "Start")[0] == 2, "rollback left the service disabled"
        assert (service.state / "ledger.sqlite3").exists()
    finally:
        backup.rename(index)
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


def msi_lifecycle():
    service = package_service()
    a, a2, b, c = (Path(os.environ[name])
                   for name in ("ETD_MSI_A", "ETD_MSI_A2", "ETD_MSI_B", "ETD_MSI_C"))
    images = {msi: digest(payload_image(msi)) for msi in (a, a2, b, c)}
    assert len(set(images.values())) == 4, "the packages must carry distinct images"
    failed_first_install(service, a)
    refuse_redirected_state(a)
    replace_previous(service, a, Path(os.environ["ETD_MSI_D"]), Path(os.environ["ETD_MSI_BETA2"]))

    def install():
        result = msiexec("/i", a, "install", f"ETD_ALLOW_USER={ALLOWED}")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"

    def uninstall():
        # Whatever is installed, even after an earlier failure; the version
        # is checked once the uninstall has run.
        result = None
        for code, version in products():
            removed.append(version)
            result = msiexec("/x", code, f"uninstall-{version}")
        assert result is not None, "no Easytier++ product to uninstall"
        return result

    removed = []

    with service.installed(install=install, uninstall=uninstall):
        # 2. First install.
        [(code_a, version)] = products()
        assert version == "0.1.0", version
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
        command("cargo", "nextest", "run", "--locked", "--profile", "privileged",
                "--run-ignored", "only", "-p", "etd-sysfx-os", "--lib", "-E",
                "test(=windows::desktop::tests::installed_shortcut_toast)",
                cwd=os.environ["GITHUB_WORKSPACE"], timeout=120)
        assert app_path() == (str(PAYLOAD / "edpp-ctl.exe"), str(PAYLOAD) + "\\"), app_path()
        assert url_handler() == f'"{PAYLOAD / "edpp-ui.exe"}" "%1"', url_handler()
        icon = Path(product_icon(code_a))
        assert icon.is_file() and icon.read_bytes()[:4] == b"\0\0\1\0", f"product icon {icon}"
        print(f"product icon: {icon}", flush=True)
        assert digest(service.host) == images[a], "the service image is not the payload's"
        assert ALLOWED.encode() in settings(service), "ETD_ALLOW_USER did not reach the allow list"
        assert_native_service(service)
        assert (PAYLOAD / "allow-user").read_text() == ALLOWED
        kept = settings(service)
        key = digest(service.state / "repair-index.json")
        service.client.unlink()
        assert msiexec("/fa", a, "repair").returncode == 0
        serving(service, "repair restored the CLI")
        assert digest(service.state / "repair-index.json") == key and settings(service) == kept

        # 2b. A rebuild of the same version upgrades in place.
        result = msiexec("/i", a2, "same-version")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"
        [(code_a2, version)] = products()
        assert version == "0.1.0" and code_a2 != code_a, products()
        serving(service, "service after the same-version rebuild")
        assert digest(service.host) == digest(PAYLOAD / "edpp-host.exe") == images[a2]
        assert digest(service.state / "repair-index.json") == key
        assert settings(service) == kept
        no_backups(service)

        # 3. Major upgrade.
        result = msiexec("/i", b, "upgrade")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"
        [(code_b, version)] = products()
        assert version == "0.1.1" and code_b != code_a, products()
        serving(service, "upgraded service self-check")
        assert digest(service.host) == digest(PAYLOAD / "edpp-host.exe") == images[b]
        assert digest(service.state / "repair-index.json") == key
        assert settings(service) == kept
        no_backups(service)

        assert msiexec("/i", a, "downgrade").returncode == 1603
        assert products() == [(code_b, "0.1.1")]
        serving(service, "downgrade left B serving")
        assert digest(service.host) == images[b] and settings(service) == kept

        # 5. Loaded-driver paths without SeDebugPrivilege.
        probe_loaded_driver_paths(service, b)

    # 6. Full uninstall (Service.installed compared the machine).
    assert removed == ["0.1.1"], f"uninstalled {removed}"
    assert not PAYLOAD.exists(), f"uninstall left {PAYLOAD}"
    assert not MENU.exists(), f"uninstall left {MENU}"
    assert app_path() is None, "uninstall left the App Paths entry"
    assert not machine_path_has_payload(), "uninstall left Easytier++ on machine PATH"
    assert url_handler() is None, "uninstall left the easytierpp:// URL scheme"
    assert not products(), products()
    assert not service_registered()
    print("uninstalled: no payload, shortcut, App Paths entry, URL scheme, product or service",
          flush=True)

    serviceless_product(service, a, b)
    retry_cleanup(service, c)
    preserve_disabled(service, a, b)


if __name__ == "__main__":
    require_runner()
    assert sys.platform == "win32", "the MSI case runs on Windows"
    {"msi_lifecycle": msi_lifecycle}[sys.argv[1]]()
