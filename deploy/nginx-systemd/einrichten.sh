#!/usr/bin/env bash
# Installs or updates VidConfer behind an existing nginx with certbot on Ubuntu.
# Rerun with a newer release archive to update. Creates only VidConfer's own account,
# files, nginx site, certificate and STUN helper. Every nginx change is checked with
# `nginx -t` and rolled back on failure; a release that does not start is rolled back.
#
# Usage: sudo bash einrichten.sh [--turn] [--veranstalter-verwaltung | --nginx-anmeldung] <domain> <vidconfer-x.y.z.tar.gz>
#
# --turn additionally enables coturn as TURN relay fallback for networks without a direct
# path (symmetric NAT). Once enabled it stays enabled on later updates; without --turn an
# installation keeps STUN only.
#
# Who may create rooms: by default nginx asks for a login from /etc/vidconfer/htpasswd
# (sudo vidconfer-zugang). --veranstalter-verwaltung lets the app decide instead
# (ORGANIZER_AUTH=app: organiser accounts on /verwaltung, admins via vidconfer-verwaltung);
# --nginx-anmeldung switches back. Without either option the current mode stays.
set -euo pipefail

TURN=0
MODE=""
ARGS=()
for arg in "$@"; do
  case $arg in
    --turn) TURN=1 ;;
    --veranstalter-verwaltung | --nginx-anmeldung)
      wanted=nginx
      [ "$arg" = --nginx-anmeldung ] || wanted=app
      [ -z "$MODE" ] || [ "$MODE" = "$wanted" ] ||
        { echo "Bitte nur eine der Optionen --veranstalter-verwaltung und --nginx-anmeldung angeben."; exit 1; }
      MODE=$wanted
      ;;
    -*) echo "Unbekannte Option: $arg"; exit 1 ;;
    *) ARGS+=("$arg") ;;
  esac
done
set -- "${ARGS[@]}"
USAGE="Aufruf: sudo bash einrichten.sh [--turn] [--veranstalter-verwaltung | --nginx-anmeldung] <Domain> <Release-Archiv>"
DOMAIN=${1:?$USAGE}
ARCHIVE=${2:?$USAGE}
TURN_DROPIN=/etc/systemd/system/vidconfer.service.d/turn.conf
[ -f "$TURN_DROPIN" ] && TURN=1
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
NODE=/usr/local/bin/node
# An existing installation keeps its mode unless an option changes it.
PREVIOUS_MODE=nginx
if grep -qx 'ORGANIZER_AUTH=app' /etc/vidconfer/vidconfer.env 2>/dev/null; then PREVIOUS_MODE=app; fi
MODE=${MODE:-$PREVIOUS_MODE}
SITE_TEMPLATE=nginx-site.conf
[ "$MODE" = nginx ] || SITE_TEMPLATE=nginx-site-veranstalter.conf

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
# Until the new release and its nginx site are both live, a failure puts the previous
# settings back. Otherwise a later restart (or reboot) could run the app without its
# organiser check behind the login-free nginx site of the organiser management, or a
# rerun without option would take over a mode that never went live.
ENV_BACKUP=""
if [ -f /etc/vidconfer/vidconfer.env ]; then
  ENV_BACKUP=$(mktemp /root/vidconfer-env.XXXXXX)
  cp -p /etc/vidconfer/vidconfer.env "$ENV_BACKUP"
