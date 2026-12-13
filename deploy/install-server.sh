#!/usr/bin/env bash
# MEN Hub on a fresh Linux server (Debian/Ubuntu), without Docker. Run as root:
#   curl -fsSL https://raw.githubusercontent.com/<you>/men/main/deploy/install-server.sh | bash -s -- men.example.com
# or from a checkout: sudo deploy/install-server.sh men.example.com
set -euo pipefail
DOMAIN="${1:-}"
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." 2>/dev/null && pwd || true)"

apt-get update -qq
apt-get install -y -qq build-essential pkg-config git curl ca-certificates debian-keyring debian-archive-keyring apt-transport-https gnupg >/dev/null
if ! command -v cargo >/dev/null; then
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
  . "$HOME/.cargo/env"
fi
if [ ! -f "$SRC/Cargo.toml" ]; then
  SRC=/opt/men-src
  rm -rf "$SRC" && git clone --depth 1 "${MEN_REPO:-https://github.com/brstic/men.git}" "$SRC"
fi
(cd "$SRC" && cargo build --release --locked)
install -m 0755 "$SRC/target/release/men" /usr/local/bin/men

id men >/dev/null 2>&1 || useradd --system --home /var/lib/men --create-home --shell /usr/sbin/nologin men
install -m 0644 "$SRC/deploy/men-hub.service" /etc/systemd/system/men-hub.service
systemctl daemon-reload
TOKEN=$(sudo -u men MEN_HOME=/var/lib/men /usr/local/bin/men server token add admin --json | sed -n 's/.*"token": "\(men_[0-9a-f]*\)".*/\1/p')
systemctl enable --now men-hub

if [ -n "$DOMAIN" ]; then
  if ! command -v caddy >/dev/null; then
    curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
    curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' > /etc/apt/sources.list.d/caddy-stable.list
    apt-get update -qq && apt-get install -y -qq caddy >/dev/null
  fi
  cat > /etc/caddy/Caddyfile <<CADDY
$DOMAIN {
	encode zstd gzip
	reverse_proxy 127.0.0.1:7777 {
		flush_interval -1
	}
}
CADDY
  systemctl reload caddy || systemctl restart caddy
  URL="https://$DOMAIN"
else
  URL="http://<this-server>:7777  (put HTTPS in front before using it over the internet)"
fi

cat <<DONE

  MEN Hub is running.  $URL

  Admin token (shown once — sign in to the web UI with it):
    $TOKEN

  Connect a machine:
    men remote add $URL --token \$(ssh root@<this-server> sudo -u men MEN_HOME=/var/lib/men men server token add my-laptop --json | jq -r .token)

  Optional, search by meaning:  sudo -u men MEN_HOME=/var/lib/men men vectors install && systemctl restart men-hub
DONE
