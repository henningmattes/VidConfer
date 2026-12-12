#!/usr/bin/env bash
# Installs or updates VidConfer behind an existing nginx with certbot on Ubuntu.
# Rerun with a newer release archive to update. Creates only VidConfer's own account,
# files, nginx site, certificate and STUN helper. Every nginx change is checked with
# `nginx -t` and rolled back on failure; a release that does not start is rolled back.
#
# Usage: sudo bash einrichten.sh <domain> <vidconfer-x.y.z.tar.gz>
set -euo pipefail

DOMAIN=${1:?Aufruf: sudo bash einrichten.sh <Domain> <Release-Archiv>}
ARCHIVE=${2:?Aufruf: sudo bash einrichten.sh <Domain> <Release-Archiv>}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
NODE=/usr/local/bin/node

step() { printf '\n== %s\n' "$*"; }
[ "$(id -u)" -eq 0 ] || { echo "Bitte mit sudo ausführen."; exit 1; }
[[ $DOMAIN =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ ]] ||
  { echo "Ungültige Domain: $DOMAIN"; exit 1; }
[ -f "$ARCHIVE" ] || { echo "Release-Archiv fehlt: $ARCHIVE"; exit 1; }
[ -x "$NODE" ] && "$NODE" -e 'process.exit(+process.versions.node.split(".")[0] >= 24 ? 0 : 1)' ||
  { echo "Node.js 24 oder neuer wird unter $NODE benötigt."; exit 1; }
NODE_BIN=$(dirname "$(readlink -f "$NODE")")

step "Dienstkonto"
id vidconfer >/dev/null 2>&1 ||
  useradd --system --user-group --home-dir /nonexistent --no-create-home --shell /usr/sbin/nologin vidconfer

step "Release entpacken und Laufzeitpakete installieren"
REL=/opt/vidconfer/releases/$(date -u +%Y%m%dT%H%M%SZ)
install -d -m 0755 /opt/vidconfer /opt/vidconfer/releases "$REL"
tar -xzf "$ARCHIVE" -C "$REL" --strip-components=1 --no-same-owner
(cd "$REL" && PATH="$NODE_BIN:$PATH" npm ci --omit=dev --ignore-scripts --no-audit --no-fund \
  --cache /tmp/vidconfer-npm-cache)
chown -R root:root "$REL"
chmod -R u=rwX,go=rX "$REL"

step "Konfiguration"
install -d -m 0755 /etc/vidconfer
cat >/etc/vidconfer/vidconfer.env <<EOF
NODE_ENV=production
HOST=127.0.0.1
PORT=4310
ALLOWED_ORIGIN=https://$DOMAIN
STUN_URLS=stun:$DOMAIN:3478
TRUST_PROXY=true
DATA_DIR=/var/lib/vidconfer
MAX_ROOMS=20
EOF
chmod 0644 /etc/vidconfer/vidconfer.env
[ -f /etc/vidconfer/htpasswd ] || install -m 0640 -o root -g www-data /dev/null /etc/vidconfer/htpasswd
install -m 0755 "$HERE/vidconfer-zugang" /usr/local/sbin/vidconfer-zugang
install -m 0644 "$HERE/vidconfer.service" /etc/systemd/system/vidconfer.service

step "Dienst auf das neue Release umschalten"
PREVIOUS=$(readlink -f /opt/vidconfer/current 2>/dev/null || true)
switch_to() {
  ln -sfn "$1" /opt/vidconfer/current.new
  mv -T /opt/vidconfer/current.new /opt/vidconfer/current
}
switch_to "$REL"
systemctl daemon-reload
systemctl enable --quiet vidconfer.service
systemctl restart vidconfer.service
healthy=0
for _ in $(seq 1 30); do
  curl -fsS http://127.0.0.1:4310/api/health >/dev/null 2>&1 && { healthy=1; break; }
  sleep 0.5
done
if [ "$healthy" -ne 1 ]; then
  journalctl -u vidconfer.service -n 30 --no-pager
  if [ -n "$PREVIOUS" ] && [ "$PREVIOUS" != "$REL" ]; then
    switch_to "$PREVIOUS"
    systemctl restart vidconfer.service
    echo "Das neue Release startet nicht; das vorherige läuft wieder."
  fi
  exit 1
fi
# Keep the five newest releases.
ls -1dt /opt/vidconfer/releases/*/ | tail -n +6 | xargs -r rm -rf

step "nginx-Site und Zertifikat"
SITE=/etc/nginx/sites-available/$DOMAIN
LINK=/etc/nginx/sites-enabled/$DOMAIN
install -d -m 0755 /var/www/vidconfer/acme
BACKUP=""
if [ -f "$SITE" ]; then
  BACKUP=$(mktemp /root/vidconfer-site.XXXXXX)
  cp -p "$SITE" "$BACKUP"
fi
apply_site() {
  sed "s/__DOMAIN__/$DOMAIN/g" "$1" >"$SITE.new"
  mv "$SITE.new" "$SITE"
  ln -sfn "$SITE" "$LINK"
  if ! nginx -t 2>/tmp/vidconfer-nginx-test.log; then
    cat /tmp/vidconfer-nginx-test.log
    if [ -n "$BACKUP" ]; then cp -p "$BACKUP" "$SITE"; else rm -f "$LINK" "$SITE"; fi
    nginx -t && systemctl reload nginx
    echo "nginx-Prüfung fehlgeschlagen; der vorherige Zustand ist wiederhergestellt."
    exit 1
  fi
  systemctl reload nginx
}
if [ ! -f "/etc/letsencrypt/live/$DOMAIN/fullchain.pem" ]; then
  apply_site "$HERE/nginx-acme.conf"
  certbot certonly --webroot -w /var/www/vidconfer/acme -d "$DOMAIN" --key-type ecdsa \
    --non-interactive --agree-tos --deploy-hook "systemctl reload nginx"
fi
apply_site "$HERE/nginx-site.conf"

step "STUN-Helfer (coturn ausschließlich als STUN, kein Relay)"
if ! dpkg -s coturn >/dev/null 2>&1; then
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends coturn
fi
if [ -f /etc/turnserver.conf ] && [ ! -f /etc/turnserver.conf.vor-vidconfer ]; then
  cp -p /etc/turnserver.conf /etc/turnserver.conf.vor-vidconfer
fi
install -m 0644 "$HERE/coturn-stun.conf" /etc/turnserver.conf
[ -f /etc/default/coturn ] && sed -i 's/^#*[[:space:]]*TURNSERVER_ENABLED=.*/TURNSERVER_ENABLED=1/' /etc/default/coturn
systemctl enable --quiet coturn
systemctl restart coturn
ufw allow 3478/udp comment 'VidConfer STUN' >/dev/null

step "Prüfung"
systemctl is-active vidconfer.service coturn.service
curl -fsS "https://$DOMAIN/api/health"
echo
echo "Fertig: https://$DOMAIN"
echo "Anmeldung zum Anlegen von Räumen setzen: sudo vidconfer-zugang setzen <Name>"
