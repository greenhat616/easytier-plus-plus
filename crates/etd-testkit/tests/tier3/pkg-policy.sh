#!/bin/bash
# Use the real functions without opening the machine lock or touching launchd.
source "$1"
maintenance=$2

# The parent shell must still hold the lock after Perl exits.
(
    acquire_lock "$maintenance/pkg.lock"
    if error=$(acquire_lock "$maintenance/pkg.lock" 2>&1); then
        fail "second maintenance lock succeeded"
    fi
    [[ $error == *"Easytier++: package maintenance busy"* ]] || fail "$error"
)
(acquire_lock "$maintenance/pkg.lock")

launchctl() {
    if [[ $* == "print-disabled system" ]]; then
        printf '%s\n' "$response"
        return "$rc"
    fi
    echo "$*" >> "$maintenance/changes"
}

reject() {
    local rc=$1 response=$2
    if (begin_transaction "$maintenance/intent"); then
        fail "accepted an unknown launchd policy"
    fi
    [[ ! -e $maintenance/changes && ! -e $maintenance/intent ]] ||
        fail "changed launchd or recorded an unknown policy"
}

valid=$'disabled services = {\n    "other" => disabled\n}'
reject 7 "$valid"
reject 0 ""
reject 0 $'disabled services = {\n    "edpp-host" => disabled'
reject 0 $'disabled services = {\n    "edpp-host" => unknown\n}'

rc=0
response=$valid
[[ $(policy) == enabled ]]
response=$'disabled services = {\n    "edpp-host" => disabled\n}'
[[ $(policy) == disabled ]]
