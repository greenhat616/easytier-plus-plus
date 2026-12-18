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
PENDING=$MAINT/package-gid.pending
POLICY=$MAINT/package-policy
REMOVING=$MAINT/package-removing
MINIMUM=$MAINT/arch-minimum
DROPINS=/etc/systemd/system/edpp-host.service.d
GUARD=$DROPINS/zz-easytierpp-transaction.conf
GUARD_ID=$MAINT/package-guard-id
DIR_ID=$MAINT/package-dropin-dir-id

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
    # GNU version sort orders ~ before the end of a release number.
    printf '%s\n' "$1" "$BUILD" | tr '-' '~' | sort -VC ||
        fail "refusing downgrade from $1 to $BUILD"
}

property() {
    systemctl show "${2:-$UNIT}" --value --property="$1"
}

policy() {
    state=$(systemctl is-enabled "$1" 2>/dev/null) || :
    case "$state" in
        enabled|enabled-runtime|disabled|masked|masked-runtime) echo "$state" ;;
        *) fail "cannot determine enable policy for $1" ;;
    esac
}

# Check the manager's effective command, not just the vendor file. A
# running process must still be the same inode we are about to version.
verify_unit() {
    fragment=$(property FragmentPath "$1")
    # Ubuntu 22.04 can report the merged-/usr vendor unit through /lib.
    # Accept only that spelling, never an alias of a legacy /etc unit.
    if [ "$fragment" != "$2" ]; then
        [ "$2" = "$VENDOR" ] && [ "$fragment" = "/lib/systemd/system/$UNIT" ] &&
            [ /lib -ef /usr/lib ] && [ "$fragment" -ef "$VENDOR" ] ||
            fail "unexpected $1 fragment (expected $2, got ${fragment:-empty})"
    fi
    start=$(property ExecStart "$1")
    case "$start" in
        *"} {"*) fail "multiple ExecStart commands" ;;
        "{ path=$3 ; argv[]=$3 run --mode service ; "*) ;;
        *) fail "unexpected $1 ExecStart" ;;
    esac
    activity=$(property ActiveState "$1")
    pid=$(property MainPID "$1")
    case "$activity:$pid" in
        inactive:0|failed:0) return ;;
        active:0) fail "$1 lacks a main process" ;;
        active:*)
            [ "/proc/$pid/exe" -ef "$3" ] &&
                [ "$(tr '\000' ' ' < "/proc/$pid/cmdline")" = "$3 run --mode service " ] &&
                [ "$(property MainPID "$1")" = "$pid" ] ||
                fail "$1 running process does not match installed image" ;;
        *) fail "$1 is changing state; retry" ;;
    esac
}

stop_service() {
    systemctl stop "$UNIT" || fail "cannot stop $UNIT"
    [ "$(property ActiveState)" = inactive ] && [ "$(property MainPID)" = 0 ] ||
        fail "$UNIT did not stop cleanly"
}

prepare_maintenance() {
    if [ ! -d "$MAINT" ]; then
        mkdir -m 0700 "$MAINT"
    fi
    protected "$MAINT"
    [ "$(stat -c %a "$MAINT")" = 700 ] || fail "unsafe maintenance directory"
}

# Publish complete records before the irreversible step. Retrying never
# treats a partially written policy or gid as authority.
save_record() {
    prepare_maintenance
    tmp=$(mktemp "$MAINT/.package-XXXXXX")
    printf '%s\n' "$2" > "$tmp"
    mv -T "$tmp" "$1"
}

# Keep an independent guard in /etc across vendor unit replacement and
# reboots. The assertion must block before any service command runs.
# Never overwrite an admin file, or unlink a replacement on recovery.
check_guard() {
    protected "$GUARD_ID"
    protected "$GUARD"
    [ "$(stat -c %d:%i "$GUARD")" = "$(cat "$GUARD_ID")" ] ||
        fail "transaction drop-in replaced"
}

verify_activation_block() {
    # A mask already blocks activation and hides all unit assertions.
    # Never unmask an administrator's unit to inspect it.
    effective=$(systemctl show "$UNIT" -p LoadState -p Asserts)
    case "$(printf '%s\n' "$effective" | sed -n 's/^LoadState=//p')" in
        masked) return ;;
        loaded) ;;
        *) fail "cannot verify $UNIT activation policy" ;;
    esac

    # systemctl may render Asserts as [unprintable]. Read that same property
    # as a(sbbsi) from PID 1: name, trigger, negate, path, last result.
    # Require a mandatory (not OR-triggered), negated existence assertion.
    # SuccessExitStatus can override ExecCondition results, never this test.
    assertions=$(busctl --system get-property org.freedesktop.systemd1 \
        /org/freedesktop/systemd1/unit/edpp_2dhost_2eservice org.freedesktop.systemd1.Unit Asserts)
    required=" \"AssertPathExists\" false true \"$GUARD\" "
    case "$assertions " in
        'a(sbbsi) '*"$required"[01]' '*|'a(sbbsi) '*"$required"'-1 '*) ;;
        *) fail "systemd did not load the transaction assertion" ;;
    esac
    case "$(property ExecCondition)" in
        *"{ path=/usr/bin/false ; argv[]=/usr/bin/false ; ignore_errors=no ; "*) ;;
        *) fail "systemd did not load the transaction guard" ;;
    esac
}

