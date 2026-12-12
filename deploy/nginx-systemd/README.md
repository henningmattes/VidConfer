# Betrieb mit vorhandenem nginx und systemd

Diese Variante passt zu einem Ubuntu-Server, auf dem nginx mit certbot bereits andere Websites ausliefert. Sie legt nur Eigenes an und ändert keine anderen Sites. Docker ist nicht nötig, und der Server baut nichts: Das Release-Archiv enthält die fertige App. Einzige Ausnahme ist der optionale Servermodus, wenn das Archiv kein fertiges SFU-Programm enthält (siehe unten).

| Was                                          | Ort                                                                                                                                                                         |
| -------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Dienst                                       | `vidconfer.service`, Konto `vidconfer` ohne Shell, nur `127.0.0.1:4310`                                                                                                     |
| Releases                                     | `/opt/vidconfer/releases/<Zeitstempel>`, aktiv über den Link `/opt/vidconfer/current` (die letzten fünf bleiben)                                                            |
| Einstellungen                                | `/etc/vidconfer/vidconfer.env`                                                                                                                                              |
| Raumdaten                                    | `/var/lib/vidconfer` (nur Raumzustände und Hashes; keine Medien, Schlüssel oder Links)                                                                                      |
| nginx                                        | `/etc/nginx/sites-available/<Domain>`, Zertifikat von Let's Encrypt per Webroot `/var/www/vidconfer/acme`                                                                   |
| Anmeldung zum Anlegen von Räumen             | `/etc/vidconfer/htpasswd`, Verwaltung mit `sudo vidconfer-zugang`                                                                                                           |
| Optional stattdessen: Veranstalterverwaltung | nur mit `--veranstalter-verwaltung`: Konten in `/var/lib/vidconfer/accounts.sqlite`, Admins mit `sudo vidconfer-verwaltung`, Veranstalter auf `https://<Domain>/verwaltung` |
| STUN                                         | coturn ausschließlich als STUN auf UDP 3478, Konfiguration `/etc/turnserver.conf`; kein Medien-Relay (Standard)                                                             |
| TURN (optional, `--turn`)                    | coturn zusätzlich als Relay-Rückfallebene auf 3478 UDP/TCP, Relay-Ports UDP 49160–49200; Geheimnis `/etc/vidconfer/turn-secret`                                             |
| Servermodus (optional, `--sfu`)              | `vidconfer-sfu.service` auf UDP 4421, Programm im Release unter `sfu/vidconfer-sfu`, Einstellungen `/etc/vidconfer/sfu.env`, Geheimnis `/etc/vidconfer/sfu-secret`          |

Voraussetzungen: Node.js 24 oder neuer unter `/usr/local/bin/node`, nginx mit certbot, ein DNS-Eintrag der Domain auf den Server, eingehend TCP 80/443. Das Skript öffnet UDP 3478 in UFW (im Servermodus zusätzlich UDP 4421).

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

## Servermodus mit SFU (optional)

Ohne weitere Option verbinden sich die Teilnehmer direkt miteinander (P2P), wie bisher. Im Servermodus schickt jeder Teilnehmer seine Medien stattdessen einmal an das eigene SFU (Selective Forwarding Unit) auf diesem Server, das sie an die anderen weiterleitet. Das bringt zweierlei:

- In Räumen über das SFU sehen die Teilnehmer die IP-Adressen der anderen nicht mehr, nur die des Servers.
- Größere Runden werden möglich, weil niemand mehr an jeden anderen einzeln senden muss.

Die Medien bleiben Ende-zu-Ende-verschlüsselt (SFrame): Die Schlüssel liegen nur in den Browsern, das SFU hat keinen und kann Bild und Ton nicht entschlüsseln. Es sieht aber Metadaten, also wer wann mit welcher Adresse in welchem Raum ist und wie viele Daten fließen. Das SFU ist ein eigener Prozess (`native/sfu`, Rust); die App steuert es über eine nur lokal erreichbare Verbindung auf `127.0.0.1:4422` und meldet nur Teilnehmer an, die sie selbst zugelassen hat.

```sh
sudo bash deploy/nginx-systemd/einrichten.sh --sfu video.example.de vidconfer-0.1.0.tar.gz
```

