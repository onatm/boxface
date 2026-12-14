#!/usr/bin/env bash
set -euo pipefail

MKOSI_VERSION=v27.1
MKOSI_COMMIT=ecf7f5702bb2052b7a69cab3fe7d37bc3b9ad77b
DOCKER_KEY_FINGERPRINT=9DC858229FC7DD38854AE2D88D81803C0EBFCD88

here="$(cd "$(dirname "$0")" && pwd)"
work="${WORK:-/var/tmp/boxface-images/rootfs}"
out="$work/out"
mkdir -p "$work" "$out"

apt-get update
apt-get install -y git python3 debian-archive-keyring gnupg e2fsprogs curl

mkosi_dir="${MKOSI_DIR:-/var/tmp/boxface-images/mkosi}"
[ -d "$mkosi_dir" ] || git clone --depth 1 --branch "$MKOSI_VERSION" https://github.com/systemd/mkosi "$mkosi_dir"
[ "$(git -C "$mkosi_dir" rev-parse HEAD)" = "$MKOSI_COMMIT" ] || { echo "unexpected mkosi commit" >&2; exit 1; }

sandbox="$work/sandbox"
rm -rf "$sandbox"
mkdir -p "$sandbox/etc/apt/keyrings" "$sandbox/etc/apt/sources.list.d"
curl -fsSL -o "$sandbox/etc/apt/keyrings/docker.asc" https://download.docker.com/linux/debian/gpg
gpg --show-keys --with-colons "$sandbox/etc/apt/keyrings/docker.asc" | awk -F: '$1 == "fpr" {print $10}' | grep -qx "$DOCKER_KEY_FINGERPRINT" \
  || { echo "unexpected Docker signing key" >&2; exit 1; }
cat > "$sandbox/etc/apt/sources.list.d/docker.sources" <<EOF
Types: deb
URIs: https://download.docker.com/linux/debian
Suites: trixie
Components: stable
Signed-By: /etc/apt/keyrings/docker.asc
EOF

start=$(date +%s)
"$mkosi_dir/bin/mkosi" -C "$here/system" --sandbox-tree="$sandbox" --output-directory="$work/image" -f build
end=$(date +%s)

tree="$work/image/rootfs"
for extra in ${EXTRA_TREES:-}; do cp -a --no-preserve=ownership "$extra"/. "$tree"/; done
# The Rust guest agent, while the Go version is the one in use: only when BOXFACE_GUEST names its
# static binary (task rust:guest).
if [ -n "${BOXFACE_GUEST:-}" ]; then
  [ -x "$BOXFACE_GUEST" ] || { echo "BOXFACE_GUEST: $BOXFACE_GUEST is not an executable" >&2; exit 1; }
  cp -a --no-preserve=ownership "$here/guest-agent"/. "$tree"/
  install -D -m 0755 "$BOXFACE_GUEST" "$tree/usr/local/bin/boxface-guest"
  ln -sfn ../boxface-guest.service "$tree/etc/systemd/system/multi-user.target.wants/boxface-guest.service"
  # The guest agent gives commands their credentials: Go's launcher and its shell hook go.
  rm -f "$tree/usr/local/bin/boxface-run" "$tree/etc/profile.d/zz-boxface-credentials.sh"
fi
fail=0
if compgen -G "$tree/etc/ssh/ssh_host_*" > /dev/null; then echo "SSH host keys baked into image" >&2; fail=1; fi
machine_id="$(cat "$tree/etc/machine-id" 2>/dev/null || true)"
case "$machine_id" in ""|uninitialized) ;; *) echo "machine ID baked into image" >&2; fail=1 ;; esac
if [ -e "$tree/usr/bin/sudo" ]; then echo "sudo present in image" >&2; fail=1; fi
if grep -rlIE --'-----BEGIN ([A-Z]+ )?PRIVATE KEY-----' "$tree" 2>/dev/null; then echo "private keys found in image" >&2; fail=1; fi

