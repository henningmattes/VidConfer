#!/usr/bin/env bash
# Installs or updates VidConfer behind an existing nginx with certbot on Ubuntu.
# Rerun with a newer release archive to update. Creates only VidConfer's own account,
# files, nginx site, certificate and STUN helper (with --sfu also the SFU service and, only
# if the archive has no usable SFU binary, a build account). Every nginx change is checked with
# `nginx -t` and rolled back on failure; a release that does not start is rolled back.
#
# Usage: sudo bash einrichten.sh [--turn] [--veranstalter-verwaltung | --nginx-anmeldung]
#          [--sfu | --nur-sfu | --ohne-sfu] [--sfu-ip=<IPv4>] [--sfu-port=<UDP-Port>]
#          <domain> <vidconfer-x.y.z.tar.gz>
#
# --turn additionally enables coturn as TURN relay fallback for networks without a direct
# path (symmetric NAT). Once enabled it stays enabled on later updates; without --turn an
# installation keeps STUN only.
#
# Who may create rooms: by default nginx asks for a login from /etc/vidconfer/htpasswd
# (sudo vidconfer-zugang). --veranstalter-verwaltung lets the app decide instead
# (ORGANIZER_AUTH=app: organiser accounts on /verwaltung, admins via vidconfer-verwaltung);
# --nginx-anmeldung switches back. Without either option the current mode stays.
#
# Server mode: --sfu adds the SFU vidconfer-sfu.service (MEDIA_MODES=p2p,sfu, the organiser
# chooses per room), --nur-sfu sends all media through it (MEDIA_MODES=sfu), --ohne-sfu
# switches back to direct connections only (MEDIA_MODES=p2p, the default). Without any of
# them the current mode stays. --sfu-ip overrides the public IPv4 announced to browsers
# (default: the address the domain resolves to), --sfu-port the UDP port (default 4421).
set -euo pipefail

TURN=0
MODE=""
MEDIA=""
SFU_IP=""
SFU_PORT=""
want_media() {
  [ -z "$MEDIA" ] || [ "$MEDIA" = "$1" ] ||
    { echo "Bitte nur eine der Optionen --sfu, --nur-sfu und --ohne-sfu angeben."; exit 1; }
  MEDIA=$1
}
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
    --sfu) want_media p2p,sfu ;;
    --nur-sfu) want_media sfu ;;
    --ohne-sfu) want_media p2p ;;
    --sfu-ip=*) SFU_IP=${arg#*=} ;;
    --sfu-port=*) SFU_PORT=${arg#*=} ;;
    -*) echo "Unbekannte Option: $arg"; exit 1 ;;
    *) ARGS+=("$arg") ;;
  esac
done
set -- "${ARGS[@]}"
USAGE="Aufruf: sudo bash einrichten.sh [--turn] [--veranstalter-verwaltung | --nginx-anmeldung] [--sfu | --nur-sfu | --ohne-sfu] [--sfu-ip=<IPv4>] [--sfu-port=<Port>] <Domain> <Release-Archiv>"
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
# The same for the media mode: the drop-in that hands the SFU secret to the app marks an
# installation with SFU, MEDIA_MODES in vidconfer.env tells whether P2P is still offered.
SFU_DROPIN=/etc/systemd/system/vidconfer.service.d/sfu.conf
SFU_ENV=/etc/vidconfer/sfu.env
PREVIOUS_MEDIA=p2p
if [ -f "$SFU_DROPIN" ]; then
  PREVIOUS_MEDIA=p2p,sfu
  if grep -qx 'MEDIA_MODES=sfu' /etc/vidconfer/vidconfer.env 2>/dev/null; then PREVIOUS_MEDIA=sfu; fi
fi
MEDIA=${MEDIA:-$PREVIOUS_MEDIA}
PREVIOUS_SFU=0
[ "$PREVIOUS_MEDIA" = p2p ] || PREVIOUS_SFU=1
SFU=0
[ "$MEDIA" = p2p ] || SFU=1