| Option              | Wirkung                                                                                                 |
| ------------------- | ------------------------------------------------------------------------------------------------------- |
| `--sfu`             | Servermodus zusätzlich (`MEDIA_MODES=p2p,sfu`): Veranstalter wählen je Raum direkt oder über das SFU    |
| `--nur-sfu`         | alle Räume über das SFU (`MEDIA_MODES=sfu`)                                                             |
| `--ohne-sfu`        | zurück zu reinen Direktverbindungen (`MEDIA_MODES=p2p`), SFU stoppen und entfernen                      |
| `--sfu-ip=<IPv4>`   | öffentliche Adresse, die das SFU den Browsern nennt; Standard ist die Adresse, auf die die Domain zeigt |
| `--sfu-port=<Port>` | UDP-Port für alle Medien aller Räume, Standard 4421                                                     |

Einmal eingeschaltet bleibt der Servermodus bei Aktualisierungen in der gewählten Form erhalten, genau wie TURN. Ohne eine der drei Optionen bleibt eine bestehende Installation bei ihrem Modus, eine ohne SFU also unverändert. Die Optionen lassen sich mit `--turn` und der Wahl der Anmeldung kombinieren. TURN bleibt für die P2P-Räume sinnvoll; das SFU selbst braucht keinen Relay, solange UDP zum Server durchkommt.

Das Skript

- erzeugt einmalig ein zufälliges Steuergeheimnis in `/etc/vidconfer/sfu-secret` (0600, root), zeigt es nie an und übergibt es beiden Diensten über systemd `LoadCredential`; der App über den Drop-in `/etc/systemd/system/vidconfer.service.d/sfu.conf`,
- schreibt `/etc/vidconfer/sfu.env` (0644, ohne Geheimnis) mit Port, öffentlicher Adresse und Grenzen und ergänzt `MEDIA_MODES` in `vidconfer.env`,
- installiert `vidconfer-sfu.service`, startet das SFU und wartet auf `http://127.0.0.1:4422/health`,
- öffnet in UFW den UDP-Port des SFU. Eine Cloud-Firewall davor muss ihn ebenfalls freigeben.

Startet das SFU des neuen Release nicht, gilt das Release als fehlgeschlagen: Das vorherige läuft mit seinen bisherigen Einstellungen weiter, ein gerade erst eingeschaltetes SFU geht wieder aus. Die App selbst startet auch ohne SFU und verbindet sich neu, sobald es wieder läuft; P2P-Räume sind davon nicht betroffen.

### Woher das SFU-Programm kommt

Das Programm gehört zum Release (`/opt/vidconfer/releases/<Zeitstempel>/sfu/vidconfer-sfu`, root, 0755) und läuft über `/opt/vidconfer/current`. So passen App und SFU immer zusammen, und das Zurückschalten auf ein älteres Release nimmt dessen SFU mit. Das Skript prüft der Reihe nach:

1. **Fertig im Release-Archiv** (empfohlen): Der Workflow „Release package with SFU“ (`.github/workflows/release-sfu.yml`, auf Ubuntu 24.04) oder `SFU_BINARY=<Programm> npm run package:release` legt `sfu/vidconfer-sfu` und `sfu/vidconfer-sfu.sha256` ins Archiv. Das Skript prüft die Prüfsumme und ob das Programm auf diesem Server läuft (Architektur x86-64, glibc).
2. **Unverändert seit dem laufenden Release**: Sind die SFU-Quellen gleich, übernimmt das Skript das Programm des laufenden Release.
3. **Auf dem Server gebaut**: Jedes Archiv enthält die Quellen (`native/sfu`). Das Skript installiert `build-essential`, legt das Konto `vidconfer-build` ohne Anmeldung an und baut als dieses Konto mit rustup in `/var/cache/vidconfer-build` (`cargo build --release --locked`). Weder Rust noch der Build laufen als root, und nur das fertige Programm landet im Release. Der erste Bau braucht Internet, etwa 2 GB Platz und auf kleinen Servern 10 bis 30 Minuten; unter 2 GB Arbeitsspeicher baut er nur einen Teil gleichzeitig, eine Auslagerungsdatei hilft. Spätere Releases bauen nur noch Geändertes.

Den Bauordner braucht nur Variante 3; wer ihn nicht mehr braucht: `sudo rm -rf /var/cache/vidconfer-build && sudo userdel vidconfer-build`.

### Last und Grenzen

Jeder Teilnehmer sendet sein Bild einmal (etwa 0,3 bis 1,5 Mbit/s) und empfängt das aller anderen. Der Server sendet daher bis zu Teilnehmer × (Teilnehmer − 1) × Kamerarate: bei 1 Mbit/s und 10 Teilnehmern etwa 90 Mbit/s, bei 5 Teilnehmern etwa 20 Mbit/s. Auf einem Desktop-Rechner gemessen (Loopback):

| Teilnehmer in einem Raum | CPU (ein Kern) | Arbeitsspeicher |
| ------------------------ | -------------- | --------------- |
| 3                        | etwa 2 %       | 11 MB           |
| 10                       | etwa 19 %      | 30 MB           |
| 20                       | etwa 65 %      | 86 MB           |

