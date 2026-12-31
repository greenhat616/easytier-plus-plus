"""Exercise the packaged host runtime on a disposable Linux systemd runner."""

import json
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
from contextlib import ExitStack
from pathlib import Path

from product import run_installed_network
from service import (
    Service,
    command,
    digest,
    eventually,
    packaged_core_dir,
    require_runner,
)

UNIT = "edpp-host.service"
UNIT_PATH = Path("/usr/lib/systemd/system") / UNIT
PAYLOAD = Path("/usr/lib/easytierpp")


def serving(service):
    def status():
        result = command(service.client, "--host", "service", "--timeout", "2", "--json", "status", check=False)
        return json.loads(result.stdout) if result.returncode == 0 else {}

    body = eventually("packaged host handshake", status, lambda body: body.get("host", {}).get("phase") == "serving")
    assert body["host"]["mode"] == "service" and body["host"]["role"] == "admin"
    return body


def rejected_start(service):
    command("systemctl", "start", UNIT, check=False)
    eventually("failed packaged host startup",
               lambda: command("systemctl", "is-failed", UNIT, check=False).returncode,
               lambda code: code == 0)
    result = command(service.client, "--host", "service", "--timeout", "2", "--json", "status", check=False)
    assert result.returncode == 3, "the client did not report an unavailable service"
    command("systemctl", "reset-failed", UNIT)


def install_key(index):
    # Compare in memory and report only equality, never the key or its bytes.
    return json.loads(index.read_text(encoding="utf-8"))["install_key"]


