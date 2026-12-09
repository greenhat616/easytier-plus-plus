#!/usr/bin/env bash
# Smoke test of the release rpm in a Fedora container (release-package.yml).
#   rpm-smoke.sh <release.rpm> <next.rpm>
# The container has no systemd, so the hooks only print their notice: this
# checks the package itself. Its scriptlets parse; it installs root-owned
# with its modes and links; it upgrades to the next version; and erasing it
# leaves the file system as it was before the install, empty folders
# included.
set -euo pipefail
release=$1
next=$2

# rpm itself orders them: the release before the next build, and a beta or
# release candidate (0.2.0~beta.1) before its release (topic#159).
evr() { rpm -qp --qf '%{VERSION}-%{RELEASE}' "$1"; }
vercmp() { rpm --eval "%{lua: print(rpm.vercmp('$1', '$2'))}"; }
older=$(evr "$release")
pairs=("$older" "$(evr "$next")")
if [[ $older == *'~'* ]]; then pairs+=("$older" "${older%%~*}-1"); fi
for ((i = 0; i < ${#pairs[@]}; i += 2)); do
  [[ $(vercmp "${pairs[i]}" "${pairs[i + 1]}") == -1 ]] || { echo "rpm does not order ${pairs[i]} before ${pairs[i + 1]}"; exit 1; }
  echo "rpm orders ${pairs[i]} < ${pairs[i + 1]}"
done

for tag in PREIN POSTIN PREUN POSTTRANS; do
  rpm -qp --qf "%{$tag}" "$release" > "/tmp/$tag.sh"
  [[ -s "/tmp/$tag.sh" ]] || { echo "the rpm has no $tag scriptlet"; exit 1; }
  sh -n "/tmp/$tag.sh"
  echo "$tag scriptlet parses ($(rpm -qp --qf "%{${tag}PROG}" "$release"))"
done
rpm -qp --obsoletes "$release" | grep -qx 'easytier-desktop'
rpm -qp --conflicts "$release" | grep -qx 'easytier-desktop'
echo "obsoletes and conflicts declare easytier-desktop"

# The dependencies first (names only; rpm checks the versions), so that the
# snapshot below sees only what the package itself adds.
mapfile -t requires < <(rpm -qp --requires "$release" | grep -v '^rpmlib(' | awk '{print $1}' | sort -u)
echo "requires: ${requires[*]}"
# diffutils: diff for the leftover check below (not in the base image).
dnf install -y -q --setopt=install_weak_deps=False "${requires[@]}" diffutils
echo "recommends: $(rpm -qp --recommends "$release" | tr '\n' ' ')"

snapshot() {
  find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /tmp \
    -o -path /var/cache -o -path /var/log -o -path /var/lib/dnf -o -path /usr/lib/sysimage \
    -o -path /pkg -o -path /scripts \) -prune -o -print | sort
}
snapshot > /tmp/before

output=$(rpm -i "$release" 2>&1)
echo "$output"
grep -q 'systemd is not running' <<<"$output"
rpm -q easytierpp
lib=/usr/lib/easytierpp
for file in "$lib/edpp-ui" "$lib/edpp-host" "$lib/edpp-ctl" "$lib"/cores/*/easytier-core; do
  [[ "$(stat -c '%U:%G %a' "$file")" == "root:root 755" ]] || { stat "$file"; exit 1; }
done
for dir in "$lib" "$lib/cores" "$lib"/cores/*/; do
  [[ "$(stat -c '%U:%G %a' "$dir")" == "root:root 755" ]] || { stat "$dir"; exit 1; }
done
[[ "$(readlink /usr/bin/easytierpp)" == "$lib/edpp-ui" ]]
[[ "$(readlink /usr/bin/edpp-ctl)" == "$lib/edpp-ctl" ]]
[[ "$(stat -c '%U:%G %a' /usr/share/applications/easytierpp.desktop)" == "root:root 644" ]]
"$lib/edpp-ctl" --version
echo "installed $(rpm -q easytierpp): payload, links and desktop entry root-owned with their modes"

rpm -U "$next"
echo "upgraded to $(rpm -q easytierpp)"

rpm -e easytierpp
if rpm -q easytierpp; then echo "the package is still installed"; exit 1; fi
snapshot > /tmp/after
if ! diff -u /tmp/before /tmp/after; then
  echo "erasing the package left the paths above (+) or removed them (-)"
  exit 1
fi
echo "erased: the file system matches the snapshot before the install"