Die Medien laufen in einem Thread, also auf höchstens einem Kern; ein kleiner Server-Kern ist deutlich langsamer als ein Desktop. Deshalb setzt das Skript zurückhaltende Grenzen in `/etc/vidconfer/sfu.env`:

| Einstellung            | Standard | Bedeutung                                                                            |
| ---------------------- | -------- | ------------------------------------------------------------------------------------ |
| `SFU_ROOM_LIMIT`       | 20       | Teilnehmer je Raum im Servermodus (höchstens 30), von der App geprüft                |
| `SFU_MAX_KBPS`         | 1000     | Kamerarate je Teilnehmer im Servermodus in kbit/s                                    |
| `SFU_MAX_SESSIONS`     | 40       | Teilnehmer im Servermodus in allen Räumen zusammen, vom SFU geprüft                  |
| `SFU_MAX_ROOM_SIZE`    | 30       | harte Obergrenze je Raum im SFU; nicht kleiner als `SFU_ROOM_LIMIT`                  |
| `SFU_MAX_INGRESS_KBPS` | 5000     | eingehende Medien je Teilnehmer (Kamera, Mikrofon und Bildschirm zusammen) in kbit/s |

Geänderte Werte bleiben bei späteren Aufrufen von `einrichten.sh` erhalten und gelten nach `sudo systemctl restart vidconfer-sfu.service vidconfer.service`. Zusätzlich begrenzt systemd das SFU auf 256 MB Arbeitsspeicher und 32 Threads; die CPU ist nicht gedeckelt, weil eine harte Grenze jedes Gespräch ruckeln ließe. Steht der Server hinter 1:1-NAT, nennt das SFU die öffentliche Adresse der Domain und lauscht auf allen eigenen Adressen; der Anbieter muss den UDP-Port weiterleiten. Nennt die Domain nicht den Server (etwa hinter einem CDN), `--sfu-ip` angeben. Nur IPv4 wird angekündigt.

Das SFU läuft ohne eigenes Konto (`DynamicUser`, bei jedem Start eine neue unprivilegierte Kennung), darf nirgends schreiben, die Raumdaten der App nicht lesen und nur IP-Verbindungen öffnen; die übrige Härtung entspricht `vidconfer.service`, ergänzt um einen Systemaufruf-Filter und das Verbot ausführbaren Speichers.

### Status, Protokoll, Abschalten

```sh
systemctl status vidconfer-sfu
journalctl -u vidconfer-sfu -n 50
curl -fsS http://127.0.0.1:4422/health
```

Das Steuergeheimnis erscheint nie im Protokoll. Bei einer falschen Einstellung in `sfu.env` beendet sich das SFU mit Code 2 und wird nicht neu gestartet; der Grund steht im Protokoll.

Abschalten, zurück zu reinen Direktverbindungen:

```sh
sudo bash deploy/nginx-systemd/einrichten.sh --ohne-sfu video.example.de vidconfer-0.1.0.tar.gz
```

Das Skript stellt zuerst die App auf `MEDIA_MODES=p2p` um und entfernt erst danach Dienst, Drop-in, Geheimnis und UFW-Regel. `/etc/vidconfer/sfu.env` bleibt für ein späteres erneutes Einschalten erhalten.

Die Docker-Variante (`deploy/compose.yaml`) enthält das SFU noch nicht und bleibt bei Direktverbindungen.

## Wer darf Räume anlegen?

Nur Personen mit einer Anmeldung. Der Browser fragt beim Anlegen eines Raums nach Benutzername und Passwort; zuverlässig immer über die Adresse `https://<Domain>/anmelden`, die danach die Startseite öffnet. Gäste mit Einladungslink brauchen keine Anmeldung.

```sh
sudo vidconfer-zugang setzen Henning
sudo vidconfer-zugang liste
sudo vidconfer-zugang entfernen Henning
```

Das ist die Voreinstellung. Ein erneuter Aufruf von `einrichten.sh` ohne `--veranstalter-verwaltung` oder `--nginx-anmeldung` behält den gerade eingestellten Modus bei (auch zusammen mit `--turn`).

### Optional: Veranstalterverwaltung in der App

Statt der nginx-Anmeldung kann VidConfer selbst prüfen, wer Räume anlegt (`ORGANIZER_AUTH=app`). Admins laden dann auf `https://<Domain>/verwaltung` Veranstalter ein; jede Person legt ihr Passwort über einen eigenen Einrichtungslink selbst fest, die Admins erfahren es nicht. Veranstalter melden sich unter `https://<Domain>/anmelden` an. Gäste brauchen weiterhin nur ihren Einladungslink.