def interrupt_cleanup(service, ledger):
    # Keep the host's first SQLite read blocked even in WAL mode. Kill
    # cleanup after it opens the ledger and before releasing the writer.
    writer = sqlite3.connect(ledger.as_uri() + "?mode=rw", uri=True)
    try:
        writer.execute("PRAGMA locking_mode=EXCLUSIVE")
        writer.execute("BEGIN EXCLUSIVE")
        with subprocess.Popen([service.host, "cleanup-runtime"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as cleanup:
            descriptors = Path(f"/proc/{cleanup.pid}/fd")

            def ledger_open():
                assert cleanup.poll() is None, "cleanup exited before it could be interrupted at the ledger"
                try:
                    return any(os.readlink(fd) == str(ledger) for fd in descriptors.iterdir())
                except FileNotFoundError:
                    return False  # A descriptor closed between enumeration and readlink.

            try:
                eventually("cleanup to open the ledger", ledger_open, bool, timeout=10)
            finally:
                if cleanup.poll() is None:
                    cleanup.kill()
            assert cleanup.wait(timeout=10) == -signal.SIGKILL, "expected a killed cleanup process"
    finally:
        writer.close()


def exercise(service):
    index = service.state / "repair-index.json"
    ledger = service.state / "ledger.sqlite3"
    manifest = service.state / "manifest.json"
    stored_core = service.state / "cores"
    assert not service.state.exists(), "expected uninitialized packaged runtime"

    service.start()
    first = serving(service)
    assert not first["instances"], "first boot inherited an instance"
    assert ledger.is_file() and manifest.is_file() and not stored_core.exists()
    original_key = install_key(index)
    assert len(original_key) == 32, "first boot did not create an install key"
    service.stop()
    # A newer schema is recoverable only at startup. The archive retains
    # its data and the service retains its existing authorization.
    with sqlite3.connect(ledger) as db:
        db.execute("PRAGMA user_version=99")
    db.close()
    service.start()
    reset = serving(service)
    assert reset["host"]["role"] == "admin" and not reset["instances"]
    assert install_key(index) == original_key
    service.stop()
    backup = service.state / "ledger-v99-1.bak" / ledger.name
    with sqlite3.connect(backup.as_uri() + "?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA user_version").fetchone()[0] == 99
    db.close()

    service.start()
    serving(service)
    run_installed_network(service)
    stopped_state = service.ctl("status")
    service.stop()
    service.start()
    again = serving(service)
    assert install_key(index) == original_key, "ordinary restart rotated the install key"
    def desired(body):
        return {row["instance_id"]: row["desired"] for row in body["instances"]}

    assert desired(again) == desired(stopped_state), "ordinary restart changed the desired instances"
    assert again["revision"] == stopped_state["revision"], "ordinary restart changed the desired revision"
    service.stop()

    # This path belongs to our fixture. A broken package must fail before
    # offering IPC and must keep the previous verified inventory intact.
    manifest_digest = digest(manifest)
    core_digest = digest(service.core)
    service.core.chmod(0o755)
    with service.core.open("ab") as file:
        file.write(b"\0packaged-runtime-integrity-fixture")
    try:
        rejected_start(service)
        assert digest(manifest) == manifest_digest, "rejected startup changed the verified manifest"
        assert install_key(index) == original_key, "rejected startup rotated the install key"
    finally:
        shutil.copyfile(service.bundle / service.core.name, service.core)
        service.core.chmod(0o555)
    assert digest(service.core) == core_digest, "the original bundle was not restored"

    # Missing ownership data blocks startup without generating a new key.
    recovery_index = index.with_suffix(".saved")
    ledger_digest = digest(ledger)
    index.rename(recovery_index)
    try:
        rejected_start(service)
        assert not index.exists() and digest(ledger) == ledger_digest, "startup changed private state"
    finally:
        recovery_index.rename(index)
    service.start()
    serving(service)
    service.stop()

    interrupt_cleanup(service, ledger)
    assert ledger.is_file() and install_key(index) == original_key, "interrupted cleanup lost the retry state"
    rejected_start(service)  # The durable cleanup phase blocks starting the service.

    # A retry with missing ownership data must retain the ledger.
    ledger_digest = digest(ledger)
    index.rename(recovery_index)
    try:
        cleanup = command(service.host, "cleanup-runtime", check=False)
        assert cleanup.returncode != 0 and cleanup.stderr.strip(), "cleanup accepted a missing install key"
        assert not index.exists() and digest(ledger) == ledger_digest, "the rejected operation changed private state"
    finally:
        recovery_index.rename(index)
    service.call(service.host, "cleanup-runtime")
    assert not service.state.exists(), "cleanup left private runtime state"
    assert service.host.is_file() and digest(service.core) == core_digest, "cleanup touched package files"
    service.call(service.host, "cleanup-runtime")
    assert not service.state.exists(), "repeated cleanup created runtime state"

    service.start()
    fresh = serving(service)
    assert not fresh["instances"], "fresh boot restored discarded instances"
    assert install_key(index) != original_key, "fresh boot reused the old install key"
    assert not stored_core.exists() and digest(service.core) == core_digest, "boot altered the package bundle"
    service.stop()
    service.call(service.host, "cleanup-runtime")
    assert not service.state.exists(), "final cleanup left private runtime state"
    print("Packaged host restarted with its existing state, rejected damaged inputs, and booted cleanly after cleanup.")


def run():
    require_runner()
    assert sys.platform == "linux", "systemd fixture requires Linux"
    service = Service()
    service.host = PAYLOAD / service.host.name
    service.client = PAYLOAD / service.client.name
    service.cores = PAYLOAD / "cores"
    service.core = service.cores / service.core.parent.name / service.core.name
    assert not PAYLOAD.exists() and not service.state.exists(), "expected a fresh fixture location"
    existing = command("systemctl", "show", "--property=LoadState", "--value", UNIT, check=False)
    assert existing.stdout.strip() == "not-found" and not UNIT_PATH.exists(), "a service is already registered"
    with ExitStack() as teardown:
        command("groupadd", "--system", "easytierpp")
        teardown.callback(command, "groupdel", "easytierpp")
        PAYLOAD.mkdir(mode=0o755)
        teardown.callback(shutil.rmtree, PAYLOAD)
        for source, destination in ((service.installer, service.host),
                                    (service.installer.parent / service.client.name, service.client)):
            shutil.copyfile(source, destination)
            destination.chmod(0o755)
        (PAYLOAD / "package-managed-service").touch(mode=0o644)
        service.core.parent.mkdir(parents=True, mode=0o755)
        shutil.copyfile(service.bundle / service.core.name, service.core)
        assert digest(service.core) == os.environ["ETD_G2_SHA"], "unexpected upstream fixture digest"
        service.core.chmod(0o555)
        packaged_core_dir(PAYLOAD).chmod(0o555)
        service.cores.chmod(0o555)
        with UNIT_PATH.open("x", encoding="utf-8") as file:
            file.write(f"[Service]\nExecStart={service.host} run --mode service\n"
                       f"ReadOnlyPaths={PAYLOAD}\nRuntimeDirectory=easytierpp\n"
                       "RuntimeDirectoryMode=0755\nRuntimeDirectoryPreserve=yes\n"
                       "KillMode=control-group\nDelegate=yes\n")
        teardown.callback(command, "systemctl", "daemon-reload")
        teardown.callback(UNIT_PATH.unlink)
        teardown.callback(command, "systemctl", "stop", UNIT, check=False)
        command("systemctl", "daemon-reload")
        exercise(service)


if __name__ == "__main__":
    run()