block_activation() {
    if [ ! -d "$DROPINS" ]; then
        mkdir -m 0755 "$DROPINS"
        save_record "$DIR_ID" "$(stat -c %d:%i "$DROPINS")"
    fi
    protected "$DROPINS"
    if [ ! -e "$GUARD" ] && [ ! -L "$GUARD" ]; then
        conf=$(mktemp "$DROPINS/.transaction-XXXXXX")
        # Fail before systemd creates RuntimeDirectory.
        printf '[Unit]\nAssertPathExists=!%s\n[Service]\nExecCondition=/usr/bin/false\n' "$GUARD" > "$conf"
        chmod 0644 "$conf"
        save_record "$GUARD_ID" "$(stat -c %d:%i "$conf")"
        ln -T "$conf" "$GUARD"
        rm "$conf"
    fi
    check_guard
    if [ -d /run/systemd/system ]; then
        systemctl daemon-reload
        verify_activation_block
    fi
}

unblock_if_safe() {
    if [ -e "$MINIMUM" ] || [ -e "$REMOVING" ]; then
        return
    fi
    if [ -e "$GUARD_ID" ]; then
        if [ -e "$GUARD" ] || [ -L "$GUARD" ]; then
            check_guard
            rm "$GUARD"
        fi
        rm "$GUARD_ID"
        if [ -d /run/systemd/system ]; then
            systemctl daemon-reload
        fi
    fi
    if [ -e "$DIR_ID" ]; then
        protected "$DIR_ID"
        if [ -d "$DROPINS" ] && [ "$(stat -c %d:%i "$DROPINS")" = "$(cat "$DIR_ID")" ]; then
            rmdir --ignore-fail-on-non-empty "$DROPINS"
        fi
        rm "$DIR_ID"
    fi
}

check_previous() {
    if [ ! -e "$1" ] && [ ! -L "$1" ]; then
        return
    fi
    if [ -d /run/systemd/system ]; then
        if [ "$1" = "$HOST" ]; then
            if [ -f /usr/lib/easytierpp/package-managed-service ]; then
                current=$(policy "$UNIT")
                case "$current" in
                    masked*) ;;
                    *) verify_unit "$UNIT" "$VENDOR" "$HOST" ;;
                esac
            fi
        elif [ -f "/etc/systemd/system/$2" ]; then
            verify_unit "$2" "/etc/systemd/system/$2" "$1"
        elif [ ! -f "$POLICY" ] || [ "$(property MainPID "$2")" != 0 ]; then
            fail "cannot identify the old $2 installation"
        fi
    fi
    previous=$(version "$1")
    no_downgrade "$previous"
}

preinstall() {
    check_previous "$OLD" easytier-desk-host.service
    check_previous "$LOCAL" "$UNIT"
    check_previous "$HOST" "$UNIT"
    if [ -d /run/systemd/system ] && [ -f /usr/lib/easytierpp/package-managed-service ]; then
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
    check_previous "$legacy" "$name"
    protected "$journal"
    [ -f "$journal" ] || fail "repair the previous installation first"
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
    if [ ! -e "$POLICY" ]; then
        enabled=$(policy "$name")
        save_record "$POLICY" "$enabled:$activity"
    fi
    "$legacy" uninstall || fail "previous uninstall incomplete; repair and retry"
    [ ! -e "$folder" ] && [ ! -e "$journal" ] && [ ! -e "/etc/systemd/system/$name" ] ||
        fail "previous installation is still present"
}

# Only delete a group whose creation and numeric identity we recorded.
group_id() {
    entry=$(getent group easytierpp) || return "$?"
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
    # Like the CLI installer, reserve a concrete unused gid first. Never
    # adopt an existing group by name when recovering from interruption.
    if [ ! -e "$PENDING" ]; then
        if group_id >/dev/null; then
            fail "easytierpp group already exists"
        else
            [ "$?" = 2 ] || fail "cannot look up service group"
        fi
        gid=60000
        while getent group "$gid" >/dev/null; do
            gid=$((gid + 1))
            [ "$gid" -lt 65000 ] || fail "no free service gid"
        done
        save_record "$PENDING" "$gid"
    fi
    protected "$PENDING"
    gid=$(cat "$PENDING")
    if observed=$(group_id); then
        [ "$observed" = "$gid" ] || fail "group differs from reserved identity"
    else
        [ "$?" = 2 ] || fail "cannot look up service group"
        groupadd --system --gid "$gid" easytierpp
    fi
    mv -T "$PENDING" "$RECORD"
    check_group
}

