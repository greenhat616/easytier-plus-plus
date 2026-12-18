"""The Windows MSI's wizard, fixed folder and languages (topic#142).

Uses ETD_MSI_A (0.1.0) and ETD_MSI_B (0.1.1) from privileged.yml, the
packages `cargo xtask dist` builds with the zh-CN language transform
embedded. On one disposable runner:

1. the install folder cannot be moved: INSTALLFOLDER=<a folder users can
   write> on the command line, or the same through a transform's Property
   row, still installs to Program Files\\Easytier++, and the service
   runs that payload's edpp-host;
2. languages: the default install is English (1033); TRANSFORMS=:2052
   installs the embedded Chinese transform (2052). Whether Windows Installer
   picks the transform by itself for a Chinese UI language is printed, not
   asserted: the runner's UI language is English;
3. the wizard, driven through UI Automation (msi_wizard.ps1), with a
   screenshot of every page: install, upgrade, repair and remove in English,
   and a Chinese install. msiexec runs elevated here (MsiRunningElevated),
   so the finish page has no launch check box and nothing is launched;
4. a basic-UI install (/qb) launches nothing either;
5. upgrades across languages (msg#5469): the Chinese package upgrades an
   English-installed older one, and the real 0.1.21 release (ETD_MSI_0121,
   checked against its SHA-256 in privileged.yml) upgrades to ETD_MSI_D
   (0.2.0) in English and, through the Chinese wizard, in Chinese.
"""

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

import psutil
from package import (
    LOGS,
    PAYLOAD,
    app_path,
    msiexec,
    nothing_left,
    package_service,
    payload_image,
    products,
    serving,
)
from service import command, digest, eventually, require_runner

HERE = Path(__file__).parent
SHOTS = Path(os.environ.get("RUNNER_TEMP", ".")) / "msi-wizard"
POWERSHELL = Path(os.environ["SystemRoot"]) / r"System32\WindowsPowerShell\v1.0\powershell.exe"
LEGACY_PAYLOAD = Path(os.environ["ProgramFiles"]) / "EasyTier Desktop"
LEGACY_PROTECTED = Path(os.environ["ProgramFiles"]) / "EasyTierDesk"
LEGACY_STATE = Path(os.environ["ProgramData"]) / "EasyTierDesk"
LEGACY_SERVICE = "easytier-desk-host"


def powershell(script, *args, timeout=1800):
    result = command(POWERSHELL, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                     "-File", HERE / script, *args, check=False, timeout=timeout)
    print(result.stdout, end="", flush=True)
    assert result.returncode == 0, f"{script} failed ({result.returncode}): {result.stderr}"
    return result.stdout


def log_text(name):
    raw = (LOGS / f"{name}.log").read_bytes()
    return raw.decode("utf-16" if raw.startswith(b"\xff\xfe") else "mbcs", errors="replace")


def logged_property(name, prop, side):
    """A property's final value in msiexec's log; side "C" is the client
    (dialogs), "S" the server (execute sequence)."""
    prefix = f"Property({side}): {prop} = "
    values = [line.strip()[len(prefix):] for line in log_text(name).splitlines()
              if line.strip().startswith(prefix)]
    return values[-1] if values else None


def installed_language(name):
    """The ProductLanguage the install ran with. (Windows Installer registers
    the product under the package's base language, 1033, either way.)"""
    return logged_property(name, "ProductLanguage", "S")


def ui_processes():
    return [p.info for p in psutil.process_iter(["pid", "name", "username"])
            if (p.info["name"] or "").lower() == "edpp-ui.exe"]


def uninstall_all(what):
    for code, _ in products():
        result = msiexec("/x", code, f"uninstall-{what}")
        assert result.returncode == 0, f"msiexec exited {result.returncode}"


def installed_in_place(service, msi, what):
    [(code, _)] = products()
    serving(service, what)
    assert (PAYLOAD / "edpp-host.exe").is_file(), f"{what}: no payload in {PAYLOAD}"
    assert digest(service.host) == digest(payload_image(msi)), f"{what}: service image"
    assert app_path() == (str(PAYLOAD / "edpp-ctl.exe"), str(PAYLOAD) + "\\"), app_path()
    return code


