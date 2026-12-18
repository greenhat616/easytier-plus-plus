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

[[ $EUID == 0 ]] || fail "run as root"
for parent in /Library "$support" "$daemon"; do directory "$parent"; done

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
           $(plutil -extract ProgramArguments.3 raw "$file") == service ]] ||
            fail "unexpected registration: $file"
    fi
    if info=$(job "$label"); then
        [[ -f $file && $info == *"program = $image"$'\n'* ]] || fail "unexpected loaded job: $label"
    else
        [[ $? == 1 ]] || fail "cannot inspect $label"
    fi
}

stop_job() {
    local label=$1 info pid end=$((SECONDS + 60))
    if info=$(job "$label"); then
        pid=$(awk '$1 == "pid" && $2 == "=" {print $3; exit}' <<< "$info")
        [[ -z $pid || $pid =~ ^[1-9][0-9]*$ ]] || fail "unknown PID for $label"
        launchctl bootout "system/$label" || fail "bootout failed for $label"
        while job "$label" >/dev/null || { [[ -n $pid ]] && kill -0 "$pid" 2>/dev/null; }; do
            (( SECONDS < end )) || fail "timed out stopping $label"
            sleep 1
        done
    else
        [[ $? == 1 ]] || fail "cannot inspect $label"
    fi
}
