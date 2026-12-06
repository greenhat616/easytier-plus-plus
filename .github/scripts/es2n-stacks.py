"""ES2N gate (doc#17): the call stack of the first matching registry access
per process in a Process Monitor log, each frame named by its module and
the offset into it (no symbols). Used to attribute HKCU reads of etd-host to Windows or to
our code (topic#51 msg#2045).

usage: es2n-stacks.py <log.pml> <process name> <path substring> [more substrings]
"""
import sys

from procmon_parser import ProcmonLogsReader


def module_of(address, modules):
    for m in modules:
        base = m.base_address
        if base <= address < base + m.size:
            name = m.path.rsplit('\\', 1)[-1]
            return f'{name}+0x{address - base:x}'
    return 'kernel' if address >= 0xFFFF800000000000 else f'?+0x{address:x}'


def main():
    pml, process, needles = sys.argv[1], sys.argv[2].lower(), [n.lower() for n in sys.argv[3:]]
    seen = set()
    unreadable = 0
    with open(pml, 'rb') as f:
        reader = ProcmonLogsReader(f)
        for index in range(len(reader)):
            # procmon-parser 0.4.0 cannot decode some events of any process,
            # e.g. a QueryNameInformation without extra detail (AttributeError
            # on None, topic#146 msg#5528). Each event is read from its own
            # offset, so skipping one leaves the rest intact.
            try:
                event = reader[index]
            except Exception as error:  # noqa: BLE001 - the parser's own bugs
                unreadable += 1
                if unreadable <= 3:
                    print(f'event {index} not decoded: {type(error).__name__}: {error}', file=sys.stderr)
                continue
            proc = event.process
            if proc.process_name.lower() != process:
                continue
            path = (event.path or '').lower()
            if not any(n in path for n in needles):
                continue
            key = (proc.pid, path)
            if key in seen:
                continue
            seen.add(key)
            frames = [module_of(a, proc.modules) for a in (event.stacktrace or [])]
            ours = [f for f in frames if f.lower().startswith('edpp-host.exe+')]
            print(f'pid {proc.pid} {proc.image_path} ({proc.user}, {proc.integrity}): {event.operation} {event.path}')
            print(f'  edpp-host frames: {len(ours)} of {len(frames)}')
            for i, frame in enumerate(frames):
                print(f'  {i:3} {frame}')
            # Version, PE timestamp and image size: the symbol server key of
            # each module, to resolve the offsets against public symbols.
            named = {f.split('+')[0].lower() for f in frames}
            for m in proc.modules:
                name = m.path.rsplit('\\', 1)[-1]
                if name.lower() in named and not name.lower().startswith('edpp-host'):
                    print(f'  module {name} {m.version} timestamp {m.timestamp:08X} size {m.size:X}')
    print(f'{unreadable} of {len(reader)} events not decoded by procmon-parser')
    # A few odd events are the parser's; many mean it cannot read this log.
    if unreadable * 100 > len(reader):
        sys.exit('more than 1% of the events could not be decoded')


if __name__ == '__main__':
    main()
