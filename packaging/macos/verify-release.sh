#!/bin/bash
# Run on the fresh smoke runner, without access to the signing keychain.
set -euo pipefail
pkg=$1
app=$2
bin=$3
offline() {
    /usr/bin/sandbox-exec -p '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))' "$@"
}
signature=$(offline /usr/sbin/pkgutil --check-signature "$pkg")
[[ $signature == *"Developer ID Installer:"* ]]
for item in "$app" "$bin"/{edpp-host,edpp-ctl,uninstall}; do
    offline /usr/bin/codesign --verify --strict \
        -R='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$item"
done
# Check the attached ticket and Gatekeeper verdict separately from the
# local signature checks. These tools may consult Apple services.
/usr/bin/xcrun stapler validate "$pkg"
/usr/sbin/spctl --assess --type install --ignore-cache --verbose "$pkg"
