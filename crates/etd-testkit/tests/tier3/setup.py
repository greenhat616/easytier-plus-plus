"""Disposable Windows Setup lifecycle. Only the BLOCK package has a failing action."""
import base64
import ctypes
import json
import os
from pathlib import Path
import re
import subprocess

import psutil

from package import PAYLOAD, products, machine_path_has_payload, service_registered
from service import eventually, require_runner


def setup(name, *args, code=0):
    path = os.environ[f"ETD_SETUP_{name}"]
    log = Path(os.environ["RUNNER_TEMP"]) / f"setup-{name}.log"
    log.unlink(missing_ok=True)
    result = subprocess.run([path, *args, "/norestart", "/l*v", str(log)],
                            creationflags=subprocess.CREATE_NO_WINDOW, timeout=600)
    if result.returncode != code:
        # Report only MSI action names and numeric results. The verbose log
        # also contains private paths and complete custom action commands.
        lines = log.read_bytes().replace(b"\0", b"") if log.exists() else b""
        actions = re.findall(rb"Action ended [\d:]+: (\w+)\. Return value (\d+)", lines)
        raise AssertionError((name, args, result.returncode, actions[-8:]))
    if code != 1638:
        assert log.stat().st_size
    return log


def blocked():
    log = setup("BLOCK", "/quiet", code=1603)
    lines = log.read_bytes().replace(b"\0", b"")
    pieces = {}
    for call, seq, stream, part, total, data in re.findall(
            rb"MSID1\|(\w+)\|(\d+)\|(\w+)\|(\d+)/(\d+)\|([A-Za-z0-9+/=]+)", lines):
        parts = pieces.setdefault((call, seq, stream), [None] * int(total))
        parts[int(part)-1] = data
    records = [json.loads(base64.b64decode(b"".join(parts))) for parts in pieces.values()]
    firewall = {int(r["record"]) for r in records if r["kind"] == "firewall"}
    # Show only diagnostic IDs and action names, never the full MSI command.
    failures = re.findall(rb"CustomAction (\w+) returned actual error code", lines)
    assert firewall == {777, 778}, (firewall, failures)
    assert any(r["kind"] == "end" and r["code"] == 9 for r in records)
    assert not products()
    # Require the first frame to reach the GUI before the controlled child exits.
    kernel = ctypes.windll.kernel32
    user = ctypes.windll.user32
    kernel.CreateEventW.restype = ctypes.c_void_p
    gate = kernel.CreateEventW(None, 1, 0, r"Global\SetupFixture")
    assert gate
    with subprocess.Popen([os.environ["ETD_SETUP_BLOCK"], "--lang", "en-US"],
                          creationflags=subprocess.CREATE_NO_WINDOW) as child:
        def window():
            handle = user.FindWindowW("MsiSetupWindow", None)
            pid = ctypes.c_ulong()
            user.GetWindowThreadProcessId(handle, ctypes.byref(pid))
            return handle if pid.value == child.pid else None

        hwnd = eventually("Setup welcome", window, bool)

        def text(number):
            buf = ctypes.create_unicode_buffer(16384)
            user.SendMessageW(user.GetDlgItem(hwnd, number), 13, len(buf), buf)
            return buf.value

        def click(number):
            user.PostMessageW(user.GetDlgItem(hwnd, number), 0xF5, 0, 0)

        try:
            click(10)
            eventually("live candidate", lambda: text(18), lambda t: "00777" in t)
            assert "00778" not in text(18) and "Result" not in text(18)
            # Hosted runners are already elevated. There must be no second Setup.
            assert not any(p.name() == Path(child.args[0]).name for p in psutil.Process(child.pid).children())
            assert kernel.SetEvent(ctypes.c_void_p(gate))
            eventually("failed attempt", lambda: text(10), lambda t: t == "Retry")
            assert "exit 11" in text(18), "fixture did not wait for the GUI acknowledgement"
            assert "00778" in text(18) and "1603" in text(18)
            assert user.IsWindowVisible(user.GetDlgItem(hwnd, 18))
            assert "Identified firewall candidates 2" in text(21)
            click(10)
            eventually("same-window retry", lambda: text(10), lambda t: t == "Finish", 300)
            click(10)
            assert child.wait(timeout=30) == 0
        finally:
            kernel.SetEvent(ctypes.c_void_p(gate))
            kernel.CloseHandle(ctypes.c_void_p(gate))
            user.PostMessageW(hwnd, 16, 0, 0)
    setup("BLOCK", "/uninstall", "/qn")


def chinese_setup(name):
    log = setup(name, "/qn", "--lang", "zh-CN")
    # Check the server's effective language even on English hosted runners.
    lines = log.read_bytes().replace(b"\0", b"").splitlines()
    assert b"Property(S): ProductLanguage = 2052" in [line.strip() for line in lines], name


def lifecycle():
    require_runner()
    assert not products()
    # Required for release and privileged jobs alike. Fail closed without BLOCK.
    blocked()
    chinese_setup("A")
    first = products()
    assert len(first) == 1 and service_registered() and machine_path_has_payload()
    ui = PAYLOAD / "edpp-ui.exe"
    assert ui.is_file()
    ui.unlink()
    setup("A", "/quiet")
    assert ui.is_file() and products() == first
    if "ETD_SETUP_A2" in os.environ:
        setup("A2", "/qn")
        assert products() != first and len(products()) == 1
    setup("B", "/quiet", "--lang", "en-US")
    assert service_registered() and len(products()) == 1 and products() != first
    setup("A", "/qn")
    assert products() == first and service_registered()
    setup("B", "/uninstall", "/quiet", code=1638)
    chinese_setup("B")
    setup("B", "/uninstall", "/quiet")
    assert not products() and not service_registered() and not ui.exists()


if __name__ == "__main__":
    lifecycle()
