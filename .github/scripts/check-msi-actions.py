"""Read the release database without installing. Verify the action table and signed input."""
from contextlib import contextmanager
import ctypes as c
from pathlib import Path
import runpy
import sys


def checked(code):
    if code:
        raise RuntimeError(f"MSI database error {code}")


@contextmanager
def rows(db, sql):
    view = c.c_uint()
    checked(msi.MsiDatabaseOpenViewW(db, sql, c.byref(view)))
    try:
        checked(msi.MsiViewExecute(view, 0))

        def records():
            record = c.c_uint()
            while True:
                code = msi.MsiViewFetch(view, c.byref(record))
                if code == 259:  # ERROR_NO_MORE_ITEMS
                    return
                checked(code)
                try:
                    yield record
                finally:
                    msi.MsiCloseHandle(record)

        yield records()
    finally:
        msi.MsiCloseHandle(view)


def field(record, index):
    text = c.create_unicode_buffer(32768)
    checked(msi.MsiRecordGetStringW(record, index, text, c.byref(c.c_uint(len(text)))))
    return text.value


def binary(record):
    data = bytearray()
    buf = c.create_string_buffer(65536)
    while True:
        size = c.c_uint(len(buf))
        checked(msi.MsiRecordReadStream(record, 1, buf, c.byref(size)))
        if not size.value:
            return data
        data.extend(buf.raw[:size.value])


def verify_sequence(sequence):
    ordered = ("InspectTarget", "InstallInitialize", "RollbackAuto", "RollbackManual",
               "PrepareService", "ValidateTarget", "StopPackage", "StopServices",
               "CleanupRuntime", "DeleteServices", "InstallFiles", "WriteRegistryValues",
               "ProtectPayload", "InstallServices", "RestoreStart", "StartServices",
               "VerifyServing", "InstallFinalize")
    for earlier, later in zip(ordered, ordered[1:]):
        assert 0 < sequence[earlier] < sequence[later], (earlier, later)


def verify(db, actions):
    imports = runpy.run_path(str(Path(__file__).with_name("check-pe-imports.py")))["imports"]
    libraries = set(imports(actions))
    assert "msi.dll" in libraries and libraries <= {
        "kernel32.dll", "msi.dll", "advapi32.dll", "ole32.dll", "ntdll.dll",
        "api-ms-win-core-synch-l1-2-0.dll",
    }, libraries
    with rows(db, "SELECT `Data` FROM `Binary` WHERE `Name`='ServiceActions'") as records:
        image, = [binary(record) for record in records]
        assert image == actions.read_bytes()
        assert b"ETD-CI-BLOCK-FIXTURE" not in image
    # Type 1 DLLs. Require synchronous checked execution except best-effort cleanup.
    deferred = 1 | 0x400 | 0x800  # InScript and NoImpersonate
    expected = dict.fromkeys(("ValidateTarget", "ProtectPayload", "PrepareService",
                              "StopPackage", "VerifyServing", "RestoreStart"), deferred)
    expected.update(InspectTarget=1, RollbackAuto=deferred | 0x100,
                    RollbackManual=deferred | 0x100, CleanupRuntime=deferred | 0x40)
    with rows(db, "SELECT `Action`, `Type`, `Source`, `Target` FROM `CustomAction`") as records:
        for record in records:
            kind = msi.MsiRecordGetInteger(record, 2)
            name, source, target = (field(record, i) for i in (1, 3, 4))
            assert kind & 7 not in (5, 6), name  # JScript and VBScript
            for token in ("powershell.exe", "sc.exe", "wixquietexec", "gzipstream",
                          "scriptblock::create", "encodedcommand"):
                assert token not in (source + " " + target).lower(), name
            if source == "ServiceActions":
                assert kind == expected.pop(name) and target == name, (name, kind, target)
    assert not expected, expected
    with rows(db, "SELECT `Action`, `Sequence`, `Condition` FROM `InstallExecuteSequence`") as records:
        sequence = {}
        for record in records:
            name = field(record, 1)
            sequence[name] = msi.MsiRecordGetInteger(record, 2)
            if name == "ProtectPayload":
                assert "".join(field(record, 3).split()) == 'NOT(REMOVE~="ALL")'
        verify_sequence(sequence)
    print("Verified native MSI actions and embedded DLL", len(image))


if __name__ == "__main__":
    msi = c.WinDLL("msi")
    package = Path(sys.argv[1])
    database = c.c_uint()
    checked(msi.MsiOpenDatabaseW(str(package), None, c.byref(database)))
    try:
        verify(database, package.with_name("msi_ca.dll"))
    finally:
        msi.MsiCloseHandle(database)
