"""Disposable MSI regression. Only the temporary WiX source can select a wrong pin."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/etd-testkit/tests/tier3"))
from package import LOGS, PAYLOAD, SERVICE, failed_action, msiexec, products, service_registered
from service import command, eventually, require_runner


def fixture(directory):
    source = Path(os.environ["ETD_MSI_A"]).with_name("Product.wxs").read_text(encoding="utf-8")
    host, ctl = re.findall(r'Id="EtdImages" Value="([0-9a-f]{64})\|([0-9a-f]{64})"', source)[0]
    wrong = "0" * 64
    assert wrong not in (host, ctl)
    marker = '<CustomAction Id="InspectTarget"'
    assert source.count(marker) == 1
    # /f ignores command-line properties. Select the repair fault from the
    # server's repair state and the service policy read by AppSearch.
    fault = f"""
    <SetProperty Id="EtdImages" Action="TestHostDigest" Sequence="execute"
                 Before="InspectTarget" Value="{wrong}|{ctl}"
                 Condition="ETD_CI_BAD_HOST OR (REINSTALL AND ETD_SERVICE_START = &quot;#4&quot;)" />
    <SetProperty Id="EtdImages" Action="TestCtlDigest" Sequence="execute"
                 Before="TestHostDigest" Value="{host}|{wrong}"
                 Condition="REINSTALL AND ETD_SERVICE_START = &quot;#3&quot;" />
    """
    wxs = directory / "image-check.wxs"
    wxs.write_text(source.replace(marker, fault + marker), encoding="utf-8")
    package = wxs.with_suffix(".msi")
    command("wix", "build", "-acceptEula", "wix7", "-arch", "x64",
            "-ext", "WixToolset.Util.wixext", "-ext", "WixToolset.UI.wixext",
            "-culture", "en-US", "-loc", "packaging/windows/en-US.wxl",
            "-loc", "packaging/windows/zh-CN.wxl", "-o", package, wxs, timeout=180)
    return package


def refused(package, action, policy, image, *args):
    name = f"image-{policy}-{image}"
    result = msiexec(action, package, name, *args)
    assert result.returncode == 1603, name
    failed_action(name, "ProtectPayload")
    log = (LOGS / f"{name}.log").read_bytes().replace(b"\0", b"")
    fault = b"TestHostDigest" if image == "HOST" else b"TestCtlDigest"
    assert re.search(rb"Action start [\d:]+: " + fault + rb"\.", log), name
    assert b"ProtectPayload failed: Package image mismatch" in log, name
    if policy != "auto":
        expected = b"#3" if policy == "demand" else b"#4"
        assert b"Property(S): ETD_SERVICE_START = " + expected in log, name
    # Standard actions are scheduled before InstallFinalize runs the script.
    # Check actual service operations, excluding restoration during rollback.
    forward = log.split(b"ProtectPayload failed:", 1)[0]
    assert b"Executing op: ServiceInstall(" not in forward, name
    assert not re.search(rb"Executing op: ServiceControl\([^\r\n]*Action=1\b", forward), name


def exercise(package, folder):
    refused(package, "/i", "auto", "HOST", "ETD_CI_BAD_HOST=1", f"INSTALLFOLDER={folder}")
    assert not products() and not service_registered()
    assert msiexec("/i", package, "image-baseline").returncode == 0
    command("sc.exe", "stop", SERVICE)
    eventually("stopped before repair", lambda: command("sc.exe", "query", SERVICE).stdout,
               lambda text: "STOPPED" in text)
    for mode, image in [("demand", "CTL"), ("disabled", "HOST")]:
        command("sc.exe", "config", SERVICE, "start=", mode)
        refused(package, "/fa", mode, image)
        assert "STOPPED" in command("sc.exe", "query", SERVICE).stdout


def main():
    require_runner()
    assert not products() and not service_registered()
    with tempfile.TemporaryDirectory(prefix="EasytierImageCheck-", dir=os.environ["RUNNER_TEMP"]) as temp:
        package = fixture(Path(temp))
        folder = PAYLOAD.with_name(Path(temp).name)
        assert not os.path.lexists(folder)
        try:
            exercise(package, folder)
        finally:
            # A timed-out transaction may still hold the Windows Installer lock.
            if not isinstance(sys.exception(), subprocess.TimeoutExpired):
                if products():
                    result = msiexec("/x", package, "image-remove")
                    assert result.returncode == 0
                assert not products() and not service_registered()
                # ProtectPayload can fail after the action created its dedicated leaf.
                if folder.exists():
                    folder.rmdir()


if __name__ == "__main__":
    main()
