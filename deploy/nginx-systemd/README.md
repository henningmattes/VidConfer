# Betrieb mit vorhandenem nginx und systemd

Diese Variante passt zu einem Ubuntu-Server, auf dem nginx mit certbot bereits andere Websites ausliefert. Sie legt nur Eigenes an und ändert keine anderen Sites. Docker ist nicht nötig, und der Server baut nichts: Das Release-Archiv enthält die fertige App.

| Was | Ort |
| --- | --- |
| Dienst | `vidconfer.service`, Konto `vidconfer` ohne Shell, nur `127.0.0.1:4310` |
| Releases | `/opt/vidconfer/releases/<Zeitstempel>`, aktiv über den Link `/opt/vidconfer/current` (die letzten fünf bleiben) |
| Einstellungen | `/etc/vidconfer/vidconfer.env` |
| Raumdaten | `/var/lib/vidconfer` (nur Raumzustände und Hashes; keine Medien, Schlüssel oder Links) |
| nginx | `/etc/nginx/sites-available/<Domain>`, Zertifikat von Let's Encrypt per Webroot `/var/www/vidconfer/acme` |
| Anmeldung zum Anlegen von Räumen | `/etc/vidconfer/htpasswd`, Verwaltung mit `sudo vidconfer-zugang` |
| STUN | coturn ausschließlich als STUN auf UDP 3478, Konfiguration `/etc/turnserver.conf`; kein Medien-Relay (Standard) |
| TURN (optional, `--turn`) | coturn zusätzlich als Relay-Rückfallebene auf 3478 UDP/TCP, Relay-Ports UDP 49160–49200; Geheimnis `/etc/vidconfer/turn-secret` |

Voraussetzungen: Node.js 24 oder neuer unter `/usr/local/bin/node`, nginx mit certbot, ein DNS-Eintrag der Domain auf den Server, eingehend TCP 80/443. Das Skript öffnet UDP 3478 in UFW.

## Einrichten und aktualisieren

Lokal `npm run build` und `npm run package:release` ausführen, dann Archiv und diesen Ordner auf den Server kopieren und dort starten:

```sh
sudo bash deploy/nginx-systemd/einrichten.sh video.example.de vidconfer-0.1.0.tar.gz
```

Ein erneuter Aufruf mit einem neueren Archiv aktualisiert die App. Startet das neue Release nicht, läuft das vorherige weiter.

## TURN-Relay als Rückfallebene (optional)

Liegen Teilnehmer hinter einem symmetrischen NAT (manche Router, Mobilfunk, Firmennetze), kommt keine direkte Verbindung zustande; sie bleiben bei „Verbindet …“. Dann hilft ein eigener TURN-Relay:

```sh
sudo bash deploy/nginx-systemd/einrichten.sh --turn video.example.de vidconfer-0.1.0.tar.gz
```

Das Skript

- erzeugt einmalig ein zufälliges Geheimnis in `/etc/vidconfer/turn-secret` (0600, root) und behält es bei späteren Aufrufen,
- übergibt es dem Dienst über systemd `LoadCredential` (Drop-in `/etc/systemd/system/vidconfer.service.d/turn.conf`). Das ist sicherer als eine für das Dienstkonto lesbare Datei: Das Geheimnis liegt weder in `vidconfer.env` (0644) noch in der Umgebung des Prozesses und ist nur für diesen Dienst lesbar,
- ergänzt `TURN_URLS` (UDP und TCP auf Port 3478) in `vidconfer.env`,
- schreibt `/etc/turnserver.conf` aus `coturn-turn.conf` (0640, root:turnserver, da coturn das Geheimnis als `static-auth-secret` braucht): `use-auth-secret`, `realm=<Domain>`, Relay-Ports 49160–49200, keine Weiterleitung in private, Loopback-, Link-Local-, CGNAT- und eigene Serveradressen, kein TCP-Relay, keine CLI, Kontingente `user-quota=12`, `total-quota=40`,
- öffnet in UFW zusätzlich 3478/tcp und 49160:49200/udp. Eine Cloud-Firewall davor muss dieselben Ports freigeben.

Browser bevorzugen weiterhin direkte Wege; der Relay trägt nur Verbindungen, die sonst scheitern, und leitet ausschließlich verschlüsselte DTLS-SRTP-Pakete weiter. Im Dialog „Deine Verbindung“ steht je Gegenstelle „Direkt“ oder „Über Relay (verschlüsselt)“. Der Relay-Portbereich reicht für etwa 40 gleichzeitige Relay-Zuweisungen; für größere Runden über Relay `max-port` und die UFW-Regel erweitern. Liegt der Server hinter 1:1-NAT (manche Cloud-Anbieter), in `/etc/turnserver.conf` zusätzlich `external-ip=<öffentliche IP>/<private IP>` setzen.

Einmal eingeschaltet bleibt TURN bei Aktualisierungen aktiv. Ohne `--turn` bleibt eine bestehende Installation bei reinem STUN. Abschalten:

```sh
sudo rm /etc/systemd/system/vidconfer.service.d/turn.conf /etc/vidconfer/turn-secret
sudo bash deploy/nginx-systemd/einrichten.sh video.example.de vidconfer-0.1.0.tar.gz
sudo ufw delete allow 3478/tcp && sudo ufw delete allow 49160:49200/udp
```

## Wer darf Räume anlegen?

Nur Personen mit einer Anmeldung. Der Browser fragt beim Anlegen eines Raums nach Benutzername und Passwort; zuverlässig immer über die Adresse `https://<Domain>/anmelden`, die danach die Startseite öffnet. Gäste mit Einladungslink brauchen keine Anmeldung.

```sh
sudo vidconfer-zugang setzen Henning
sudo vidconfer-zugang liste
sudo vidconfer-zugang entfernen Henning
```

## Entfernen

```sh
sudo systemctl disable --now vidconfer.service coturn.service
sudo rm -rf /etc/systemd/system/vidconfer.service /etc/systemd/system/vidconfer.service.d && sudo systemctl daemon-reload
sudo rm /etc/nginx/sites-enabled/<Domain> /etc/nginx/sites-available/<Domain>
sudo nginx -t && sudo systemctl reload nginx
sudo certbot delete --cert-name <Domain>
sudo ufw delete allow 3478/udp
sudo ufw delete allow 3478/tcp; sudo ufw delete allow 49160:49200/udp  # nur nach --turn
sudo rm -rf /opt/vidconfer /etc/vidconfer /var/lib/vidconfer /var/www/vidconfer /usr/local/sbin/vidconfer-zugang
sudo userdel vidconfer
```
