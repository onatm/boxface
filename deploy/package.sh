#!/usr/bin/env bash
# Packs built binaries into a release archive, run from the repository's root. See docs/install.md.
#
#   package.sh server <version> <directory with the binaries> <out directory>
#   package.sh boxfacectl <version> <os-arch> <directory with boxfacectl> <out directory>
#
# The server archive, for linux-amd64, holds bin/ (boxface, boxface-worker, boxfacectl,
# boxface-acceptance and the static guest agent, boxface-guest), deploy/ and images/, so
# `deploy/install.sh bin` and `images/profile-images.sh` run from it as from the repository.
set -euo pipefail
export COPYFILE_DISABLE=1 # no macOS metadata files in the archive

usage="usage: $0 server <version> <bin> <out> | boxfacectl <version> <os-arch> <bin> <out>"
fail() { echo "package: $*" >&2; exit 1; }

[ -f deploy/install.sh ] || fail "run it from the repository's root"
kind="${1:?$usage}"
version="${2:?$usage}"

case "$kind" in
  server)
    bin="${3:?$usage}"
    out="${4:?$usage}"
    name="boxface-$version-linux-amd64"
    binaries=(boxface boxface-worker boxfacectl boxface-acceptance boxface-guest)
    ;;
  boxfacectl)
    target="${3:?$usage}"
    bin="${4:?$usage}"
    out="${5:?$usage}"
    name="boxfacectl-$version-$target"
    binaries=(boxfacectl)
    ;;
  *) fail "$usage" ;;
esac

for b in "${binaries[@]}"; do
  [ -x "$bin/$b" ] || fail "$bin/$b isn't there"
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
root="$work/$name"
mkdir -p "$root" "$out"
cp README.md LICENSE CHANGELOG.md "$root/"

if [ "$kind" = server ]; then
  mkdir -p "$root/bin"
  for b in "${binaries[@]}"; do install -m 0755 "$bin/$b" "$root/bin/"; done
  cp -Rp deploy images "$root/"
else
  install -m 0755 "$bin/boxfacectl" "$root/"
fi

tar -C "$work" -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