```sh
sudo bash deploy/nginx-systemd/einrichten.sh --veranstalter-verwaltung video.example.de vidconfer-0.1.0.tar.gz
sudo vidconfer-verwaltung admin setzen Henning
```

Das Skript ergänzt `ORGANIZER_AUTH=app` in `/etc/vidconfer/vidconfer.env`, installiert `/usr/local/sbin/vidconfer-verwaltung` und ersetzt die nginx-Site durch `nginx-site-veranstalter.conf`: ohne Basic Auth für `/api/rooms` und `/anmelden`, dafür mit einer zusätzlichen Grenze von zehn Anmeldeversuchen je Minute und Adresse. Die nginx-Site wird erst umgestellt, wenn das neue Release meldet, dass es die Anmeldung selbst durchsetzt; andernfalls läuft das vorherige Release mit der bisherigen nginx-Anmeldung weiter. Scheitert ein Schritt, bevor Release und nginx-Site zusammenpassen, stellt das Skript auch `/etc/vidconfer/vidconfer.env` wieder her; ein späterer Neustart oder ein erneuter Aufruf ohne Option übernimmt den nicht wirksam gewordenen Modus also nicht.

Admin-Konten gibt es nur über diesen Befehl auf dem Server, nie über die Weboberfläche. Er läuft als Dienstkonto `vidconfer` und fragt das Passwort verdeckt ab:

```sh
sudo vidconfer-verwaltung admin setzen <Name>      # anlegen oder Passwort ändern; beendet dessen Sitzungen
sudo vidconfer-verwaltung admin liste
sudo vidconfer-verwaltung admin entfernen <Name>
```

Auf `/verwaltung` legen Admins Veranstalter an. Der angezeigte Einrichtungslink ist 24 Stunden gültig, nur einmal verwendbar und nur in diesem Moment sichtbar; bitte vertraulich weitergeben. Außerdem lassen sich Veranstalter deaktivieren und wieder aktivieren, mit einem neuen Einrichtungslink zurücksetzen (das alte Passwort gilt dann nicht mehr) und entfernen. Deaktivieren, Zurücksetzen und Entfernen beenden sofort alle Sitzungen dieser Person, nicht aber Konferenzen, die sie bereits angelegt hat. Die Konten liegen in `/var/lib/vidconfer/accounts.sqlite` und gehören in die Datensicherung.

Zurück zur nginx-Anmeldung:

```sh
sudo bash deploy/nginx-systemd/einrichten.sh --nginx-anmeldung video.example.de vidconfer-0.1.0.tar.gz
sudo vidconfer-zugang liste
```

Dabei schaltet das Skript zuerst die nginx-Anmeldung wieder ein und erst danach die Prüfung in der App aus, sodass das Anlegen von Räumen zu keinem Zeitpunkt offen ist. Ist `/etc/vidconfer/htpasswd` leer, kann bis zum nächsten `sudo vidconfer-zugang setzen <Name>` niemand Räume anlegen. Die Veranstalterkonten bleiben in `accounts.sqlite` für ein späteres erneutes Einschalten erhalten; wer sie nicht mehr braucht, löscht sie mit `sudo rm /var/lib/vidconfer/accounts.sqlite*`.

## Entfernen

```sh
sudo systemctl disable --now vidconfer.service coturn.service
sudo systemctl disable --now vidconfer-sfu.service  # nur nach --sfu oder --nur-sfu
sudo rm -rf /etc/systemd/system/vidconfer.service /etc/systemd/system/vidconfer.service.d /etc/systemd/system/vidconfer-sfu.service && sudo systemctl daemon-reload
sudo rm /etc/nginx/sites-enabled/<Domain> /etc/nginx/sites-available/<Domain>
sudo nginx -t && sudo systemctl reload nginx
sudo certbot delete --cert-name <Domain>
sudo ufw delete allow 3478/udp
sudo ufw delete allow 3478/tcp; sudo ufw delete allow 49160:49200/udp  # nur nach --turn
sudo ufw delete allow 4421/udp  # nur im Servermodus (oder der mit --sfu-port gewählte Port)
sudo rm -rf /opt/vidconfer /etc/vidconfer /var/lib/vidconfer /var/www/vidconfer /usr/local/sbin/vidconfer-zugang /usr/local/sbin/vidconfer-verwaltung
sudo userdel vidconfer
sudo rm -rf /var/cache/vidconfer-build && sudo userdel vidconfer-build  # nur wenn das SFU auf dem Server gebaut wurde
```
