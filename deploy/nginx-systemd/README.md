# Betrieb mit vorhandenem nginx und systemd

Diese Variante passt zu einem Ubuntu-Server, auf dem nginx mit certbot bereits andere Websites ausliefert. Sie legt nur Eigenes an und ändert keine anderen Sites. Docker ist nicht nötig, und der Server baut nichts: Das Release-Archiv enthält die fertige App.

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
sudo rm -rf /etc/systemd/system/vidconfer.service /etc/systemd/system/vidconfer.service.d && sudo systemctl daemon-reload
sudo rm /etc/nginx/sites-enabled/<Domain> /etc/nginx/sites-available/<Domain>
sudo nginx -t && sudo systemctl reload nginx
sudo certbot delete --cert-name <Domain>
sudo ufw delete allow 3478/udp
sudo ufw delete allow 3478/tcp; sudo ufw delete allow 49160:49200/udp  # nur nach --turn
sudo rm -rf /opt/vidconfer /etc/vidconfer /var/lib/vidconfer /var/www/vidconfer /usr/local/sbin/vidconfer-zugang /usr/local/sbin/vidconfer-verwaltung
sudo userdel vidconfer
```
