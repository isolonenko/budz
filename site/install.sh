#!/usr/bin/env bash
# GameBudz server installer: your own relay and/or an always-on member.
#
#   Relay:   curl -fsSL https://budz.win/install.sh | sudo bash -s -- relay.example.com you@example.com
#   Member:  curl -fsSL https://budz.win/install.sh | sudo bash -s -- --member gbz1… [name]
#
# Relay:
# Needs: a Linux VPS with systemd (x86_64 or arm64), a DNS name pointing at
# it, and ports 80/tcp, 443/tcp and 7842/udp reachable. The relay gets a free
# Let's Encrypt certificate (the email is only for expiry notices) and only
# ever forwards end-to-end encrypted traffic.
#
# Re-running upgrades the relay and keeps your config.
#
# Member: a friend that never logs off (x86_64 only). It keeps the encrypted
# history and files, so invites and catch-up work while everyone is offline.
# It can read the space like any member: run it on a server you trust.
#
# Remove with --uninstall (relay) or --uninstall-member.
set -euo pipefail

VERSION="1.7.0"
SHA256_x86_64="5bae9cb4a5cc08a727d2dc8cb1572908daf1311db60daff863b60cb021f53704"
SHA256_aarch64="20ce9b66f2f288e6c7ae7debd3db798c9ae0d3a6d2ed3d16d7ef825377062171"

BIN=/usr/local/bin/iroh-relay
CONF_DIR=/etc/iroh-relay
CONF="$CONF_DIR/relay.toml"
STATE=/var/lib/iroh-relay
UNIT=/etc/systemd/system/iroh-relay.service
USER_NAME=iroh-relay

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[33mwarning:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[31merror:\033[0m %s\n' "$*" >&2; exit 1; }

usage() {
  sed -n '2,22p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//' || true
  echo "usage: install.sh <hostname> <email> | --member <ticket> [name] | --uninstall | --uninstall-member"
  exit 1
}

[[ $(id -u) -eq 0 ]] || die "run as root (sudo)"
[[ $(uname -s) == Linux ]] || die "Linux only"
command -v systemctl >/dev/null || die "systemd is required"

install_member() {
  local ticket=${1:-} name=${2:-Budz}
  [[ $ticket == gbz1* ]] || die "usage: install.sh --member <invite ticket gbz1…> [name]"
  [[ $(uname -m) == x86_64 || $(uname -m) == amd64 ]] || die "the member is built for x86_64 only for now"
  command -v curl >/dev/null || die "curl is required"
  if ! ldconfig -p 2>/dev/null | grep -q libasound.so.2; then
    say "Installing libasound2 (linked by the shared audio code; no sound is used)"
    if command -v apt-get >/dev/null; then
      apt-get install -y -qq libasound2t64 >/dev/null 2>&1 || apt-get install -y -qq libasound2 >/dev/null
    elif command -v dnf >/dev/null; then
      dnf install -y -q alsa-lib
    else
      die "install ALSA's libasound.so.2 with your package manager, then re-run"
    fi
  fi
  say "Downloading budz-member"
  local tmp
  tmp=$(mktemp -d)
  # Expanded now: the trap runs after this function's locals are gone.
  trap "rm -rf '$tmp'" EXIT
  curl -fsSL --proto '=https' -o "$tmp/member.tar.gz" https://budz.win/download/member-linux
  tar -xzf "$tmp/member.tar.gz" -C "$tmp"
  install -m 0755 "$tmp/budz-member" /usr/local/bin/budz-member

  id budz-member >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin budz-member
  install -d -m 0700 -o budz-member -g budz-member /var/lib/budz-member
  systemctl stop budz-member 2>/dev/null || true
  say "Joining"
  runuser -u budz-member -- /usr/local/bin/budz-member --dir /var/lib/budz-member --name "$name" join "$ticket"

  cat >/etc/systemd/system/budz-member.service <<EOF
[Unit]
Description=GameBudz always-on member
After=network-online.target
Wants=network-online.target

[Service]
User=budz-member
Group=budz-member
ExecStart=/usr/local/bin/budz-member --dir /var/lib/budz-member --port 7843
Restart=always
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/var/lib/budz-member

[Install]
WantedBy=multi-user.target
EOF
  if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q "Status: active"; then
    ufw allow 7843/udp >/dev/null
  fi
  systemctl daemon-reload
  systemctl enable --now budz-member >/dev/null 2>&1
  cat <<EOF

  $name is online and will stay in your space.
  Join more spaces:  sudo -u budz-member budz-member --dir /var/lib/budz-member join <ticket> && sudo systemctl restart budz-member
  Logs:              journalctl -u budz-member -f

EOF
}

case ${1:-} in
  --member) shift; install_member "$@"; exit 0 ;;
  --uninstall-member)
    systemctl disable --now budz-member 2>/dev/null || true
    rm -f /etc/systemd/system/budz-member.service /usr/local/bin/budz-member
    systemctl daemon-reload
    say "Member removed. Its identity and history are kept in /var/lib/budz-member; delete it to forget them."
    exit 0 ;;
esac

if [[ ${1:-} == --uninstall ]]; then
  systemctl disable --now iroh-relay 2>/dev/null || true
  rm -f "$UNIT" "$BIN"
  systemctl daemon-reload
  say "Relay removed. Config ($CONF_DIR) and certificates ($STATE) were kept; delete them if you like."
  exit 0
fi

HOST=${1:-}
EMAIL=${2:-}
[[ -n $HOST && -n $EMAIL ]] || usage
[[ $HOST =~ ^[A-Za-z0-9.-]+\.[A-Za-z]{2,}$ ]] || die "'$HOST' doesn't look like a hostname"
[[ $EMAIL == *@*.* ]] || die "'$EMAIL' doesn't look like an email"

case $(uname -m) in
  x86_64 | amd64) ARCH=x86_64; SHA=$SHA256_x86_64 ;;
  aarch64 | arm64) ARCH=aarch64; SHA=$SHA256_aarch64 ;;
  *) die "unsupported CPU $(uname -m) (need x86_64 or arm64)" ;;