contract() { echo "image contract: $1" >&2; fail=1; }
grep -q '^dev:x:1000:1000:[^:]*:/home/dev:' "$tree/etc/passwd" || contract "user dev (uid 1000, home /home/dev) missing"
for d in home/dev workspace mnt/data var/lib/boxface; do [ -d "$tree/$d" ] || contract "/$d missing"; done
grep -qE '^/dev/vda[[:space:]]+/[[:space:]]+ext4[[:space:]]+ro' "$tree/etc/fstab" || contract "fstab must mount /dev/vda read-only at /"
grep -qE '^/dev/vdb[[:space:]]+/mnt/data[[:space:]]' "$tree/etc/fstab" || contract "fstab must mount /dev/vdb at /mnt/data"
for unit in boxface-data boxface-keys boxface-ready systemd-networkd; do
  [ -L "$tree/etc/systemd/system/multi-user.target.wants/$unit.service" ] || contract "$unit.service not enabled"
done
for f in usr/local/sbin/boxface-data-init usr/local/sbin/boxface-keys usr/sbin/sshd usr/bin/socat; do
  [ -x "$tree/$f" ] || contract "/$f missing"
done
if [ -e "$tree/usr/local/bin/boxface-guest" ]; then
  for f in usr/local/bin/boxface-run etc/profile.d/zz-boxface-credentials.sh; do
    [ ! -e "$tree/$f" ] || contract "/$f must go where the guest agent gives credentials"
  done
  [ "$(head -c 4 "$tree/usr/local/bin/boxface-guest")" = $'\x7fELF' ] || contract "/usr/local/bin/boxface-guest is not the guest agent"
  [ -L "$tree/etc/systemd/system/multi-user.target.wants/boxface-guest.service" ] || contract "boxface-guest.service not enabled"
  unit="$tree/etc/systemd/system/boxface-guest.service"
  grep -qx 'User=dev' "$unit" 2>/dev/null || contract "the guest agent must run as dev"
  grep -qx 'Type=notify' "$unit" 2>/dev/null || contract "the guest agent must tell systemd when it serves (Type=notify)"
  grep -qx 'After=boxface-guest.service' "$tree/etc/systemd/system/boxface-ready.service.d/guest-agent.conf" 2>/dev/null \
    || contract "boxface-ready.service must wait for the guest agent"
  grep -qE '^port = [0-9]+$' "$tree/etc/boxface/guest.toml" 2>/dev/null || contract "/etc/boxface/guest.toml must set port"
  grep -qx 'shims = "/run/boxface-guest"' "$tree/etc/boxface/guest.toml" 2>/dev/null || contract "/etc/boxface/guest.toml must keep shims in /run/boxface-guest"
  grep -qx 'RuntimeDirectory=boxface-guest' "$unit" 2>/dev/null || contract "the guest agent's unit must make /run/boxface-guest (RuntimeDirectory=)"
  grep -q '/run/boxface-guest/bin' "$tree/etc/profile.d/zz-boxface-shims.sh" 2>/dev/null || contract "a login shell must put the shims first on PATH"
else
  [ "$(head -c 4 "$tree/usr/local/bin/boxface-run" 2>/dev/null)" = $'\x7fELF' ] || contract "/usr/local/bin/boxface-run is not the Go launcher"
fi
sshd_conf="$tree/etc/ssh/sshd_config.d/boxface.conf"
grep -qx 'HostKey /var/lib/boxface/ssh/ssh_host_ed25519_key' "$sshd_conf" 2>/dev/null || contract "sshd must use the host key from the data disk"
grep -qE '^AuthorizedKeysFile /run/boxface/authorized_keys' "$sshd_conf" 2>/dev/null || contract "sshd must read /run/boxface/authorized_keys"
[ "$fail" -eq 0 ]

used_mb=$(du -sm "$tree" | cut -f1)
size_mb=$((used_mb * 12 / 10 + 256))
rm -f "$out/rootfs.ext4"
truncate -s "${size_mb}M" "$out/rootfs.ext4"
mkfs.ext4 -q -L boxface-root -d "$tree" "$out/rootfs.ext4"
cp "$work/image/rootfs.manifest" "$out/rootfs.manifest.json"

{
  echo "distribution: debian trixie"
  echo "mkosi: ${MKOSI_VERSION} (${MKOSI_COMMIT})"
  echo "build seconds: $((end - start)) on $(nproc) vcpus"
  echo "tree MiB: ${used_mb}"
  echo "rootfs.ext4 MiB: ${size_mb}"
  echo "rootfs.ext4 sha256: $(sha256sum "$out/rootfs.ext4" | cut -d' ' -f1)"
} | tee "$out/image-info.txt"