fi
restore_env() {
  if [ -n "$ENV_BACKUP" ]; then
    cp -p "$ENV_BACKUP" /etc/vidconfer/vidconfer.env
  elif [ -f /etc/vidconfer/vidconfer.env ]; then
    sed -i '/^ORGANIZER_AUTH=/d' /etc/vidconfer/vidconfer.env
  fi
}
trap 'status=$?; [ "$status" -eq 0 ] || restore_env; [ -z "$ENV_BACKUP" ] || rm -f "$ENV_BACKUP"' EXIT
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
if [ "$TURN" -eq 1 ]; then
  # The shared secret never goes into this world-readable file: systemd hands it to the
  # service as credential (LoadCredential); the file itself stays 0600 root.
  echo "TURN_URLS=turn:$DOMAIN:3478?transport=udp,turn:$DOMAIN:3478?transport=tcp" \
    >>/etc/vidconfer/vidconfer.env
  if [ ! -s /etc/vidconfer/turn-secret ]; then
    (umask 077 && head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >/etc/vidconfer/turn-secret)
  fi
  chown root:root /etc/vidconfer/turn-secret
  chmod 0600 /etc/vidconfer/turn-secret
  install -d -m 0755 "$(dirname "$TURN_DROPIN")"
  printf '[Service]\nLoadCredential=turn-secret:/etc/vidconfer/turn-secret\n' >"$TURN_DROPIN"
  chmod 0644 "$TURN_DROPIN"
fi
if [ "$MODE" = app ]; then
  echo 'ORGANIZER_AUTH=app' >>/etc/vidconfer/vidconfer.env
  install -m 0755 "$HERE/vidconfer-verwaltung" /usr/local/sbin/vidconfer-verwaltung
fi
chmod 0644 /etc/vidconfer/vidconfer.env
[ -f /etc/vidconfer/htpasswd ] || install -m 0640 -o root -g www-data /dev/null /etc/vidconfer/htpasswd
install -m 0755 "$HERE/vidconfer-zugang" /usr/local/sbin/vidconfer-zugang
install -m 0644 "$HERE/vidconfer.service" /etc/systemd/system/vidconfer.service

SITE=/etc/nginx/sites-available/$DOMAIN
LINK=/etc/nginx/sites-enabled/$DOMAIN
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
# Back from the organiser management: nginx asks for its login again before the app
# stops checking, so room creation is never open in between.
if [ "$MODE" = nginx ] && [ "$PREVIOUS_MODE" = app ] &&
  [ -f "/etc/letsencrypt/live/$DOMAIN/fullchain.pem" ]; then
  step "nginx-Anmeldung wieder einschalten"
  apply_site "$HERE/nginx-site.conf"
fi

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
  if curl -fsS http://127.0.0.1:4310/api/health >/dev/null 2>&1; then
    # The nginx site of the organiser management asks for no login and relies on the
    # app: a release that does not enforce ORGANIZER_AUTH=app must not go live.
    if [ "$MODE" = nginx ] ||
      curl -fsS http://127.0.0.1:4310/api/config 2>/dev/null | grep -q '"organizerAuth":true'; then
      healthy=1
    else
      echo "Dieses Release unterstützt die Veranstalterverwaltung (ORGANIZER_AUTH=app) nicht."
    fi
    break
  fi
  sleep 0.5
done
if [ "$healthy" -ne 1 ]; then
  journalctl -u vidconfer.service -n 30 --no-pager
  restore_env
  if [ -n "$PREVIOUS" ] && [ "$PREVIOUS" != "$REL" ]; then
    switch_to "$PREVIOUS"
    systemctl restart vidconfer.service
    echo "Das neue Release startet nicht; das vorherige läuft wieder."
    # A failed switch back to the nginx login: once the previous release checks
    # organisers again, its login-free nginx site returns as well.
    if [ "$MODE" = nginx ] && [ "$PREVIOUS_MODE" = app ] && [ -n "$BACKUP" ]; then
      for _ in $(seq 1 30); do
        if curl -fsS http://127.0.0.1:4310/api/config 2>/dev/null | grep -q '"organizerAuth":true'; then
          cp -p "$BACKUP" "$SITE"
          nginx -t && systemctl reload nginx
          break
        fi
        sleep 0.5
      done
    fi
  fi
  exit 1
