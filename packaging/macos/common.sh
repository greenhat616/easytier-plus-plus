set -euo pipefail
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C HOME=/var/root
umask 022
support='/Library/Application Support'
root="$support/easytierpp"
daemon=/Library/LaunchDaemons
plist="$daemon/edpp-host.plist"
host="$root/edpp-host"
receipt=org.easytier.easytierpp.service

fail() { echo "Easytier++: $*" >&2; exit 2; }
present() { [[ -e $1 || -L $1 ]]; }
trusted() {
    local mode
    [[ ! -L $1 && $(stat -f %u "$1") == 0 ]] || fail "untrusted owner or link: $1"
    mode=$(stat -f %Lp "$1")
    (( (8#$mode & 022) == 0 )) || fail "writable by others: $1"
    # A named allow ACL could bypass the POSIX mode.
    local acl
    acl=$(ls -lde "$1")
    [[ $acl != *" allow "* ]] || fail "unexpected ACL: $1"
}
directory() { [[ -d $1 ]] || fail "missing directory: $1"; trusted "$1"; }
regular() { [[ -f $1 && $(stat -f %l "$1") == 1 ]] || fail "expected regular file: $1"; trusted "$1"; }

lock_package() {
    [[ $EUID == 0 ]] || fail "run as root"
    for parent in /Library "$support" "$daemon"; do directory "$parent"; done

    # Installer serializes product transactions, but the standalone uninstaller
    # can run at any time. Hold the BSD flock via the shell's inherited fd 9.
    # The durable intent bridges the gap between preinstall and postinstall.
    maintenance="$root-maintenance"
    if ! present "$maintenance"; then mkdir -m 700 "$maintenance"; fi
    directory "$maintenance"
    [[ $(stat -f %Lp "$maintenance") == 700 ]] || fail "unsafe maintenance directory"
    lock="$maintenance/pkg.lock"
    if present "$lock"; then regular "$lock"; fi
    acquire_lock "$lock"
    installing="$maintenance/package-installing"
    removing="$maintenance/package-removing"
}

acquire_lock() {
    exec 9>>"$1" || fail "cannot open package maintenance lock"
    /usr/bin/env -i /usr/bin/perl -Mstrict -MFcntl=:flock -MErrno=EWOULDBLOCK -e '
        open(my $fd, ">>&=9") or die "Easytier++: cannot open inherited lock descriptor: $!\n";
        unless (flock($fd, LOCK_EX | LOCK_NB)) {
            die "Easytier++: package maintenance busy\n" if $! == EWOULDBLOCK;
            die "Easytier++: cannot lock package maintenance file: $!\n";
        }
    '
}

policy() {
    local settings
    # Bash clears errexit inside command substitutions. A failed query
    # must not become a successful parse, even if it wrote valid output.
    settings=$(launchctl print-disabled system) || return $?
    awk '
        /^[[:space:]]*$/ { next }
        !opened && /^[[:space:]]*disabled services = \{[[:space:]]*$/ { opened = 1; next }
        !opened || closed { invalid = 1; exit }
        /^[[:space:]]*\}[[:space:]]*$/ { closed = 1; next }
        !/^[[:space:]]*"[^"]+"[[:space:]]*=>[[:space:]]*(enabled|disabled|true|false)[[:space:]]*$/ {
            invalid = 1; exit
        }
        /^[[:space:]]*"edpp-host"/ {
            if (seen++) { invalid = 1; exit }
            disabled = $0 ~ /=>[[:space:]]*(disabled|true)[[:space:]]*$/
        }
        END {
            if (invalid || !closed) exit 2
            print (disabled ? "disabled" : "enabled")
        }
    ' <<< "$settings"
}

begin_transaction() {
    local tmp current
    current=$(policy) || fail "cannot read launchd policy"
    if present "$1"; then
        regular "$1"
        original=$(cat "$1")
        [[ $original == enabled || $original == disabled ]] || fail "invalid launchd policy record"
    else
        original=$current
        tmp=$(mktemp "$maintenance/policy.XXXXXX")
        printf '%s\n' "$original" > "$tmp"
        mv "$tmp" "$1"
    fi
    guard=$1
    trap 'restore_policy' EXIT
    launchctl disable system/edpp-host
    current=$(policy) || fail "cannot verify launchd policy"
    [[ $current == disabled ]] || fail "could not disable edpp-host"
}

restore_launchd() {
    local current
    current=$(policy) || fail "cannot read launchd policy during recovery"
    if [[ $original == enabled && $current == disabled ]]; then
        launchctl enable system/edpp-host
        current=$(policy) || fail "cannot verify restored launchd policy"
    fi
    [[ $current == "$original" ]] || fail "could not restore edpp-host policy"
}

restore_policy() {
    trap - EXIT
    restore_launchd
    rm -f "$guard"
}

# A missing job is normal on retry. Other launchd errors are fatal.
job() {
    local rc
    launchctl print "system/$1" 2>/dev/null && return 0
    rc=$?
    [[ $rc == 113 ]] || fail "launchctl print $1 failed ($rc)"
    return 1
}

verify_job() {
    local label=$1 image=$2 file="$daemon/$1.plist" info
    if present "$file"; then
        regular "$file"
        [[ $(plutil -extract Label raw "$file") == "$label" &&
           $(plutil -extract ProgramArguments.0 raw "$file") == "$image" &&
           $(plutil -extract ProgramArguments.1 raw "$file") == run &&
           $(plutil -extract ProgramArguments.2 raw "$file") == --mode &&
           $(plutil -extract ProgramArguments.3 raw "$file") == service &&
           $(plutil -extract ProgramArguments raw "$file") == 4 ]] ||
            fail "unexpected registration: $file"
    fi
    if info=$(job "$label"); then
        [[ -f $file && $info == *"program = $image"$'\n'* ]] || fail "unexpected loaded job: $label"
        local args
        args=$(awk '/^[[:space:]]*arguments = \{$/ { active=1; next }
            active && /^[[:space:]]*}/ { exit }
            active { sub(/^[[:space:]]+/, ""); print }' <<< "$info")
        [[ $args == "$image"$'\nrun\n--mode\nservice' ]] || fail "unexpected loaded arguments: $label"
    else
        [[ $? == 1 ]] || fail "cannot inspect $label"
    fi
}

job_pid() {
    local info
    if info=$(job "$1"); then
        awk '$1 == "pid" && $2 == "=" {print $3; exit}' <<< "$info"
    else
        [[ $? == 1 ]] || fail "cannot inspect $1"
    fi
}

stop_job() {
    local label=$1 info pid end=$((SECONDS + 60))
    if info=$(job "$label"); then
        pid=$(awk '$1 == "pid" && $2 == "=" {print $3; exit}' <<< "$info")
        [[ -z $pid || $pid =~ ^[1-9][0-9]*$ ]] || fail "unknown PID for $label"
        if [[ $# == 2 && $pid != "${2:-}" ]]; then fail "job changed during verification: $label"; fi
        if [[ $# == 2 && -n $pid ]]; then
            if [[ $label == edpp-host ]]; then live_image "$pid" "$host"
            else live_image "$pid" "$legacy/etd-host"; fi
        fi
        launchctl bootout "system/$label" || fail "bootout failed for $label"
        while job "$label" >/dev/null || { [[ -n $pid ]] && kill -0 "$pid" 2>/dev/null; }; do
            (( SECONDS < end )) || fail "timed out stopping $label"
            sleep 1
        done
    else
        [[ $? == 1 && -z ${2:-} ]] || fail "job disappeared or cannot be inspected: $label"
    fi
}