step() { printf '\n== %s\n' "$*"; }
# Last value of KEY in an env file; empty if the file or the key is missing.
env_value() {
  [ -f "$2" ] || return 0
  sed -n "s/^$1=//p" "$2" | tail -n 1
}
# A number kept from sfu.env, otherwise the default.
sfu_setting() {
  local value
  value=$(env_value "$1" "$SFU_ENV")
  if [[ $value =~ ^[0-9]{1,7}$ ]]; then echo "$value"; else echo "$2"; fi
}
# Dotted IPv4 without leading zeros, as the SFU parses it.
valid_ipv4() {
  local octet='(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])'
  [[ $1 =~ ^$octet(\.$octet){3}$ ]]
}
[ "$(id -u)" -eq 0 ] || { echo "Bitte mit sudo ausführen."; exit 1; }
[[ $DOMAIN =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ ]] ||
  { echo "Ungültige Domain: $DOMAIN"; exit 1; }
[ -f "$ARCHIVE" ] || { echo "Release-Archiv fehlt: $ARCHIVE"; exit 1; }
[ -x "$NODE" ] && "$NODE" -e 'process.exit(+process.versions.node.split(".")[0] >= 24 ? 0 : 1)' ||
  { echo "Node.js 24 oder neuer wird unter $NODE benötigt."; exit 1; }
NODE_BIN=$(dirname "$(readlink -f "$NODE")")