fi
# Keep the five newest releases.
ls -1dt /opt/vidconfer/releases/*/ | tail -n +6 | xargs -r rm -rf

step "nginx-Site und Zertifikat"
install -d -m 0755 /var/www/vidconfer/acme
if [ ! -f "/etc/letsencrypt/live/$DOMAIN/fullchain.pem" ]; then
  apply_site "$HERE/nginx-acme.conf"
  certbot certonly --webroot -w /var/www/vidconfer/acme -d "$DOMAIN" --key-type ecdsa \
    --non-interactive --agree-tos --deploy-hook "systemctl reload nginx"
fi
apply_site "$HERE/$SITE_TEMPLATE"
# Release, settings and nginx site now match; the settings stay even if a later step fails.
trap - EXIT
[ -z "$ENV_BACKUP" ] || rm -f "$ENV_BACKUP"

if [ "$TURN" -eq 1 ]; then
  step "STUN und TURN-Relay als Rückfallebene (coturn)"
else
  step "STUN-Helfer (coturn ausschließlich als STUN, kein Relay)"
fi
if ! dpkg -s coturn >/dev/null 2>&1; then
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends coturn
fi
if [ -f /etc/turnserver.conf ] && [ ! -f /etc/turnserver.conf.vor-vidconfer ]; then
  cp -p /etc/turnserver.conf /etc/turnserver.conf.vor-vidconfer
fi
if [ "$TURN" -eq 1 ]; then
  SECRET=$(cat /etc/vidconfer/turn-secret)
  [[ $SECRET =~ ^[0-9a-f]{32,}$ ]] || { echo "/etc/vidconfer/turn-secret ist ungültig."; exit 1; }
  # Never relay to this server's own addresses either.
  # awk turns the literal \n separators into line breaks.
  DENY_OWN=$(for ip in $(hostname -I 2>/dev/null || true); do printf 'denied-peer-ip=%s\\n' "$ip"; done)
  TURN_GROUP=root
  getent group turnserver >/dev/null && TURN_GROUP=turnserver
  (
    umask 077
    sed -e "s/__DOMAIN__/$DOMAIN/g" -e "s/__SECRET__/$SECRET/" "$HERE/coturn-turn.conf" |
      awk -v deny="$DENY_OWN" '$0 == "__DENY_OWN__" { printf "%s", deny; next } { print }' \
        >/etc/turnserver.conf.new
  )
  unset SECRET
  chown "root:$TURN_GROUP" /etc/turnserver.conf.new
  chmod 0640 /etc/turnserver.conf.new
  mv /etc/turnserver.conf.new /etc/turnserver.conf
else
  install -m 0644 "$HERE/coturn-stun.conf" /etc/turnserver.conf
fi
[ -f /etc/default/coturn ] && sed -i 's/^#*[[:space:]]*TURNSERVER_ENABLED=.*/TURNSERVER_ENABLED=1/' /etc/default/coturn
systemctl enable --quiet coturn
systemctl restart coturn
ufw allow 3478/udp comment 'VidConfer STUN' >/dev/null
if [ "$TURN" -eq 1 ]; then
  ufw allow 3478/tcp comment 'VidConfer TURN' >/dev/null
  ufw allow 49160:49200/udp comment 'VidConfer TURN-Relay' >/dev/null
fi

step "Prüfung"
systemctl is-active vidconfer.service coturn.service
curl -fsS "https://$DOMAIN/api/health"
echo
echo "Fertig: https://$DOMAIN"
if [ "$MODE" = app ]; then
  echo "Die Veranstalterverwaltung ist eingeschaltet; die nginx-Anmeldung gilt nicht mehr."
  echo "Erstes Admin-Konto anlegen: sudo vidconfer-verwaltung admin setzen <Name>"
  echo "Dann unter https://$DOMAIN/verwaltung anmelden und Veranstalter einladen."
else
  echo "Anmeldung zum Anlegen von Räumen setzen: sudo vidconfer-zugang setzen <Name>"
fi
