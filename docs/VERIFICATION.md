# Prüfnachweise

Stand: 12. Dezember 2026 für die automatisierten Prüfungen; der Belastungstest stammt vom 11. November 2026. Diese Datei unterscheidet implementierte Funktionen von tatsächlich ausgeführten Prüfungen. Der Quellcode und das lokale Serverpaket sind vorhanden; eine öffentliche Instanz wurde nicht eingerichtet.

## Umgebung

Windows, Node.js 26.12.1, npm 11.20, Playwright 1.65.0 und Chromium 158.0.8127.18. Die Browserprüfungen laufen mit getrennten Browser-Kontexten auf einem einzigen Rechner mit 32 GB Arbeitsspeicher über localhost. Kamera und Fenster werden aus synthetischen Quellen erzeugt; die Kamera verwendet das gemeinfreie NASA-Personenbild aus `tests/fixtures`. Das tatsächliche mitgelieferte ONNX-Modell läuft pro Kontext in WASM. Medien werden durch native WebRTC-Verbindungen übertragen.

Dies ist weder ein Test mit 30 getrennten physischen Geräten noch ein Internet-/Mobilfunktest. Insbesondere teilt sich der lokale Belastungstest die Ressourcen eines Rechners für sämtliche Sender und Empfänger.

## Automatisierte Funktionsprüfungen

| Prüfung | Ergebnis |
| --- | --- |
| `npm run build` | Vue-/Server-Typprüfung und beide Produktionsbuilds erfolgreich |
| `npm test` | 26 Prüfungen erfolgreich |
| `npm run test:e2e` | 5 Browserprüfungen erfolgreich |
| `npm audit --omit=dev` | Keine gemeldeten Schwachstellen in Laufzeitabhängigkeiten zum Prüfzeitpunkt |
| `docker compose --env-file deploy/production.env.example -f deploy/compose.yaml config --quiet` | Konfiguration gültig |
| `npm run package:release` und Paketprüfung | Archiv erstellt; SHA-256 und enthaltene Dateien geprüft; frische Laufzeitinstallation erfolgreich |

Die 26 Komponenten-/Integrationstests prüfen unter anderem getrennte Gastgeberlinks, Schlüsselbindung und Tokenzwecke, signierte SDP-Fingerprints und ICE-Nachrichten, Ablaufzeiten, den Ausschluss abgelaufener Teilnehmerberechtigungen, Passwortablehnung und scrypt-Salze, 30er-Kapazitätsgrenze, signierte Raumsperre, Einladungserneuerung, widersprüchliche Gastgeberzustände und asynchrone Kamera-/Mikrofon-/Fenster-Lebenszyklen. Seit 12. Dezember 2026 zusätzlich: Eine noch offene alte Vermittlungsverbindung wird nur mit frischem Besitznachweis ersetzt, sonst wird der Versuch zur Wiederholung abgewiesen; eine Entfernung samt neuem Zugangstoken erreicht nur zugelassene Teilnehmer, auch gerade zugelassene und zurückkehrende Gäste; nicht zugelassene Verbindungen und noch laufende Anmeldungen mit dem alten Zugangstoken werden abgewiesen. Eine Gegenprobe mit absichtlich wieder eingebauten Lücken ließ diesen Test in jedem Lauf fehlschlagen.

Die fünf Browserprüfungen umfassen:

1. Responsive Einstiegsseite ohne horizontalen Überlauf sowie Manifest, Icons und Service Worker.
2. Zwei geschützte Personenbilder mit echtem Modell, Hintergrundpixelvergleich, Mikrofon-abhängige Kameraqualität, zwei gleichzeitige synthetische Fenster, einzelne Freigabe beenden, Wiederverbindung in einem gesperrten Raum und sicherer Ausfall des Modell-Workers.
3. Ablehnung eines falschen Passworts ohne Konto oder unberechtigte Teilnahme.
4. Teilnehmer entfernen, alte Einladung sperren, neue Einladung verwenden, kein neues Zugangstoken beim entfernten Gerät und fortgesetzte Gast-zu-Gast-Medien nach dem Verlassen des Gastgebers.
5. Manipulierte signierte SDP-Fingerprints verhindern eine Medienverbindung.

Die Browser-Instrumentierung vergleicht die ursprünglichen Kameratracks mit den an `RTCPeerConnection` übergebenen Tracks. In diesen Prüfungen wurde keine unbearbeitete Kameraquelle angehängt. Zusätzlich werden unerwartete externe HTTP-Anfragen und JavaScript-Seitenfehler geprüft. Das ist ein konkreter Regressionsnachweis, keine allgemeine formale Sicherheitsgarantie.

## 30 Kameras und zwei Freigaben

Letzter vollständiger Messlauf: **2026-11-11, 12:23:10 UTC**, rund 83 Sekunden. Alle 30 Kameras wurden gleichzeitig eingeschaltet. Jeder Browser sollte 29 entfernte Kameras plus die Selbstansicht anzeigen; das entspricht 435 paarweisen Verbindungen beziehungsweise 870 lokalen PeerConnection-Endpunkten. Zwei zusätzliche synthetische Fenster wurden geteilt. Der Bildfortschritt wurde für jedes einzelne Empfangsvideo über acht Sekunden verglichen.