def fixed_folder(service, a):
    """1. INSTALLFOLDER from the command line or a transform, and
    ProgramFiles64Folder from the command line, are ignored."""
    writable = Path(os.environ["RUNNER_TEMP"]) / "writable-folder"
    writable.mkdir(parents=True, exist_ok=True)
    command("icacls.exe", writable, "/grant", "*S-1-5-32-545:(OI)(CI)M")  # Users: modify
    folder = str(writable) + "\\"

    result = msiexec("/i", a, "folder-command-line", f"INSTALLFOLDER={folder}")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    installed_in_place(service, a, "INSTALLFOLDER on the command line")
    assert not any(writable.iterdir()), list(writable.iterdir())
    assert logged_property("folder-command-line", "INSTALLFOLDER", "S") == str(PAYLOAD) + "\\"
    uninstall_all("folder-command-line")
    nothing_left(service, "after the command-line folder case")
    print(f"INSTALLFOLDER={folder} on the command line: installed to {PAYLOAD}; "
          f"nothing in the writable folder", flush=True)

    # The folder action starts from [ProgramFiles64Folder] (msg#5435).
    result = msiexec("/i", a, "folder-system-property", f"ProgramFiles64Folder={folder}")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    installed_in_place(service, a, "ProgramFiles64Folder on the command line")
    assert not any(writable.iterdir()), list(writable.iterdir())
    assert logged_property("folder-system-property", "INSTALLFOLDER", "S") == str(PAYLOAD) + "\\"
    uninstall_all("folder-system-property")
    nothing_left(service, "after the system folder case")
    print(f"ProgramFiles64Folder={folder} on the command line: installed to {PAYLOAD}; "
          f"nothing in the writable folder", flush=True)

    transform = Path(os.environ["RUNNER_TEMP"]) / "folder.mst"
    powershell("msi_transform.ps1", "-Msi", a, "-Folder", folder, "-Out", transform)
    result = msiexec("/i", a, "folder-transform", f"TRANSFORMS={transform}")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    installed_in_place(service, a, "INSTALLFOLDER from a transform")
    assert not any(writable.iterdir()), list(writable.iterdir())
    uninstall_all("folder-transform")
    nothing_left(service, "after the transform folder case")
    print(f"a transform setting INSTALLFOLDER={folder}: installed to {PAYLOAD}; nothing in "
          f"the writable folder", flush=True)


def languages(service, a):
    """2. English by default; the embedded transform is Chinese."""
    result = msiexec("/i", a, "language-default")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    installed_in_place(service, a, "default language")
    assert installed_language("language-default") == "1033"
    assert "Looking for storage transform" not in log_text("language-default")
    uninstall_all("language-default")

    result = msiexec("/i", a, "language-2052", "TRANSFORMS=:2052")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    installed_in_place(service, a, "Chinese transform")
    assert installed_language("language-2052") == "2052"
    assert "Looking for storage transform: 2052" in log_text("language-2052")
    uninstall_all("language-2052")
    nothing_left(service, "after the language cases")
    ui = subprocess.run([POWERSHELL, "-NoProfile", "-Command", "(Get-UICulture).Name"],
                        capture_output=True, text=True, check=False,
                        creationflags=subprocess.CREATE_NO_WINDOW).stdout.strip()
    print(f"languages: default install 1033, TRANSFORMS=:2052 installs 2052 with the Chinese "
          f"strings; automatic choice for a Chinese UI language not shown here (runner UI "
          f"language {ui})", flush=True)


def wizard(name, action, target, steps, properties=()):
    started = time.monotonic()
    log = LOGS / f"{name}.log"
    LOGS.mkdir(parents=True, exist_ok=True)
    output = powershell("msi_wizard.ps1", "-Action", action, "-Target", target, "-Log", log,
                        "-Shots", SHOTS, "-Prefix", name, "-Steps", ",".join(steps),
                        "-Properties", ",".join(properties))
    code = int(output.strip().splitlines()[-1].split()[-1])
    print(f"wizard {name}: exit {code} after {time.monotonic() - started:.1f}s", flush=True)
    assert code == 0, f"{name}: msiexec exited {code}"
    return output


def no_launch(output, name):
    """The finish page offered no launch and Finish started nothing."""
    finish = [line for line in output.splitlines() if line.startswith("checkboxes ")][-1]
    assert finish.split(": ", 1)[1].startswith("0"), f"{name}: {finish}"
    assert logged_property(name, "MsiRunningElevated", "C") == "1", \
        f"{name}: the client was not elevated"
    assert logged_property(name, "WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT", "C") is None
    time.sleep(5)
    assert not ui_processes(), f"{name}: edpp-ui started: {ui_processes()}"


