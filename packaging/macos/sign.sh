#!/bin/bash
# Run after building xtask and the release binaries. Keep credentials out of Cargo.
set -euo pipefail
umask 077
: "${APPLE_TEAM_ID:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_ISSUER_ID:?}"
# Save the user search order before create-keychain can change it.
# macOS Bash lacks mapfile. Read one quoted path per line, including spaces.
original=()
paths=$(security list-keychains -d user | sed -E 's/^[[:space:]]*"//; s/"[[:space:]]*$//')
while IFS= read -r path; do
  if [[ -n $path ]]; then original+=("$path"); fi
done <<< "$paths"
tmp=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/signing.XXXXXX")
keychain="$tmp/signing.keychain-db"
cleanup() {
  # With no original entries, -s alone restores an empty list. Bash 3.2
  # needs the + expansion for an empty array under nounset.
  security list-keychains -d user -s ${original[@]+"${original[@]}"} ||
    echo "::warning::Could not restore keychain search list"
  security delete-keychain "$keychain" || true
  rm -rf "$tmp"
}
trap cleanup EXIT
password=$(openssl rand -hex 32)
if [[ ${GITHUB_ACTIONS:-} == true ]]; then echo "::add-mask::$password"; fi
printf '%s' "$APPLE_CERTIFICATE_BASE64" | base64 -D > "$tmp/identity.p12"
printf '%s' "$APPLE_API_KEY_BASE64" | base64 -D > "$tmp/AuthKey.p8"
unset APPLE_CERTIFICATE_BASE64 APPLE_API_KEY_BASE64
security create-keychain -p "$password" "$keychain"
# codesign also consults the user search list with --keychain.
search=("$keychain")
if (( ${#original[@]} )); then search+=("${original[@]}"); fi
security list-keychains -d user -s "${search[@]}"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$tmp/identity.p12" -k "$keychain" -P "$APPLE_CERTIFICATE_PASSWORD" \
    -T /usr/bin/codesign -T /usr/bin/productbuild -T /usr/bin/productsign
unset APPLE_CERTIFICATE_PASSWORD
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
unset password
rm "$tmp/identity.p12"

# Installer certificates do not satisfy the codesigning policy.
application=$(security find-identity -v -p codesigning "$keychain" | awk '/"Developer ID Application: / {print $2}')
installer=$(security find-identity -v -p basic "$keychain" | awk '/"Developer ID Installer: /')
installer_sha=$(awk '{print $2}' <<< "$installer")
for fingerprint in "$application" "$installer_sha"; do
    [[ $fingerprint =~ ^[A-Fa-f0-9]{40}$ ]] || {
        echo "::error::Expected exactly one valid Developer ID Application and one Developer ID Installer"
        exit 1
    }
done
# productbuild --sign takes the certificate common name from that same row.
installer_name=$(awk -F '"' '{print $2}' <<< "$installer")
[[ $installer_name == "Developer ID Installer: "*"($APPLE_TEAM_ID)" ]] || {
    echo "::error::Expected a Developer ID Installer for the configured team"
    exit 1
}

umask 022
ETD_MACOS_APPLICATION="$application" ETD_MACOS_INSTALLER="$installer_name" ETD_KEYCHAIN="$keychain" \
    ETD_NOTARY_KEY="$tmp/AuthKey.p8" "${CARGO_TARGET_DIR:-target}/debug/xtask" dist --sign-hook developer-id "$@"
