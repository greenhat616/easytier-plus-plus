"""Exercise real RPM scriptlet ordering with systemd on a fresh Ubuntu runner."""

import os
import sys
from pathlib import Path

import deb


def rpm(*args):
    # The Debian job setup provides the runtime libraries. Fedora resolves
    # the actual RPM Requires independently in release-package.yml.
    return deb.run("rpm", "--nodeps", *args, name="rpm")


def rpm_lifecycle():
    service = deb.package_service()
    a, b, c = (next(Path(os.environ["ETD_DEB_" + name]).parent.glob("*.rpm")) for name in "ABC")

    def erase():
        return rpm("-e", deb.PACKAGE)

    with service.installed(install=lambda: deb.replacement(service, lambda: rpm("-i", a)), uninstall=erase):
        deb.upgrade(service, lambda: rpm("-U", b))
        # The outgoing %preun and %postun must leave the new runtime alone.
        assert deb.command("rpm", "-q", "--qf", "%{VERSION}", deb.PACKAGE).stdout == "0.2.1"
        deb.offline_downgrade("rpm", "--nodeps", "-U", "--oldpackage", a)
        assert rpm("-U", "--oldpackage", a).returncode != 0
        deb.assert_native(service)
        deb.policy_upgrade(lambda: rpm("-U", c), "disabled")
        deb.serving(service)
        deb.cleanup_retry(service, erase)
    deb.package_files_absent()
    assert deb.command("rpm", "-q", deb.PACKAGE, check=False).returncode != 0


if __name__ == "__main__":
    deb.require_runner()
    assert sys.platform == "linux" and sys.argv[1] == "rpm_lifecycle"
    rpm_lifecycle()
