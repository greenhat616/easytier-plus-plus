#!/bin/bash
# Run in the fresh staging directory rendered by xtask.
set -euo pipefail
umask 022
version=$1
output="../$2"
src=$(dirname "$0")
base="service/Library/Application Support/easytierpp"
app="gui/Easytier++.app"
chmod 755 scripts/{preinstall,postinstall} "$base"/edpp-{host,ctl} "$app/Contents/MacOS/edpp-ui"
chmod 555 "$base/cores" "$base"/cores/* "$base"/cores/*/easytier-core
chmod 644 service/Library/LaunchDaemons/edpp-host.plist "$base"/package-*
plutil -lint "$app/Contents/Info.plist" service/Library/LaunchDaemons/edpp-host.plist

# Embed the cleanup script in a Mach-O so its signature survives packaging
# (standalone script signatures use extended attributes).
xxd -i uninstall > uninstall.h
clang -Wall -Werror -I. "$src/uninstall.c" -o "$base/uninstall"
# Fail before packaging if the build stamp disagrees with the installer.
[[ $("$base/edpp-host" --version) == "edpp-host $version" ]] || {
    echo "Rebuild the host with ETD_BUILD_VERSION=$version" >&2
    exit 1
}
identity=()
if [[ $3 == sign ]]; then
    : "${ETD_MACOS_APPLICATION:?Developer ID Application identity required}"
    : "${ETD_MACOS_INSTALLER:?Developer ID Installer identity required}"
    : "${ETD_NOTARY_PROFILE:?notarytool Keychain profile required}"
    for file in "$app" "$base"/{edpp-host,edpp-ctl,uninstall}; do
        codesign --force --timestamp --options runtime --sign "$ETD_MACOS_APPLICATION" "$file"
        codesign --verify --strict "$file"
    done
    # Re-signing the upstream executable would invalidate cores.lock.
    codesign --verify --strict "$base"/cores/*/easytier-core
    identity=(--sign "$ETD_MACOS_INSTALLER" --timestamp)
fi

# The installed CLI need not exist for a standalone/legacy installation.
cp "$base/edpp-ctl" scripts/edpp-ctl
pkgbuild --root service --install-location / --ownership recommended --scripts scripts \
    --version "$version" --identifier org.easytier.easytierpp.service service.pkg
pkgbuild --analyze --root gui components.plist
/usr/libexec/PlistBuddy -c 'Set :0:BundleIsRelocatable false' \
    -c 'Set :0:BundleIsVersionChecked false' -c 'Set :0:BundleOverwriteAction upgrade' components.plist
pkgbuild --root gui --install-location /Applications --ownership recommended \
    --component-plist components.plist --version "$version" --identifier org.easytier.easytierpp.gui gui.pkg
productbuild --synthesize --package service.pkg --package gui.pkg Distribution
sed -i '' '/<installer-gui-script/a\
    <title>Easytier++</title>\
    <domains enable_anywhere="false" enable_currentUserHome="false" enable_localSystem="true"/>
' Distribution
productbuild --distribution Distribution --package-path . ${identity[@]+"${identity[@]}"} "$output"
if [[ $3 == sign ]]; then
    pkgutil --check-signature "$output"
    xcrun notarytool submit "$output" --keychain-profile "$ETD_NOTARY_PROFILE" --wait
    xcrun stapler staple "$output"
    xcrun stapler validate "$output"
    spctl --assess --type install "$output"
fi
shasum -a 256 "$output"