# The SFU settings are checked before anything changes. Port and public address are kept
# from sfu.env unless an option changes them.
OLD_SFU_PORT=""
if [ "$PREVIOUS_SFU" -eq 1 ]; then
  OLD_SFU_PORT=$(env_value SFU_MEDIA "$SFU_ENV")
  OLD_SFU_PORT=${OLD_SFU_PORT##*:}
fi
if [ "$SFU" -eq 1 ]; then
  SFU_PORT=${SFU_PORT:-$(env_value SFU_MEDIA "$SFU_ENV" | sed 's/.*://')}
  SFU_PORT=${SFU_PORT:-4421}
  [[ $SFU_PORT =~ ^[0-9]{4,5}$ ]] && [ "$SFU_PORT" -ge 1024 ] && [ "$SFU_PORT" -le 65535 ] &&
    [ "$SFU_PORT" -ne 3478 ] && [ "$SFU_PORT" -ne 4310 ] && [ "$SFU_PORT" -ne 4422 ] &&
    { [ "$SFU_PORT" -lt 49160 ] || [ "$SFU_PORT" -gt 49200 ]; } ||
    { echo "Ungültiger SFU-Port: $SFU_PORT (1024 bis 65535, nicht 3478, 4310, 4422 oder 49160 bis 49200)."; exit 1; }
  SFU_IP=${SFU_IP:-$(env_value SFU_PUBLIC_IP "$SFU_ENV")}
  # The domain must point to this server anyway (certificate), so its A record is the
  # public address; no outside service is asked.
  SFU_IP=${SFU_IP:-$(getent ahostsv4 "$DOMAIN" 2>/dev/null | awk 'NR == 1 { print $1 }' || true)}
  [ -n "$SFU_IP" ] ||
    { echo "Die öffentliche IPv4-Adresse für das SFU ist nicht ermittelbar; bitte --sfu-ip=<Adresse> angeben."; exit 1; }
  valid_ipv4 "$SFU_IP" && [[ ! $SFU_IP =~ ^(0|127)\. ]] ||
    { echo "Ungültige öffentliche IPv4-Adresse für das SFU: $SFU_IP"; exit 1; }
elif [ -n "$SFU_IP$SFU_PORT" ]; then
  echo "--sfu-ip und --sfu-port gelten nur zusammen mit --sfu oder --nur-sfu oder bei eingeschaltetem SFU."
  exit 1
fi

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

if [ "$SFU" -eq 1 ]; then
  step "SFU-Programm"
  # The binary lives in the release (sfu/vidconfer-sfu, root, 0755) and runs through
  # /opt/vidconfer/current: app and SFU always come from the same release, and switching
  # back to the previous release also switches back its SFU.
  SFU_BIN=$REL/sfu/vidconfer-sfu
  CURRENT_REL=$(readlink -f /opt/vidconfer/current 2>/dev/null || true)
  BUILD_USER=vidconfer-build
  BUILD_HOME=/var/cache/vidconfer-build
  # Hash of the SFU sources in a release; equal hashes allow reusing a binary.
  sfu_source_hash() {
    [ -f "$1/native/sfu/Cargo.toml" ] || return 0
    (cd "$1/native/sfu" && find . -type f ! -path './target/*' -print0 | LC_ALL=C sort -z |
      xargs -0 sha256sum | sha256sum | cut -d' ' -f1)
  }
  # Runs as the unprivileged build account with a clean environment.
  build_as() {
    runuser -u "$BUILD_USER" -- env -i PATH="$BUILD_HOME/cargo/bin:/usr/bin:/bin" HOME="$BUILD_HOME" \
      CARGO_HOME="$BUILD_HOME/cargo" RUSTUP_HOME="$BUILD_HOME/rustup" "$@"
  }
  SOURCE_HASH=$(sfu_source_hash "$REL")
  install -d -m 0755 "$REL/sfu"
  # (a) Prebuilt in the release archive (npm run package:release with SFU_BINARY). The
  # checksum guards against a damaged copy; the test run as nobody against a wrong
  # architecture or a too old glibc.
  if [ -f "$SFU_BIN" ] && [ -f "$SFU_BIN.sha256" ] &&
    (cd "$REL/sfu" && sha256sum --check --status vidconfer-sfu.sha256) &&
    chmod 0755 "$SFU_BIN" && runuser -u nobody -- "$SFU_BIN" --help >/dev/null 2>&1; then
    echo "Das mitgelieferte SFU-Programm ist geprüft."
  # (b) Unchanged sources: the binary of the running release is reused.
  elif [ -n "$SOURCE_HASH" ] && [ -n "$CURRENT_REL" ] && [ -x "$CURRENT_REL/sfu/vidconfer-sfu" ] &&
    [ "$(cat "$CURRENT_REL/sfu/quelle.sha256" 2>/dev/null)" = "$SOURCE_HASH" ]; then
    install -o root -g root -m 0755 "$CURRENT_REL/sfu/vidconfer-sfu" "$SFU_BIN"
    rm -f "$SFU_BIN.sha256"
    echo "Die SFU-Quellen sind unverändert; das Programm des laufenden Release wird übernommen."
  # (c) Build here from the sources in the archive, as an account without login and with
  # rustup in its own folder. Nothing of the toolchain lands in the system or runs as root.
  else
    [ -n "$SOURCE_HASH" ] ||
      { echo "Das Release-Archiv enthält weder ein passendes SFU-Programm noch die SFU-Quellen (native/sfu)."; exit 1; }
    [ ! -e "$SFU_BIN" ] || echo "Das mitgelieferte SFU-Programm passt nicht zu diesem Server; es wird hier gebaut."
    if ! dpkg -s build-essential >/dev/null 2>&1; then
      apt-get update -qq
      DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends build-essential
    fi
    id "$BUILD_USER" >/dev/null 2>&1 ||
      useradd --system --user-group --home-dir "$BUILD_HOME" --no-create-home --shell /usr/sbin/nologin "$BUILD_USER"
    install -d -m 0750 -o "$BUILD_USER" -g "$BUILD_USER" "$BUILD_HOME"
    if [ ! -x "$BUILD_HOME/cargo/bin/rustup" ]; then
      build_as curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$BUILD_HOME/rustup-init.sh"
      build_as sh "$BUILD_HOME/rustup-init.sh" -y -q --no-modify-path --profile minimal --default-toolchain none
      rm -f "$BUILD_HOME/rustup-init.sh"
    fi
    build_as rustup toolchain install stable --profile minimal
    build_as rustup default stable
    rm -rf "$BUILD_HOME/src"
    build_as cp -r "$REL/native/sfu" "$BUILD_HOME/src"
    # Rust needs a lot of memory per compiler process; below 2 GB one at a time.
    JOBS=$(nproc)
    [ "$(awk '/^MemTotal:/ { print $2 }' /proc/meminfo)" -ge 2000000 ] || JOBS=1
    echo "Das SFU wird auf diesem Server gebaut; auf kleinen Servern dauert das beim ersten Mal 10 bis 30 Minuten."
    # The target folder stays, so later releases only rebuild what changed.
    build_as env CARGO_TARGET_DIR="$BUILD_HOME/target" CARGO_BUILD_JOBS="$JOBS" AWS_LC_SYS_USE_SYSTEM=0 \
      cargo build --release --locked -p vidconfer-sfu --manifest-path "$BUILD_HOME/src/Cargo.toml"
    install -o root -g root -m 0755 "$BUILD_HOME/target/release/vidconfer-sfu" "$SFU_BIN"
    rm -f "$SFU_BIN.sha256"
    rm -rf "$BUILD_HOME/src"
    runuser -u nobody -- "$SFU_BIN" --help >/dev/null
  fi
  [ -z "$SOURCE_HASH" ] || printf '%s\n' "$SOURCE_HASH" >"$REL/sfu/quelle.sha256"
fi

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
SFU_ENV_BACKUP=""
if [ -f "$SFU_ENV" ]; then
  SFU_ENV_BACKUP=$(mktemp /root/vidconfer-sfu-env.XXXXXX)
  cp -p "$SFU_ENV" "$SFU_ENV_BACKUP"
fi
restore_env() {
  if [ -n "$ENV_BACKUP" ]; then
    cp -p "$ENV_BACKUP" /etc/vidconfer/vidconfer.env
  elif [ -f /etc/vidconfer/vidconfer.env ]; then
    sed -i '/^ORGANIZER_AUTH=/d; /^MEDIA_MODES=/d' /etc/vidconfer/vidconfer.env
  fi
  [ -z "$SFU_ENV_BACKUP" ] || cp -p "$SFU_ENV_BACKUP" "$SFU_ENV"
  # An SFU switched on in this run goes off again; the app stays with direct connections.
  if [ "$PREVIOUS_SFU" -eq 0 ] && [ -f "$SFU_DROPIN" ]; then
    rm -f "$SFU_DROPIN"
    systemctl disable --now --quiet vidconfer-sfu.service 2>/dev/null || true
    systemctl daemon-reload
  fi
}
remove_backups() {
  [ -z "$ENV_BACKUP" ] || rm -f "$ENV_BACKUP"
  [ -z "$SFU_ENV_BACKUP" ] || rm -f "$SFU_ENV_BACKUP"
}
trap 'status=$?; [ "$status" -eq 0 ] || restore_env; remove_backups' EXIT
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
if [ "$SFU" -eq 1 ]; then
  echo "MEDIA_MODES=$MEDIA" >>/etc/vidconfer/vidconfer.env
  # Like the TURN secret: generated once, 0600 root, never printed; systemd hands it to
  # both services as credential sfu-secret.
  if [ ! -s /etc/vidconfer/sfu-secret ]; then
    (umask 077 && head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >/etc/vidconfer/sfu-secret)
  fi
  chown root:root /etc/vidconfer/sfu-secret
  chmod 0600 /etc/vidconfer/sfu-secret
  # Limits for a small server; values edited in sfu.env are kept on later runs.
  cat >"$SFU_ENV.new" <<EOF
# VidConfer server mode (SFU), written by einrichten.sh. Port and address come from
# --sfu-port and --sfu-ip; the limits below may be edited and are kept on later runs.
# After a change: sudo systemctl restart vidconfer-sfu.service vidconfer.service
#
# Read by vidconfer-sfu.service:
SFU_MEDIA=0.0.0.0:$SFU_PORT
SFU_PUBLIC_IP=$SFU_IP
SFU_CONTROL=127.0.0.1:4422
# Sessions (participants in SFU rooms) on this server, in all rooms together.
SFU_MAX_SESSIONS=$(sfu_setting SFU_MAX_SESSIONS 40)
# Hard limit per room; keep it at or above SFU_ROOM_LIMIT.
SFU_MAX_ROOM_SIZE=$(sfu_setting SFU_MAX_ROOM_SIZE 30)
# Incoming media per participant (camera, microphone and screen together), kbit/s.
SFU_MAX_INGRESS_KBPS=$(sfu_setting SFU_MAX_INGRESS_KBPS 5000)
#
# Read by vidconfer.service (the app):
# Participants per room in SFU mode (at most 30).
SFU_ROOM_LIMIT=$(sfu_setting SFU_ROOM_LIMIT 20)
# Camera upload per participant in SFU mode, kbit/s. Every participant receives this from
# each of the others, so the server sends about participants x (participants - 1) x this.
SFU_MAX_KBPS=$(sfu_setting SFU_MAX_KBPS 1000)
EOF
  chmod 0644 "$SFU_ENV.new"
  mv "$SFU_ENV.new" "$SFU_ENV"
  install -m 0644 "$HERE/vidconfer-sfu.service" /etc/systemd/system/vidconfer-sfu.service
  install -d -m 0755 "$(dirname "$SFU_DROPIN")"
  cat >"$SFU_DROPIN" <<'EOF'
# Server mode (einrichten.sh --sfu). The app starts without the SFU as well and reconnects
# when it comes back, hence Wants= and not Requires=.
[Unit]
After=vidconfer-sfu.service
Wants=vidconfer-sfu.service

[Service]
EnvironmentFile=/etc/vidconfer/sfu.env
LoadCredential=sfu-secret:/etc/vidconfer/sfu-secret
EOF
  chmod 0644 "$SFU_DROPIN"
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
if [ "$SFU" -eq 1 ]; then
  systemctl enable --quiet vidconfer-sfu.service
  systemctl restart vidconfer-sfu.service
fi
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
# The SFU of the new release has to answer as well; otherwise the release is rolled back
# like one whose app does not start.
if [ "$healthy" -eq 1 ] && [ "$SFU" -eq 1 ]; then
  healthy=0
  for _ in $(seq 1 30); do
    if curl -fsS http://127.0.0.1:4422/health >/dev/null 2>&1; then healthy=1; break; fi
    sleep 0.5
  done
  if [ "$healthy" -ne 1 ]; then
    journalctl -u vidconfer-sfu.service -n 30 --no-pager
    echo "Das SFU dieses Release startet nicht."
  fi
fi
if [ "$healthy" -ne 1 ]; then
  journalctl -u vidconfer.service -n 30 --no-pager
  restore_env
  if [ -n "$PREVIOUS" ] && [ "$PREVIOUS" != "$REL" ]; then
    switch_to "$PREVIOUS"
    # restore_env has already stopped an SFU switched on in this run.
    if [ "$PREVIOUS_SFU" -eq 1 ]; then systemctl restart vidconfer-sfu.service; fi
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
remove_backups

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

UNITS=(vidconfer.service coturn.service)
if [ "$SFU" -eq 1 ]; then
  step "SFU (Servermodus): UDP $SFU_PORT"
  UNITS+=(vidconfer-sfu.service)
  if [ -n "$OLD_SFU_PORT" ] && [ "$OLD_SFU_PORT" != "$SFU_PORT" ]; then
    ufw delete allow "$OLD_SFU_PORT/udp" >/dev/null || true
  fi
  ufw allow "$SFU_PORT/udp" comment 'VidConfer SFU' >/dev/null
  case " $(hostname -I 2>/dev/null || true) " in
    *" $SFU_IP "*) ;;
    *) echo "Hinweis: $SFU_IP ist keine Adresse dieses Servers (1:1-NAT beim Anbieter?)." \
      "UDP $SFU_PORT muss dort auf diesen Server weitergeleitet werden; sonst --sfu-ip angeben." ;;
  esac
