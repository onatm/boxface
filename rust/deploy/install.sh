#!/usr/bin/env bash
# Installs or upgrades Boxface on this host: the server, the worker and boxfacectl, under
# systemd. See docs/install.md.
#
#   install.sh <directory with boxface, boxface-worker and boxfacectl> [owner]
#
# The owner is needed the first time, when the configuration files are written; after that
# they are yours, and the install never changes them.
set -euo pipefail

usage="usage: $0 <directory with boxface, boxface-worker and boxfacectl> [owner]"
bin="${1:?$usage}"
owner="${2:-}"
here="$(cd "$(dirname "$0")" && pwd)"
etc=/etc/boxface
flake_lock="$here/../../images/profile/flake.lock"

fail() { echo "install: $*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || fail "run as root"
{ [ -r /dev/kvm ] && [ -w /dev/kvm ]; } || fail "/dev/kvm isn't usable: this host can't run VMs"
command -v systemctl > /dev/null || fail "systemd is needed"
python3 -c 'import sys, tomllib' 2> /dev/null || fail "python 3.11 or later is needed, to read the configuration"
for b in boxface boxface-worker boxfacectl; do
  [ -x "$bin/$b" ] || fail "$bin/$b isn't there; build it first (cargo build --release)"
done

id boxface > /dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin boxface
id boxface-vm > /dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin boxface-vm

install -d -m 0755 "$etc" /var/lib/boxface /var/lib/boxface/images /var/lib/boxface/imports
install -d -o boxface -g boxface -m 0700 /var/lib/boxface/server
install -m 0755 "$bin/boxface" "$bin/boxface-worker" "$bin/boxfacectl" /usr/local/bin/

# The configuration, written once: a file that is there is used as it is.
[ -e "$etc/worker.toml" ] || /usr/local/bin/boxface-worker init "$etc/worker.toml"
if [ ! -e "$etc/boxface.toml" ]; then
  [ -n "$owner" ] || fail "the first install needs the owner: $usage"
  /usr/local/bin/boxface init "$etc/boxface.toml" "$owner"
  key="$(python3 -I -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["secrets"]["key_file"])' "$etc/boxface.toml")"
  chown boxface:boxface "$key"
fi
lock="$(python3 -I -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["catalog"]["flake_lock"])' "$etc/boxface.toml")"
if [ ! -e "$lock" ]; then
  [ -f "$flake_lock" ] || fail "$lock isn't there, and neither is $flake_lock to copy"
  install -m 0644 "$flake_lock" "$lock"
fi

# What the worker's file names must be on this host.
python3 -I - "$etc/worker.toml" <<'PY' || exit 1
import ipaddress, json, os, subprocess, sys, tomllib

path = sys.argv[1]
config = tomllib.load(open(path, "rb"))
firecracker = config["paths"]["firecracker"]
if not os.access(firecracker, os.X_OK):
    sys.exit(f"install: paths.firecracker in {path}: {firecracker} isn't there; images/host-setup.sh installs it")
pool = ipaddress.ip_network(config["network"]["pool"])
prefix = config["network"]["tap_prefix"]
routes = json.loads(subprocess.run(["ip", "-j", "-4", "route", "show", "table", "all"],
                                   capture_output=True, check=True, text=True).stdout)
for route in routes:
    dst, dev = route.get("dst"), route.get("dev", "")
    if dst in (None, "default") or dev.startswith(prefix) or route.get("type") in ("local", "broadcast"):
        continue
    if ipaddress.ip_network(dst, strict=False).overlaps(pool):
        sys.exit(f"install: network.pool in {path}: {pool} overlaps the route to {dst} on {dev}; "
                 "choose a range this host doesn't use")
PY

install -m 0644 "$here/boxface-worker.service" "$here/boxface.service" /etc/systemd/system/
systemctl daemon-reload
systemctl enable --quiet boxface-worker.service boxface.service
systemctl restart boxface-worker.service
systemctl restart boxface.service
systemctl is-active --quiet boxface.service || fail "boxface didn't start: journalctl -u boxface -u boxface-worker"

echo "Boxface is running."
echo "- To use it as yourself: usermod -aG boxface <you>, sign in again, then"
echo "  boxfacectl init --socket /run/boxface/api.sock"
echo "- Images, the builder and the first template: docs/install.md"
