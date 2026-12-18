"""Check extracted release packages for fixture markers and the kernel layout.

    python check-no-fixtures.py [--upstream-sha256 SHA] <folder> [<folder> ...]

Every binary built with etd-sysfx-os's `ci-test-fixtures` feature (the CI
upgrade fault hooks) embeds the marker; release packages must carry none.
`cargo xtask dist` already refuses such an etd-host. This checks the built
packages' extracted contents independently, every file, and requires that
each folder holds an etd-host at all (so an empty extraction cannot pass).
"""

import argparse
import hashlib
import re
import sys
from pathlib import Path

MARKER = b"ETD-CI-TEST-" + b"FIXTURES-BUILD"


def check_core(host, sha):
    cores = host.parent / "cores"
    core_dir = cores / sha
    windows = host.suffix == ".exe"
    core = core_dir / ("easytier-core.exe" if windows else "easytier-core")
    if cores.is_symlink() or core_dir.is_symlink() or core.is_symlink() or not core.is_file():
        print(f"{host}: missing regular kernel at {core}")
        return False
    if set(cores.iterdir()) != {core_dir}:
        print(f"{cores}: expected only the upstream SHA-256 directory")
        return False
    # A Windows signature may change the file digest. The installed host
    # authenticates those signed bytes during the MSI smoke test.
    if not windows:
        with core.open("rb") as kernel:
            digest = hashlib.file_digest(kernel, "sha256").hexdigest()
        if digest != sha:
            print(f"{core}: SHA-256 {digest}, expected {sha}")
            return False
        if any(path.stat().st_mode & 0o022 for path in (cores, core_dir, core)):
            print(f"{cores}: package core paths must deny group and world writes")
            return False
    print(f"{core}: upstream SHA-256 directory verified")
    return True


def main(folders, sha):
    failed = False
    for folder in map(Path, folders):
        files = [path for path in folder.rglob("*") if path.is_file() and not path.is_symlink()]
        hosts = [path for path in files if path.name in ("edpp-host", "edpp-host.exe")]
        if not hosts:
            print(f"{folder}: no edpp-host in the extracted package")
            failed = True
        for host in hosts:
            if sha is not None and not check_core(host, sha):
                failed = True
        for path in files:
            if MARKER in path.read_bytes():
                print(f"{path}: carries the CI test-fixtures marker")
                failed = True
        print(f"{folder}: {len(files)} files checked, {len(hosts)} etd-host")
    return 1 if failed else 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream-sha256")
    parser.add_argument("folders", nargs="+")
    options = parser.parse_args()
    if options.upstream_sha256 is not None and not re.fullmatch(r"[0-9a-f]{64}", options.upstream_sha256):
        parser.error("--upstream-sha256 requires a lowercase hex SHA-256")
    sys.exit(main(options.folders, options.upstream_sha256))
