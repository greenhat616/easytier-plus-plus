"""Exercise pacman with the host systemd. Arch dependency checks run in the release container."""

import os
import sys
from pathlib import Path

import deb


def arch_lifecycle():
    service = deb.package_service()
    a, b, c = (next(Path(os.environ["ETD_DEB_" + name]).parent.glob("*.pkg.tar.zst")) for name in "ABC")
    config = Path(os.environ["RUNNER_TEMP"]) / "pacman.conf"
    config.write_text("[options]\nArchitecture = auto\nSigLevel = Never\n")

    def pacman(*args):
        # nfpm emits bash functions for .INSTALL, as on Arch. Only this
        # process tree sees bash as /bin/sh, never the Ubuntu runner itself.
        return deb.run("unshare", "--mount", "--propagation", "private", "bash", "-ec",
                       'mount --bind /bin/bash /bin/sh; exec pacman "$@"', "pacman",
                       "--config", config, "--noconfirm", "-dd", *args, name="pacman")

    def remove():
        return pacman("-R", deb.PACKAGE)

    def fresh():
        deb.installed(pacman("-U", a))
        deb.package_files_present()
        assert deb.systemctl("is-enabled", check=False) == "disabled"
        assert deb.systemctl("is-active", check=False) == "inactive" and not service.state.exists()
        deb.systemctl("enable", "--now")
        deb.serving(service)

    with service.installed(install=fresh, uninstall=remove):
        deb.assert_native(service)
        deb.upgrade(service, lambda: pacman("-U", b))
        # pacman installs the older files despite a scriptlet error.
        # The pre-transaction hook must stop B and post_upgrade must not start A.
        assert "ConditionPathExists=" in deb.UNIT.read_text()
        downgrade = pacman("-U", a)
        assert "refusing downgrade" in downgrade.stdout + downgrade.stderr
        # The A fixture really replaces B's vendor unit with a fragment
        # lacking its conditions. Reload and request activation explicitly.
        assert "ConditionPathExists=" not in deb.UNIT.read_text()
        deb.assert_start_blocked()
        assert deb.systemctl("is-enabled") == "enabled"
        deb.installed(pacman("-U", b))
        deb.assert_native(service)
        deb.policy_upgrade(lambda: pacman("-U", c), "disabled")
        deb.serving(service)
        deb.cleanup_retry(service, remove)
    deb.package_files_absent()
    with service.installed(install=lambda: deb.replacement(service, lambda: pacman("-U", a)), uninstall=remove):
        deb.assert_native(service)
    deb.package_files_absent()
    assert deb.command("pacman", "--config", config, "-Q", deb.PACKAGE, check=False).returncode != 0


if __name__ == "__main__":
    deb.require_runner()
    assert sys.platform == "linux" and sys.argv[1] == "arch_lifecycle"
    arch_lifecycle()
