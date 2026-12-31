"""Read the release database without installing. Verify the action table and signed input."""
from contextlib import contextmanager
import ctypes as c
from pathlib import Path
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


def verify(db, actions):
    with rows(db, "SELECT `Data` FROM `Binary` WHERE `Name`='ServiceActions'") as records:
        image, = [binary(record) for record in records]
        assert image == actions.read_bytes()
        assert b"ETD-CI-BLOCK-FIXTURE" not in image
    expected = {"InspectTarget", "ValidateTarget", "ProtectPayload", "PrepareService",
                "StopPackage", "CleanupRuntime", "VerifyServing", "RestoreStart",
                "RollbackAuto", "RollbackManual"}
    with rows(db, "SELECT `Action`, `Type`, `Source`, `Target` FROM `CustomAction`") as records:
        for record in records:
            kind = msi.MsiRecordGetInteger(record, 2) & 63
            name, source, target = (field(record, i) for i in (1, 3, 4))
            assert kind & 7 not in (5, 6), name  # JScript and VBScript
            for token in ("powershell.exe", "sc.exe", "wixquietexec", "gzipstream",
                          "scriptblock::create", "encodedcommand"):
                assert token not in (source + " " + target).lower(), name
            if source == "ServiceActions":
                assert kind == 1 and target == name
                expected.remove(name)
    assert not expected, expected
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
