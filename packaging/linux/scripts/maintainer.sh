#!/bin/sh
# Rendered once for each nfpm scriptlet. pacman ignores .INSTALL failures,
# so its blocking stop and cleanup run as ALPM PreTransaction hooks.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
FORMAT=@FORMAT@
HOOK=@HOOK@
BUILD=@BUILD@
HOST=/usr/lib/easytierpp/edpp-host
CTL=/usr/lib/easytierpp/edpp-ctl
UNIT=edpp-host.service
VENDOR=/usr/lib/systemd/system/edpp-host.service
LOCAL=/usr/local/lib/easytierpp/edpp-host
OLD=/usr/local/lib/easytier-desk/etd-host
MAINT=/var/lib/easytierpp-maintenance
RECORD=$MAINT/package-gid

fail() {
    echo "easytierpp: $*" >&2
    exit 1
}

# Walk every component before running a previous installation as root.
protected() {
    component=$1
    while :; do
        [ ! -L "$component" ] && [ "$(stat -c %u "$component")" = 0 ] &&
            [ $((0$(stat -c %a "$component") & 022)) = 0 ] ||
            fail "unsafe ownership or permissions on $component"
        [ "$component" != / ] || break
        component=${component%/*}
        component=${component:-/}
    done
}

version() {
    protected "$1"
    [ -f "$1" ] && [ -x "$1" ] || fail "missing executable $1"
    reported=$("$1" --version) || fail "cannot read version from $1"
    number=${reported#* }
    case "$reported" in
        "edpp-host $number"|"etd-host $number") ;;
        *) fail "unexpected version from $1" ;;
    esac
    echo "$number" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-(beta|rc)\.[0-9]+)?$' ||
        fail "unrecognised version from $1"
    echo "$number"
}

no_downgrade() {
    prior=$(version "$1")
    # GNU version sort orders ~ before the end of a release number.
    printf '%s\n' "$prior" "$BUILD" | tr '-' '~' | sort -VC ||
        fail "refusing downgrade from $prior to $BUILD"
}

property() {
    systemctl show "$UNIT" --value --property="$1"
}

policy() {
    state=$(systemctl is-enabled "$1" 2>/dev/null) || :
    case "$state" in
        enabled|enabled-runtime|disabled|masked|masked-runtime) echo "$state" ;;
        *) fail "cannot determine enable policy for $1" ;;
    esac
}

verify_unit() {
    [ "$(property FragmentPath)" = "$VENDOR" ] || fail "unexpected $UNIT fragment"
    start=$(property ExecStart)
    case "$start" in
        *"} {"*) fail "multiple ExecStart commands" ;;
        "{ path=$HOST ; argv[]=$HOST run --mode service ; "* ) ;;
        *) fail "unexpected $UNIT ExecStart" ;;
    esac
}

stop_service() {
    systemctl stop "$UNIT" || fail "cannot stop $UNIT"
    [ "$(property ActiveState)" = inactive ] && [ "$(property MainPID)" = 0 ] ||
        fail "$UNIT did not stop cleanly"
}

preinstall() {
    for previous in "$OLD" "$LOCAL" "$HOST"; do
        if [ -e "$previous" ] || [ -L "$previous" ]; then
            no_downgrade "$previous"
        fi
    done
    if [ -f /usr/lib/easytierpp/package-managed-service ]; then
        current=$(policy "$UNIT")
        case "$current" in
            masked*) ;;
            *) verify_unit ;;
        esac
        stop_service
    fi
}

# The legacy uninstaller checks the journal and exact unit, takes its own
# maintenance lock, stops the service and reclaims the exclusive installation.
replace_legacy() {
    legacy=$1
    name=$2
    journal=$3
    if [ ! -e "$legacy" ] && [ ! -L "$legacy" ] && [ ! -e "$journal" ]; then
        return
    fi
    no_downgrade "$legacy"
    protected "$journal"
    [ -f "$journal" ] || fail "repair the previous installation first"
    if [ -f "/etc/systemd/system/$name" ]; then
        wanted=$(policy "$name")
    fi
    # The legacy host removes its exclusive tree recursively. Never
    # hand it a directory with unrelated administrator files alongside.
    folder=${legacy%/*}
    for item in "$folder"/* "$folder"/.[!.]* "$folder"/..?*; do
        if [ -e "$item" ] || [ -L "$item" ]; then
            case "$item" in
                "$legacy"|"$legacy.prev"|"$legacy.new"|"$folder/cores") ;;
                *) fail "move unrelated files out of $folder before retrying" ;;
            esac
        fi
    done
    "$legacy" uninstall || fail "previous uninstall incomplete; repair and retry"
    [ ! -e "$folder" ] && [ ! -e "$journal" ] && [ ! -e "/etc/systemd/system/$name" ] ||
        fail "previous installation is still present"
}

# Only delete a group whose creation and numeric identity we recorded.
group_id() {
    entry=$(getent group easytierpp) || return 1
    echo "$entry" | cut -d: -f3
}

check_group() {
    protected "$RECORD"
    gid=$(group_id) || fail "service group is missing"
    [ -n "$gid" ] && [ "$gid" = "$(cat "$RECORD")" ] || fail "service group changed"
}

ensure_group() {
    if [ -e "$RECORD" ]; then
        check_group
        return
    fi
    if [ ! -d "$MAINT" ]; then
        mkdir -m 0700 "$MAINT"
    fi
    protected "$MAINT"
    [ "$(stat -c %a "$MAINT")" = 700 ] || fail "unsafe maintenance directory"
    groupadd --system easytierpp || fail "cannot create a dedicated easytierpp group"
    gid=$(group_id)
    (umask 077; set -C; echo "$gid" > "$RECORD")
    check_group
}

start_service() {
    systemctl start "$UNIT"
    attempts=30
    while [ "$attempts" -gt 0 ]; do
        if status=$("$CTL" --host service --timeout 2 status 2>/dev/null); then
            case "$status" in
                "host: service, serving (build $BUILD, "*)
                    pid=$(property MainPID)
                    [ "$(readlink "/proc/$pid/exe")" = "$HOST" ] || fail "unexpected service image"
                    return ;;
            esac
        fi
        attempts=$((attempts - 1))
        sleep 1
    done
    stop_service
    fail "service did not report build $BUILD and serving; repair and retry"
}

configure() {
    [ "$(version "$HOST")" = "$BUILD" ] || fail "package build mismatch"
    marker=/usr/lib/easytierpp/package-managed-service
    protected "$marker"
    [ -f "$marker" ] && [ ! -s "$marker" ] || fail "invalid package marker"
    protected "$CTL"
    wanted=disabled
    if [ "$FORMAT" != arch ] && [ ! -e "$RECORD" ] && [ "$1" = install ]; then
        wanted=enabled
    fi
    replace_legacy "$OLD" easytier-desk-host.service /var/lib/easytier-desk-maintenance/lifecycle.json
    replace_legacy "$LOCAL" "$UNIT" "$MAINT/lifecycle.json"
    systemctl daemon-reload
    [ "$(systemctl show easytier-desk-host.service --property=LoadState --value)" = not-found ] ||
        fail "legacy service still registered"
    current=$(policy "$UNIT")
    case "$current" in
        masked*) ensure_group; return ;;
    esac
    verify_unit
    ensure_group
    if [ "$current" = disabled ]; then
        case "$wanted" in
            enabled) systemctl enable "$UNIT" ;;
            enabled-runtime) systemctl enable --runtime "$UNIT" ;;
            *) echo "easytierpp: service disabled; to start run systemctl enable --now $UNIT"; return ;;
        esac
    fi
    start_service
}

remove_service() {
    state=$(policy "$UNIT")
    case "$state" in
        masked*) ;;
        *) verify_unit ;;
    esac
    stop_service
    [ "$(version "$HOST")" = "$BUILD" ] || fail "repair the package before removal"
    "$HOST" cleanup-runtime || fail "runtime cleanup incomplete; keep credentials and retry removal"
    case "$state" in
        enabled) systemctl disable "$UNIT" ;;
        enabled-runtime) systemctl disable --runtime "$UNIT" ;;
    esac
    if [ -e "$RECORD" ]; then
        check_group
        groupdel easytierpp
        rm "$RECORD"
    fi
}

if [ ! -d /run/systemd/system ]; then
    case "$FORMAT:$HOOK:${1:-}" in
        deb:preremove:remove|rpm:preremove:0|arch:preremove:*)
            if [ -e "$RECORD" ] || [ -e "$MAINT/packaged-runtime.json" ]; then
                fail "systemd is not running; retry removal on the booted system"
            fi ;;
    esac
    echo "easytierpp: systemd is not running; files only, service not started"
    exit 0
fi

# An old rpm's %preun/%postun receive a nonzero remaining instance
# count. Only %posttrans activates the new image, after the old scripts.
case "$FORMAT:$HOOK:${1:-}" in
    deb:preinstall:install|deb:preinstall:upgrade|rpm:preinstall:*) preinstall ;;
    arch:preupgrade:*) stop_service ;;
    deb:postinstall:configure)
        if [ -n "${2:-}" ]; then configure upgrade; else configure install; fi ;;
    rpm:postinstall:*) echo "easytierpp: activation deferred to posttrans" ;;
    rpm:posttrans:*|arch:postinstall:*) configure install ;;
    arch:postupgrade:*)
        # ALPM only passes versions here, after unpacking. Never launch
        # the downgraded image. The administrator must reinstall the newer one.
        printf '%s\n' "$2" "$1" | sed -E 's/(beta|rc)/~\1/' | sort -VC ||
            fail "downgrade unsupported; reinstall $2"
        configure upgrade ;;
    deb:preremove:remove|rpm:preremove:0|arch:preremove:*) remove_service ;;
    deb:postremove:remove|deb:postremove:purge|rpm:postremove:0|arch:postremove:*)
        systemctl daemon-reload ;;
esac
