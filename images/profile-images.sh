#!/usr/bin/env bash
# Builds the base image, which gets its tools from a profile drive, and the builder image that builds profile
# drives (Debian + static Nix). Run as root on the host, after kernel.sh. Installs Nix on the host if it isn't there.
set -euo pipefail

NIX_VERSION=2.35.2
NIX_INSTALLER_SHA256=9adda97297d9e8ab360df95c729eabff4f4f93d6db091953c3a68f29e3fb130c

here="$(cd "$(dirname "$0")" && pwd)"
work="${WORK:-/var/tmp/boxface-images/profiles}"
out="$work/out"
kernel="${KERNEL_WORK:-/var/tmp/boxface-images/kernel}"
mkdir -p "$out"
[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }

if [ ! -x /nix/var/nix/profiles/default/bin/nix ]; then
  apt-get update
  apt-get install -y curl xz-utils ca-certificates
  curl -fsSL -o "$work/nix-install" "https://releases.nixos.org/nix/nix-${NIX_VERSION}/install"
  echo "${NIX_INSTALLER_SHA256}  $work/nix-install" | sha256sum -c -
  sh "$work/nix-install" --daemon --yes
fi
export PATH="/nix/var/nix/profiles/default/bin:$PATH"
export NIX_CONFIG="experimental-features = nix-command flakes"

started=$(date +%s)
# rootfs.sh clones mkosi the first time; the builder uses the same checkout.
WORK="$work/base" EXTRA_TREES="$here/guest $here/base" \
  "$here/rootfs.sh" > "$work/base-build.log" 2>&1 || { tail -20 "$work/base-build.log"; exit 1; }
cp "$work/base/out/rootfs.ext4" "$out/base.ext4"
cp "$kernel/out/vmlinux" "$out/vmlinux"
echo "base image: $(( $(stat -c %s "$out/base.ext4") >> 20 )) MiB in $(( $(date +%s) - started )) s"

started=$(date +%s)
nix build --inputs-from "$here/profile" nixpkgs#nixStatic -o "$work/nix-static"
mkosi="${MKOSI_DIR:-/var/tmp/boxface-images/mkosi}/bin/mkosi"
"$mkosi" -C "$here/builder" --output-directory="$work/builder" -f build
tree="$work/builder/rootfs"
install -d "$tree/usr/local/bin"
install -m 0755 "$(readlink -f "$work/nix-static/bin/nix")" "$tree/usr/local/bin/nix"
for name in $(cd "$work/nix-static/bin" && ls | grep -vx nix); do ln -sfn nix "$tree/usr/local/bin/$name"; done
size_mb=$(( $(du -sm "$tree" | cut -f1) * 12 / 10 + 128 ))
rm -f "$out/builder.ext4"
truncate -s "${size_mb}M" "$out/builder.ext4"
mkfs.ext4 -q -L boxface-builder -d "$tree" "$out/builder.ext4"
echo "builder image: ${size_mb} MiB in $(( $(date +%s) - started )) s; $("$tree/usr/local/bin/nix" --version)"