remove_group() {
    for record in "$RECORD" "$PENDING"; do
        if [ -e "$record" ]; then
            protected "$record"
            if observed=$(group_id); then
                [ "$observed" = "$(cat "$record")" ] || fail "service group changed"
                groupdel easytierpp
            else
                [ "$?" = 2 ] || fail "cannot look up service group"
            fi
            rm "$record"
        fi
    done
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
    if [ -e "$MINIMUM" ]; then
        protected "$MINIMUM"
        minimum=$(cat "$MINIMUM")
        no_downgrade "$minimum"
    fi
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
        masked*) ensure_group; rm -f "$POLICY" "$MINIMUM"; unblock_if_safe; return ;;
    esac
    verify_unit "$UNIT" "$VENDOR" "$HOST"
    [ ! -e "$REMOVING" ] || fail "retry the interrupted removal first"
    ensure_group
    run=$current
    if [ -e "$POLICY" ]; then
        protected "$POLICY"
        saved=$(cat "$POLICY")
        wanted=${saved%:*}
        run=${saved#*:}
    elif [ "$current" = disabled ]; then
        run=$wanted
    fi
    if [ "$current" = disabled ]; then
        case "$wanted" in
            enabled) systemctl enable "$UNIT" ;;
            enabled-runtime) systemctl enable --runtime "$UNIT" ;;
        esac
    fi
    rm -f "$MINIMUM"
    unblock_if_safe
    case "$run" in
        active|enabled|enabled-runtime) start_service ;;
        *) echo "easytierpp: service left stopped; to start run systemctl start $UNIT" ;;
    esac
    rm -f "$POLICY"
}

remove_service() {
    systemctl daemon-reload
    state=$(policy "$UNIT")
    case "$state" in
        masked*) ;;
        *) verify_unit "$UNIT" "$VENDOR" "$HOST" ;;
    esac
    # Retain the guard through postrm's daemon-reload.
    # On a rejected removal the admin's enable links have not been changed.
    save_record "$REMOVING" "$BUILD"
    trap 'rm -f "$REMOVING"; unblock_if_safe' EXIT
    block_activation
    stop_service
    [ "$(version "$HOST")" = "$BUILD" ] || fail "repair the package before removal"
    "$HOST" cleanup-runtime || fail "runtime cleanup incomplete; keep credentials and retry removal"
    remove_group
    case "$state" in
        enabled) systemctl disable "$UNIT" ;;
        enabled-runtime) systemctl disable --runtime "$UNIT" ;;
    esac
    trap - EXIT
}

# Unlike .INSTALL, this ALPM hook can abort. Publish the floor before
# stopping and keep it across reboots and repeated forced downgrades.
arch_preupgrade() {
    check_previous "$HOST" "$UNIT"
    [ -n "${previous:-}" ] || fail "repair missing package image"
    if [ ! -e "$MINIMUM" ]; then
        save_record "$MINIMUM" "$previous"
        trap 'rm -f "$MINIMUM"; unblock_if_safe' EXIT
    fi
    block_activation
    if [ -d /run/systemd/system ]; then stop_service; fi
    trap - EXIT
}

# Check disk versions even when installing into an offline root.
case "$FORMAT:$HOOK:${1:-}" in
    deb:preinstall:install|deb:preinstall:upgrade|rpm:preinstall:*) preinstall ;;
    arch:postupgrade:*)
        # pacman supplies versions only after unpacking. A release predating
        # the ALPM hook has no floor, so also check the previous pkgver.
        if [ ! -e "$MINIMUM" ]; then
            prior=$(printf '%s\n' "${2%-*}" | sed -E 's/(beta|rc)/-\1/')
            if ! printf '%s\n' "$prior" "$BUILD" | tr '-' '~' | sort -VC; then
                save_record "$MINIMUM" "$prior"
                block_activation
                fail "refusing downgrade from $prior to $BUILD"
            fi
        fi ;;
esac

if [ ! -d /run/systemd/system ]; then
    case "$FORMAT:$HOOK:${1:-}" in
        arch:preupgrade:*)
            # Preserve boot protection when updating a previously active
            # system offline. A file-only container has no runtime record.
            if [ -e "$RECORD" ]; then arch_preupgrade; fi ;;
        arch:postupgrade:*)
            if [ -e "$MINIMUM" ]; then
                protected "$MINIMUM"
                minimum=$(cat "$MINIMUM")
                no_downgrade "$minimum"
                [ "$(version "$HOST")" = "$BUILD" ] || fail "package build mismatch"
                rm "$MINIMUM"
                unblock_if_safe
            fi ;;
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
    arch:preupgrade:*) arch_preupgrade ;;
    deb:postinstall:configure)
        if [ -n "${2:-}" ]; then configure upgrade; else configure install; fi ;;
    rpm:postinstall:*) echo "easytierpp: activation deferred to posttrans" ;;
    rpm:posttrans:*|arch:postinstall:*) configure install ;;
    arch:postupgrade:*) configure upgrade ;;
    deb:preremove:remove|rpm:preremove:0|arch:preremove:*) remove_service ;;
    deb:postremove:remove|deb:postremove:purge|rpm:postremove:0|arch:postremove:*)
        systemctl daemon-reload
        rm -f "$REMOVING" "$POLICY" "$MINIMUM"
        unblock_if_safe ;;
esac