elif [ "$PREVIOUS_SFU" -eq 1 ]; then
  # The app already runs with MEDIA_MODES=p2p; only now does the SFU go away.
  step "SFU ausschalten"
  systemctl disable --now --quiet vidconfer-sfu.service || true
  rm -f "$SFU_DROPIN" /etc/systemd/system/vidconfer-sfu.service /etc/vidconfer/sfu-secret
  systemctl daemon-reload
  [ -z "$OLD_SFU_PORT" ] || ufw delete allow "$OLD_SFU_PORT/udp" >/dev/null || true
fi

step "Prüfung"
systemctl is-active "${UNITS[@]}"
curl -fsS "https://$DOMAIN/api/health"
echo
echo "Fertig: https://$DOMAIN"
case $MEDIA in
  p2p,sfu) echo "Servermodus eingeschaltet: Veranstalter wählen je Raum direkte Verbindungen oder das SFU." ;;
  sfu) echo "Servermodus eingeschaltet: alle Medien laufen über das SFU." ;;
esac
if [ "$SFU" -eq 1 ]; then
  echo "Das SFU kündigt $SFU_IP:$SFU_PORT (UDP) an; eine Cloud-Firewall davor muss diesen Port ebenfalls freigeben."
fi
if [ "$MODE" = app ]; then
  echo "Die Veranstalterverwaltung ist eingeschaltet; die nginx-Anmeldung gilt nicht mehr."
  echo "Erstes Admin-Konto anlegen: sudo vidconfer-verwaltung admin setzen <Name>"
  echo "Dann unter https://$DOMAIN/verwaltung anmelden und Veranstalter einladen."
else
  echo "Anmeldung zum Anlegen von Räumen setzen: sudo vidconfer-zugang setzen <Name>"
fi
