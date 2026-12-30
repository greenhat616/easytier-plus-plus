"""Independently verify final RCDATA and compare the signed preflight in Binary."""
import ctypes
from ctypes import byref, c_uint
import hashlib
import json
from pathlib import Path
import struct
import sys


def resources(data):
    pe, = struct.unpack_from("<I", data, 60)
    count, = struct.unpack_from("<H", data, pe + 6)
    size, = struct.unpack_from("<H", data, pe + 20)
    table = pe + 24
    rva, length = struct.unpack_from("<II", data, table + 112 + 16)
    cert, cert_len = struct.unpack_from("<II", data, table + 112 + 32)
    if cert:
        assert cert + cert_len == len(data) and cert_len >= 8
    sections = [table + size + 40 * i for i in range(count)]
    resource, = [s for s in sections if data[s:s+8].rstrip(b"\0") == b".rsrc"]
    start, raw_len, base = struct.unpack_from("<III", data, resource + 12)
    flags, = struct.unpack_from("<I", data, resource + 36)
    assert start == rva and length <= raw_len and not flags & 0xA0000000
    assert base + raw_len <= (cert or len(data))

    def entry(offset, key, directory):
        named, numbered = struct.unpack_from("<HH", data, base + offset + 12)
        assert offset + 16 + (named + numbered) * 8 <= length
        matches = []
        for index in range(named + numbered):
            name, address = struct.unpack_from("<II", data, base + offset + 16 + 8 * index)
            if name == key:
                assert bool(address & 0x80000000) == directory
                matches.append(address & 0x7FFFFFFF)
        result, = matches
        return result

    rc = entry(0, 10, True)
    intervals = []
    for key in (101, 102):
        row = entry(entry(rc, key, True), 0, False)
        pos, n = struct.unpack_from("<II", data, base + row)
        assert rva <= pos < pos + n <= rva + length
        assert all(pos + n <= a or pos >= b for a, b in intervals)
        intervals.append((pos, pos + n))
        yield data[base + pos - rva:base + pos - rva + n]


def binary(path):
    msi = ctypes.WinDLL("msi")
    database, view, row = c_uint(), c_uint(), c_uint()
    try:
        assert msi.MsiOpenDatabaseW(str(path), None, byref(database)) == 0
        sql = "SELECT `Data` FROM `Binary` WHERE `Name` = 'MsiPreflight'"
        assert msi.MsiDatabaseOpenViewW(database, sql, byref(view)) == 0
        assert msi.MsiViewExecute(view, 0) == 0
        assert msi.MsiViewFetch(view, byref(row)) == 0
        buf = ctypes.create_string_buffer(65536)
        result = bytearray()
        while True:
            n = c_uint(len(buf))
            assert msi.MsiRecordReadStream(row, 1, buf, byref(n)) == 0
            if not n.value:
                return result
            result.extend(buf.raw[:n.value])
    finally:
        for handle in (row, view, database):
            if handle.value:
                msi.MsiCloseHandle(handle)


if __name__ == "__main__":
    source = Path(sys.argv[1])
    setup = source.with_name(source.stem + "-setup.exe")
    payload, manifest = resources(setup.read_bytes())
    meta = json.loads(manifest)
    assert payload == source.read_bytes() and len(payload) == meta["length"]
    assert hashlib.sha256(payload).hexdigest() == meta["hash"]
    assert binary(source) == source.with_name("edpp-msi-check.exe").read_bytes()
    overhead = setup.stat().st_size - len(payload)
    print("Verified preflight, embedded MSI and Setup overhead", meta["hash"], overhead)
    assert overhead < 3 * 1024 * 1024
