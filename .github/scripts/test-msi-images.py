"""Disposable MSI regression. Only the temporary WiX source can select a wrong pin."""
import os
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/etd-testkit/tests/tier3"))
from package import LOGS, PAYLOAD, SERVICE, failed_action, msiexec, products, service_registered
from service import command, eventually, require_runner


def fixture():
    source = Path(os.environ["ETD_MSI_A"]).with_name("Product.wxs").read_text(encoding="utf-8")
    host, ctl = re.findall(r'Id="EtdImages" Value="([0-9a-f]{64})\|([0-9a-f]{64})"', source)[0]
    wrong = "0" * 64
    assert wrong not in (host, ctl)
    marker = '<CustomAction Id="InspectTarget"'
    assert source.count(marker) == 1
    fault = f"""
    <SetProperty Id="EtdImages" Action="TestHostDigest" Sequence="execute"
                 Before="InspectTarget" Condition="ETD_CI_BAD_HOST" Value="{wrong}|{ctl}" />
    <SetProperty Id="EtdImages" Action="TestCtlDigest" Sequence="execute"
                 Before="TestHostDigest" Condition="ETD_CI_BAD_CTL" Value="{host}|{wrong}" />
    """
    wxs = Path(os.environ["RUNNER_TEMP"]) / "image-check.wxs"
    wxs.write_text(source.replace(marker, fault + marker), encoding="utf-8")
    package = wxs.with_suffix(".msi")
    command("wix", "build", "-acceptEula", "wix7", "-arch", "x64",
            "-ext", "WixToolset.Util.wixext", "-ext", "WixToolset.UI.wixext",
            "-culture", "en-US", "-loc", "packaging/windows/en-US.wxl",
            "-loc", "packaging/windows/zh-CN.wxl", "-o", package, wxs, timeout=180)
    return package


def refused(package, action, policy, image, *args):
    name = f"image-{policy}-{image}"
    result = msiexec(action, package, name, f"ETD_CI_BAD_{image}=1", *args)
    assert result.returncode == 1603, name
    failed_action(name, "ProtectPayload")
    log = (LOGS / f"{name}.log").read_bytes().replace(b"\0", b"")
    assert b"ProtectPayload failed: Package image mismatch" in log, name
    if policy != "auto":
        expected = b"#3" if policy == "demand" else b"#4"
        assert b"Property(S): ETD_SERVICE_START = " + expected in log, name
    # Standard actions are scheduled before InstallFinalize runs the script.
    # Check actual service operations, excluding restoration during rollback.
    forward = log.split(b"ProtectPayload failed:", 1)[0]
    assert b"Executing op: ServiceInstall(" not in forward, name
    assert not re.search(rb"Executing op: ServiceControl\([^\r\n]*Action=1\b", forward), name


def main():
    require_runner()
    assert not products() and not service_registered()
    package = fixture()
    folder = PAYLOAD.with_name("EasytierImageCheck")
    refused(package, "/i", "auto", "HOST", f"INSTALLFOLDER={folder}")
    assert not products() and not service_registered()
    assert msiexec("/i", package, "image-baseline").returncode == 0
    command("sc.exe", "stop", SERVICE)
    eventually("stopped before repair", lambda: command("sc.exe", "query", SERVICE).stdout,
               lambda text: "STOPPED" in text)
    for mode, image in [("demand", "CTL"), ("disabled", "HOST")]:
        command("sc.exe", "config", SERVICE, "start=", mode)
        refused(package, "/fa", mode, image)
        assert "STOPPED" in command("sc.exe", "query", SERVICE).stdout
    assert msiexec("/x", package, "image-remove").returncode == 0
    assert not products() and not service_registered()


if __name__ == "__main__":
    main()
