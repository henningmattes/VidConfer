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
| STUN | coturn ausschließlich als STUN auf UDP 3478, Konfiguration `/etc/turnserver.conf`; kein Medien-Relay |

Voraussetzungen: Node.js 24 oder neuer unter `/usr/local/bin/node`, nginx mit certbot, ein DNS-Eintrag der Domain auf den Server, eingehend TCP 80/443. Das Skript öffnet UDP 3478 in UFW.

## Einrichten und aktualisieren

Lokal `npm run build` und `npm run package:release` ausführen, dann Archiv und diesen Ordner auf den Server kopieren und dort starten:

```sh
sudo bash deploy/nginx-systemd/einrichten.sh video.example.de vidconfer-0.1.0.tar.gz
```

Ein erneuter Aufruf mit einem neueren Archiv aktualisiert die App. Startet das neue Release nicht, läuft das vorherige weiter.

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
sudo rm /etc/systemd/system/vidconfer.service && sudo systemctl daemon-reload
sudo rm /etc/nginx/sites-enabled/<Domain> /etc/nginx/sites-available/<Domain>
sudo nginx -t && sudo systemctl reload nginx
sudo certbot delete --cert-name <Domain>
sudo ufw delete allow 3478/udp
sudo rm -rf /opt/vidconfer /etc/vidconfer /var/lib/vidconfer /var/www/vidconfer /usr/local/sbin/vidconfer-zugang
sudo userdel vidconfer
```