esac
for tool in curl tar sha256sum; do
  command -v "$tool" >/dev/null || die "$tool is required"
done

# DNS has to point here before Let's Encrypt can issue a certificate.
resolved=$(getent ahosts "$HOST" 2>/dev/null | awk '{print $1}' | sort -u || true)
if [[ -z $resolved ]]; then
  warn "$HOST doesn't resolve yet. Add an A/AAAA record for it pointing at this server; the certificate is issued once it does."
else
  local_addrs=$(ip -o addr show 2>/dev/null | awk '{split($4, a, "/"); print a[1]}' || true)
  match=0
  for a in $resolved; do grep -qxF "$a" <<<"$local_addrs" && match=1; done
  if [[ $match -eq 0 ]]; then
    warn "$HOST resolves to $(tr '\n' ' ' <<<"$resolved")but none of those is on this server. Fine behind NAT; otherwise fix the DNS record."
  fi
fi

say "Downloading iroh-relay $VERSION ($ARCH)"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tarball="iroh-relay-v$VERSION-$ARCH-unknown-linux-musl.tar.gz"
curl -fsSL --proto '=https' -o "$tmp/$tarball" \
  "https://github.com/n0-computer/iroh/releases/download/v$VERSION/$tarball"
echo "$SHA  $tmp/$tarball" | sha256sum -c --quiet - || die "checksum mismatch, refusing to install"
tar -xzf "$tmp/$tarball" -C "$tmp"
install -m 0755 "$tmp/iroh-relay" "$BIN"

id "$USER_NAME" >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin "$USER_NAME"
install -d -m 0755 "$CONF_DIR"
install -d -m 0750 -o "$USER_NAME" -g "$USER_NAME" "$STATE"

if [[ -f $CONF ]] && ! grep -q "hostname = \"$HOST\"" "$CONF"; then
  cp "$CONF" "$CONF.bak.$(date +%s)"
  warn "replacing config for a different hostname (old one backed up next to it)"
  rm "$CONF"
fi
if [[ ! -f $CONF ]]; then
  say "Writing $CONF"
  cat >"$CONF" <<EOF
# GameBudz relay: forwards end-to-end encrypted iroh traffic when peers
# cannot connect directly. It never sees message or voice contents.
enable_relay = true
http_bind_addr = "[::]:80"
enable_quic_addr_discovery = true
enable_metrics = false
# v3 binds client handshakes to this URL, so other relays cannot replay them.
min_protocol_version = "iroh-relay-v3"
relay_urls = ["https://$HOST/"]

[tls]
hostname = "$HOST"
cert_mode = "LetsEncrypt"
contact = "$EMAIL"
prod_tls = true
https_bind_addr = "[::]:443"
quic_bind_addr = "[::]:7842"
cert_dir = "$STATE/certs"

# Per-client limit so one client cannot eat the whole uplink (about 4 Mbit/s).
[limits.client.rx]
bytes_per_second = 500000
max_burst_bytes = 2000000
EOF
else
  say "Keeping existing $CONF"
fi

cat >"$UNIT" <<EOF
[Unit]
Description=GameBudz iroh relay
After=network-online.target
Wants=network-online.target

[Service]
User=$USER_NAME
Group=$USER_NAME
ExecStart=$BIN --config-path $CONF
Restart=always
RestartSec=3
# Bind 80/443 without root.
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=$STATE
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF

if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q "Status: active"; then
  say "Opening ports in ufw"
  ufw allow 80/tcp >/dev/null
  ufw allow 443/tcp >/dev/null
  ufw allow 7842/udp >/dev/null
fi

systemctl daemon-reload
systemctl enable iroh-relay >/dev/null 2>&1
systemctl restart iroh-relay

say "Waiting for https://$HOST (first start fetches a certificate)"
for _ in $(seq 1 "${BUDZ_WAIT:-45}"); do
  if curl -fsS -o /dev/null --max-time 3 "https://$HOST/ping" 2>/dev/null; then
    cat <<EOF

  Relay is up: https://$HOST

  In GameBudz: Settings → Relays → add https://$HOST
  To move a space you own onto it: Settings → Relays → Share with a space.

EOF
    exit 0
  fi
  sleep 2
done
warn "relay isn't answering on https://$HOST yet. Check DNS and that ports 80, 443/tcp and 7842/udp are open (cloud firewalls too)."
echo "Logs: journalctl -u iroh-relay -n 50"
exit 1
