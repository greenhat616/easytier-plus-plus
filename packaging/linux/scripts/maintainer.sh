#!/bin/sh
# Rendered for each nfpm scriptlet. ALPM runs stop before file replacement.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
FORMAT=@FORMAT@
HOOK=@HOOK@
BUILD=@BUILD@
HOST=/usr/lib/easytierpp/edpp-host
CTL=/usr/lib/easytierpp/edpp-ctl
UNIT=edpp-host.service
VENDOR=/usr/lib/systemd/system/$UNIT
MARKER=/usr/lib/easytierpp/package-managed-service
LOCAL=/usr/local/lib/easytierpp/edpp-host
OLD=/usr/local/lib/easytier-desk/etd-host
MAINT=/var/lib/easytierpp-maintenance
RECORD=$MAINT/package-gid
POLICY=$MAINT/package-policy
DROPINS=/etc/systemd/system/edpp-host.service.d
GUARD=$DROPINS/zz-easytierpp-transaction.conf

fail() {
    echo "easytierpp: $*" >&2
    exit 1
}

# Only the product directories and images are package inputs. System
# ancestors may be symlinks or writable by the distribution's admin group.
owned() {
    [ ! -L "$1" ] && [ "$(stat -c %u "$1")" = 0 ] &&
        [ $((0$(stat -c %a "$1") & 022)) = 0 ]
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

# Drop-ins may change policy. A replacement fragment is a different unit.
package_unit() {
    owned /usr/lib/easytierpp && owned "$HOST" && [ -f "$HOST" ] &&
        owned "$MARKER" && [ -f "$MARKER" ] && [ ! -s "$MARKER" ] &&
        owned "$VENDOR" && [ -f "$VENDOR" ] &&
        grep -Fxq "ExecStart=$HOST run --mode service" "$VENDOR" &&
        [ "$(property LoadState)" = loaded ] &&
        [ "$(property FragmentPath)" -ef "$VENDOR" ]
}

preinstall() {
    if [ -f "$MARKER" ]; then
        if [ "$(property LoadState)" = masked ]; then return; fi
        package_unit || fail "cannot establish package unit ownership"
        systemctl stop "$UNIT"
    fi
}

prepare_maintenance() {
    if [ ! -d "$MAINT" ]; then
        mkdir -m 0700 "$MAINT"
    fi
    owned "$MAINT" || fail "unsafe maintenance directory"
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

# Older ALPM hooks may have left an activation veto. Never unlink an
# administrator's replacement, even at the old package path.
retire_guard() {
    record=$MAINT/package-guard-id
    if [ -f "$record" ] && [ -f "$GUARD" ] && [ ! -L "$GUARD" ] &&
        [ "$(stat -c %d:%i "$GUARD")" = "$(cat "$record")" ]; then
        rm "$GUARD" "$record"
    elif [ -e "$GUARD" ]; then
        echo "easytierpp: keeping unverified administrator drop-in" >&2
    fi
    rm -f "$MAINT/arch-minimum" "$MAINT/package-removing"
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
    owned "${legacy%/*}" && owned "$legacy" && owned "${journal%/*}" && owned "$journal" ||
        fail "unsafe previous installation"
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
        activity=$(property ActiveState "$name")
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

ensure_group() {
    if group_id >/dev/null; then return; fi
    # Do not use -f: only a successful creation grants removal authority.
    groupadd --system easytierpp
    gid=$(group_id)
    save_record "$RECORD" "$gid"
}

remove_service() {
    package_unit || {
        echo "easytierpp: leaving unverified or masked service and runtime in place" >&2
        return 0
    }
    systemctl disable --now "$UNIT" || systemctl stop "$UNIT" || return 0
    "$HOST" cleanup-runtime || {
        echo "easytierpp: runtime cleanup incomplete, retaining group" >&2
        return 0
    }
    if owned "$MAINT" && [ -f "$RECORD" ] && owned "$RECORD"; then
        if gid=$(group_id) && [ -n "$gid" ] && [ "$gid" = "$(cat "$RECORD")" ]; then
            groupdel easytierpp || return 0
        fi
        rm -f "$RECORD" || :
    fi
}

start_service() {
    package_unit || fail "cannot establish package unit ownership"
    systemctl start "$UNIT"
    attempts=30
    while [ "$attempts" -gt 0 ]; do
        if status=$("$CTL" --host service --timeout 2 status 2>/dev/null); then
            case "$status" in
                "host: service, serving (build $BUILD, "*)
                    return ;;
            esac
        fi
        attempts=$((attempts - 1))
        sleep 1
    done
    package_unit && systemctl stop "$UNIT"
    fail "service did not report build $BUILD and serving; repair and retry"
}

configure() {
    owned /usr/lib/easytierpp && owned "$HOST" && owned "$CTL" || fail "unsafe package image"
    prepare_maintenance
    retire_guard
    wanted=disabled
    if [ "$FORMAT" != arch ] && [ ! -e "$MAINT/packaged-runtime.json" ] && [ "$1" = install ]; then
        wanted=enabled
    fi
    replace_legacy "$OLD" easytier-desk-host.service /var/lib/easytier-desk-maintenance/lifecycle.json
    replace_legacy "$LOCAL" "$UNIT" "$MAINT/lifecycle.json"
    systemctl daemon-reload
    ensure_group
    current=$(policy "$UNIT")
    case "$current" in
        masked*) rm -f "$POLICY"; return ;;
    esac
    package_unit || fail "cannot establish package unit ownership"
    run=$current
    if [ -e "$POLICY" ]; then
        owned "$POLICY" || fail "unsafe policy record"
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
    case "$run" in
        active|enabled|enabled-runtime) start_service ;;
        *) echo "easytierpp: service left stopped; to start run systemctl start $UNIT" ;;
    esac
    rm -f "$POLICY"
}

if [ ! -d /run/systemd/system ]; then
    case "$HOOK" in
        postinstall|posttrans|postupgrade)
            if [ -d "$MAINT" ] && owned "$MAINT"; then retire_guard; fi ;;
    esac
    echo "easytierpp: systemd is not running; files only, service not started"
    exit 0
fi

# An old rpm's %preun/%postun receive a nonzero remaining instance
# count. Only %posttrans activates the new image, after the old scripts.
case "$FORMAT:$HOOK:${1:-}" in
    arch:preupgrade:*|deb:preinstall:install|deb:preinstall:upgrade|rpm:preinstall:*) preinstall ;;
    deb:postinstall:configure)
        if [ -n "${2:-}" ]; then configure upgrade; else configure install; fi ;;
    rpm:postinstall:*) echo "easytierpp: activation deferred to posttrans" ;;
    rpm:posttrans:*|arch:postinstall:*) configure install ;;
    arch:postupgrade:*) configure upgrade ;;
    deb:preremove:remove|rpm:preremove:0|arch:preremove:*) remove_service || : ;;
    deb:postremove:remove|deb:postremove:purge|rpm:postremove:0|arch:postremove:*)
        systemctl daemon-reload || : ;;
esac