def wizards(service, a, b):
    """3. Every page of install, upgrade, repair and remove."""
    output = wizard("wizard-install", "/i", a, ["Next", "Install", "Finish"])
    no_launch(output, "wizard-install")
    installed_in_place(service, a, "wizard install")

    output = wizard("wizard-upgrade", "/i", b, ["Next", "Install", "Finish"])
    no_launch(output, "wizard-upgrade")
    [(_, version)] = products()
    assert version == "0.1.1", products()
    installed_in_place(service, b, "wizard upgrade")

    wizard("wizard-repair", "/i", b, ["Next", "Repair", "Repair", "Finish"])
    installed_in_place(service, b, "wizard repair")
    wizard("wizard-remove", "/i", b, ["Next", "Remove", "Remove", "Finish"])
    eventually("product removed", products, lambda found: not found, timeout=60)
    nothing_left(service, "after the wizard removal")
    print("wizard: install, upgrade, repair and remove went through their pages; no launch "
          "check box for the elevated client and nothing launched", flush=True)

    output = wizard("wizard-zh", "/i", a, ["下一步", "安装", "完成"], ["TRANSFORMS=:2052"])
    no_launch(output, "wizard-zh")
    pages = "\n".join(line for line in output.splitlines() if line.startswith("page "))
    assert "安装向导" in pages, pages
    installed_in_place(service, a, "Chinese wizard install")
    assert installed_language("wizard-zh") == "2052"
    uninstall_all("wizard-zh")
    nothing_left(service, "after the Chinese wizard")
    print("Chinese wizard: pages in Chinese, installed as language 2052", flush=True)


def basic_ui(service, a):
    """4. /qb shows progress only: no finish page, no launch."""
    LOGS.mkdir(parents=True, exist_ok=True)
    result = command("msiexec.exe", "/i", a, "/qb", "/norestart", "/l*v", LOGS / "basic-ui.log",
                     check=False, timeout=900)
    assert result.returncode == 0, f"msiexec /qb exited {result.returncode}"
    installed_in_place(service, a, "basic UI install")
    time.sleep(5)
    assert not ui_processes(), f"/qb started edpp-ui: {ui_processes()}"
    uninstall_all("basic-ui")
    nothing_left(service, "after the basic UI install")
    print("/qb install: nothing launched", flush=True)


def upgraded(service, msi, name, version, language):
    """The upgrade found the installed product and replaced it."""
    [(_, found)] = products()
    assert found == version, products()
    installed_in_place(service, msi, name)
    assert logged_property(name, "WIX_UPGRADE_DETECTED", "S"), f"{name}: no related product found"
    assert installed_language(name) == language, installed_language(name)


def legacy_serving(what):
    """The 0.1.21 legacy service is installed and answering through its own CLI."""
    ctl = LEGACY_PAYLOAD / "etd-ctl.exe"
    assert ctl.is_file(), f"{what}: missing legacy CLI {ctl}"
    assert LEGACY_PROTECTED.is_dir(), f"{what}: missing {LEGACY_PROTECTED}"
    assert LEGACY_STATE.is_dir(), f"{what}: missing {LEGACY_STATE}"
    assert command("sc.exe", "query", LEGACY_SERVICE, check=False).returncode == 0, \
        f"{what}: legacy service {LEGACY_SERVICE} is not registered"

    def status():
        result = command(ctl, "--json", "status", check=False)
        return json.loads(result.stdout) if result.returncode == 0 and result.stdout.strip() else {}

    body = eventually(what, status, lambda b: b.get("host", {}).get("phase") == "serving")
    assert body["host"]["mode"] == "service", body


def legacy_removed(what):
    """After upgrading from 0.1.21 to edpp, no legacy service or folders remain."""
    assert command("sc.exe", "query", LEGACY_SERVICE, check=False).returncode == 1060, \
        f"{what}: legacy service {LEGACY_SERVICE} is still registered"
    for path in (LEGACY_PAYLOAD, LEGACY_PROTECTED, LEGACY_STATE):
        assert not path.exists(), f"{what}: legacy path {path} still exists"