| Offene Mikrofone | Verbundene PeerConnection-Endpunkte | Empfangsvideos mit zuvor empfangenen Bildern | Jedes Empfangsvideo macht weiter Bildfortschritt | Vollständige Medienverbindungen einschließlich Freigaben |
| --- | --- | --- | --- | --- |
| 0 | 870 / 870 | 870 / 870 | Ja | Ja |
| 2 | 870 / 870 | 870 / 870 | Ja | Ja |
| 6 | 870 / 870 | 870 / 870 | Nein, einzelne Bilder stocken | Ja |
| 30 | 739 / 870 | 870 / 870 | Nein | Nein |

In allen vier Profilen passten sämtliche 30 Kamera-Kacheln in die Galerie. Kein unbearbeiteter Kameratrack wurde angehängt, keine externe HTTP-Anfrage und kein JavaScript-Seitenfehler wurde beobachtet. Ein schon sichtbares Videobild allein beweist keine noch laufende Verbindung; deshalb werden Bildfortschritt und Verbindungsstatus getrennt ausgewertet.

**Ergebnis:** Der lokale Nachweis für 30 Kameras mit zwei offenen Mikrofonen und zwei Freigaben ist erbracht. Die gesamte Matrix mit vielen gleichzeitig offenen Mikrofonen besteht diesen Belastungstest noch nicht. Die Software begrenzt deshalb weder heimlich die sichtbaren Kameras noch die Zahl offener Mikrofone; der Test meldet den unvollständigen Lauf mit einem Fehlerstatus. Eine pauschale 30-Personen-Freigabe ist nicht gerechtfertigt.

Die konkreten adaptiven Obergrenzen stehen in `ARCHITECTURE.md`. Bei großer Runde und mehr als zwölf offenen Mikrofonen sinkt die Zielbildrate auf 2 beziehungsweise 3 Bilder/s; auch damit wurde das letzte Profil im beschriebenen gemeinsamen Testrechner nicht vollständig stabil. Eine verteilte Messung muss feststellen, wie viel hiervon auf den gemeinsamen Rechner und wie viel auf die einzelnen Browser entfällt.

Reproduktion in PowerShell:

```powershell
$env:MICROPHONES = '0,2,6,30'
$env:LOAD_SCREENS = '2'
$env:LOAD_WAIT_SECONDS = '120'
npm run test:load
```

Der Treiber schreibt `artifacts/load-30.json` und einen Screenshot. Diese erzeugten Dateien gehören nicht zum Quellcode und werden bei späteren Läufen überschrieben. Standardmäßig prüft `npm run test:load` die Profile 0 und 2 ohne zusätzliche Freigaben.

## Modell, Netzwerk und Auslieferung

- ONNX-Modell: 462352 Bytes; SHA-256 `3241ac4ad8aa35bdaf33946776db29f7c283a413aa0b0dacb9483594b4531aad`. Herkunft, Revision, Lizenzdokumente und Tensorlayout liegen unter `assets/models` und `licenses/models`.
- Modell und WASM werden ausschließlich vom eigenen Ursprung geladen. Die an die Anwendung gebundene Modellprüfsumme wird vor Verwendung verifiziert. Keine MediaPipe-Laufzeit ist eingebunden.
- Die lokalen Messungen verwenden keine öffentliche STUN-Infrastruktur. Eine echte Internetverbindung mit eigenem STUN bleibt gesondert zu prüfen. Die Anwendung lehnt TURN-Konfigurationen ab.
- Docker-Compose wurde syntaktisch geprüft; die fixierten Image-Digests wurden am öffentlichen Registry-Endpunkt verifiziert. Ein Container-Build oder Container-Lauf wurde lokal **nicht** ausgeführt, weil der Docker-Daemon nicht lief.
- Der erste GitHub-Actions-Lauf im öffentlichen Repository (12. Dezember 2026) bestand Build, Tests und Browserprüfungen und scheiterte nur an `npm audit --omit=dev`: `ws` 8.22.2 hatte eine Schwachstelle (GHSA-37g9-w4hg-h9qr). `ws` wurde auf 8.23.2 aktualisiert, `glob` und `minimatch` ebenfalls; die Actions sind seitdem auf Commit-SHAs fixiert. Der erneute CI-Lauf folgt mit dem nächsten Push.
- Das Serverarchiv wurde in einen getrennten temporären Ordner außerhalb des Quellcodeverzeichnisses entpackt. Dort wurden mit `npm ci --omit=dev --ignore-scripts` 126 Laufzeitpakete frisch installiert. Der entpackte Dienst lief auf Port 4320; Health-Endpunkt, Modellprüfsumme und eine beidseitige Browser-Videokonferenz mit tatsächlicher lokaler Freistellung waren erfolgreich. Kein unbearbeiteter Kameratrack wurde angehängt. Der Prüfdienst wurde anschließend beendet.

## Offene Abnahme

Echte Windows-/Linux-/macOS-/Android-/iPhone-/iPad-Geräte mit unterschiedlichen Routern und Internetanschlüssen; länger laufende 30er-Konferenzen einschließlich vieler offener Mikrofone; reale Auswahl und Minimierung zweier Fenster je Desktopplattform; Audioqualität, Echounterdrückung, Last und Akkuverbrauch auf Mobilgeräten; unabhängige Sicherheitsprüfung des Authentifizierungs-/Wiederverbindungsprotokolls; tatsächlicher HTTPS-/STUN- und Containerbetrieb auf dem Zielserver.

Ohne Medienrelay bleiben Verbindungen in bestimmten Netzen prinzipiell unmöglich. Dazu wird keine erfolgreiche Abnahme behauptet. Die konkreten Vertrauensgrenzen sind in `SECURITY.md` beschrieben.