def verify_user_migration(what, planted):
    """Launching the upgraded edpp-ui copies per-user files from EasyTierDesk
    to EasytierPP on first run without touching the legacy folder."""
    current = Path(os.environ["APPDATA"]) / "EasytierPP" / "config"
    ui = subprocess.Popen(
        [PAYLOAD / "edpp-ui.exe"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    try:
        eventually(
            f"{what}: migrated user files",
            lambda: all((current / name).is_file() for name in planted),
            bool,
            timeout=20,
        )
        for name, expected in planted.items():
            actual = (current / name).read_text(encoding="utf-8")
            assert actual == expected, f"{what}: {name} mismatch: {actual!r} != {expected!r}"
    finally:
        if ui.poll() is None:
            ui.terminate()
            try:
                ui.wait(timeout=10)
            except subprocess.TimeoutExpired:
                ui.kill()
                ui.wait(timeout=10)
        for proc in ui_processes():
            try:
                p = psutil.Process(proc["pid"])
                p.kill()
                p.wait(timeout=10)
            except psutil.Error:
                pass


def upgrades_across_languages(service, a, b, old, d):
    """5. An installed product is upgraded whatever language either package
    ran in, including from the real 0.1.21 EasyTier Desktop release."""
    result = msiexec("/i", a, "upgrade-from-en")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    result = msiexec("/i", b, "upgrade-to-zh", "TRANSFORMS=:2052")
    assert result.returncode == 0, f"msiexec exited {result.returncode}"
    upgraded(service, b, "upgrade-to-zh", "0.1.1", "2052")
    uninstall_all("upgrade-to-zh")
    nothing_left(service, "after the Chinese upgrade")
    print("0.1.0 installed in English, upgraded by the Chinese 0.1.1", flush=True)

    planted = {
        "profiles.toml": "version = 1\n",
        "ui-preferences.json": '{"version":1,"theme":"dark"}\n',
        "host-choice": "service",
    }
    legacy_user = Path(os.environ["APPDATA"]) / "EasyTierDesk"
    current_user = Path(os.environ["APPDATA"]) / "EasytierPP"
    local_user = Path(os.environ["LOCALAPPDATA"]) / "EasytierPP"

    for language, transforms in (("1033", None), ("2052", "TRANSFORMS=:2052")):
        for folder in (legacy_user, current_user, local_user):
            if folder.exists():
                shutil.rmtree(folder)
        (legacy_user / "config").mkdir(parents=True, exist_ok=True)
        for fname, content in planted.items():
            (legacy_user / "config" / fname).write_text(content, encoding="utf-8")
        try:
            result = msiexec("/i", old, f"release-0.1.21-{language}")
            assert result.returncode == 0, f"msiexec exited {result.returncode}"
            [(_, found)] = products()
            assert found == "0.1.21", products()
            legacy_serving(f"0.1.21 for {language}")
            name = f"upgrade-0.1.21-{language}"
            if transforms:
                # The human's path: the Chinese wizard over 0.1.21.
                output = wizard(name, "/i", d, ["下一步", "安装", "完成"], [transforms])
                no_launch(output, name)
            else:
                result = msiexec("/i", d, name)
                assert result.returncode == 0, f"msiexec exited {result.returncode}"
            upgraded(service, d, name, "0.2.0", language)
            legacy_removed(name)
            verify_user_migration(name, planted)
            uninstall_all(name)
            nothing_left(service, f"after the 0.1.21 upgrade in {language}")
            print(f"the 0.1.21 release upgraded to 0.2.0 in language {language}: "
                  f"legacy service/folders removed, edpp-host serving, user files migrated",
                  flush=True)
        finally:
            for folder in (legacy_user, current_user, local_user):
                if folder.exists():
                    shutil.rmtree(folder, ignore_errors=True)


def msi_wizard():
    service = package_service()
    a, b = (Path(os.environ[name]) for name in ("ETD_MSI_A", "ETD_MSI_B"))
    assert not products(), products()
    assert not ui_processes(), ui_processes()
    fixed_folder(service, a)
    languages(service, a)
    basic_ui(service, a)
    wizards(service, a, b)
    old, d = (Path(os.environ[name]) for name in ("ETD_MSI_0121", "ETD_MSI_D"))
    upgrades_across_languages(service, a, b, old, d)


if __name__ == "__main__":
    require_runner()
    assert sys.platform == "win32", "the MSI case runs on Windows"
    # The Chinese pages are printed; the runner's console code page is 1252.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    {"msi_wizard": msi_wizard}[sys.argv[1]]()
