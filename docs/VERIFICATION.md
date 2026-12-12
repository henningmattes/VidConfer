# Prüfnachweise

Stand: 12. Dezember 2026 für die automatisierten Prüfungen; der Belastungstest stammt vom 11. November 2026. Diese Datei unterscheidet implementierte Funktionen von tatsächlich ausgeführten Prüfungen. Der Quellcode und das lokale Serverpaket sind vorhanden; eine öffentliche Instanz wurde nicht eingerichtet.

## Umgebung

Windows, Node.js 26.12.1, npm 11.20, Playwright 1.65.0 und Chromium 158.0.8127.18. Die Browserprüfungen laufen mit getrennten Browser-Kontexten auf einem einzigen Rechner mit 32 GB Arbeitsspeicher über localhost. Kamera und Fenster werden aus synthetischen Quellen erzeugt; die Kamera verwendet das gemeinfreie NASA-Personenbild aus `tests/fixtures`. Das tatsächliche mitgelieferte ONNX-Modell läuft pro Kontext in WASM. Medien werden durch native WebRTC-Verbindungen übertragen.

Dies ist weder ein Test mit 30 getrennten physischen Geräten noch ein Internet-/Mobilfunktest. Insbesondere teilt sich der lokale Belastungstest die Ressourcen eines Rechners für sämtliche Sender und Empfänger.

## Automatisierte Funktionsprüfungen

| Prüfung                                                                                         | Ergebnis                                                                                          |
| ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `npm run build`                                                                                 | Vue-/Server-Typprüfung und beide Produktionsbuilds erfolgreich                                    |
| `npm test`                                                                                      | 53 Prüfungen erfolgreich                                                                          |
| `npm run test:e2e` mit `E2E_PORT=4430`                                                          | 12 Browserprüfungen erfolgreich                                                                   |
| `npx prettier --check` auf allen geänderten Dateien                                             | Formatierung eingehalten                                                                          |
| `npm audit --omit=dev`                                                                          | Keine gemeldeten Schwachstellen in Laufzeitabhängigkeiten zum Prüfzeitpunkt                       |
| `docker compose --env-file deploy/production.env.example -f deploy/compose.yaml config --quiet` | Konfiguration gültig                                                                              |
| `npm run package:release` und Paketprüfung                                                      | Archiv erstellt; SHA-256 und enthaltene Dateien geprüft; frische Laufzeitinstallation erfolgreich |

Die 26 Komponenten-/Integrationstests prüfen unter anderem getrennte Gastgeberlinks, Schlüsselbindung und Tokenzwecke, signierte SDP-Fingerprints und ICE-Nachrichten, Ablaufzeiten, den Ausschluss abgelaufener Teilnehmerberechtigungen, Passwortablehnung und scrypt-Salze, 30er-Kapazitätsgrenze, signierte Raumsperre, Einladungserneuerung, widersprüchliche Gastgeberzustände und asynchrone Kamera-/Mikrofon-/Fenster-Lebenszyklen. Seit 12. Dezember 2026 zusätzlich: Eine noch offene alte Vermittlungsverbindung wird nur mit frischem Besitznachweis ersetzt, sonst wird der Versuch zur Wiederholung abgewiesen; eine Entfernung samt neuem Zugangstoken erreicht nur zugelassene Teilnehmer, auch gerade zugelassene und zurückkehrende Gäste; nicht zugelassene Verbindungen und noch laufende Anmeldungen mit dem alten Zugangstoken werden abgewiesen. Eine Gegenprobe mit absichtlich wieder eingebauten Lücken ließ diesen Test in jedem Lauf fehlschlagen.

Seit dem Warteraum und dem Chat (12. Dezember 2026) kommen 17 Komponenten-/Integrationstests hinzu: Raumzustände ohne die neuen Felder bleiben gültig, ungültige Warteraum-/Chat-Werte und unbekannte Aktionen werden abgewiesen; der signierte Raumzustand (`VC-STATE`) gilt nur mit Gastgeberschlüssel, Raum und Zweck, enthält nie das Zugangstoken einer Entfernung und wird höchstens 24 Stunden rückwirkend anerkannt; Chat-Löschungen gelten nur mit Gastgeberschlüssel; Chatnachrichten haben eine strikte Form, begrenzte Länge und bereinigten Text; Ratenbegrenzung je Absender; neue Sitzungen warten, zurückkehrende Sitzungen und Erneuerungen nicht; Ablehnung, „Alle zulassen“ und Ausschalten des Warteraums; die Wiederherstellung des Gastgebers akzeptiert nur signierte Einstellungen und nie einen unsignierten höheren Stand; Empfänger setzen Chat-Regel, Ratenbegrenzung und signierte Löschungen durch. Der Server speichert nur einen zum Befehl passenden signierten Zustand, gibt ihn nur mit Gastgebertoken heraus, leitet Wartehinweis und Ablehnung nur vom Gastgeber-Socket und nur an nicht zugelassene Gäste weiter, und eine Datenbank der vorherigen Version bleibt in beide Richtungen nutzbar.

Nach einer unabhängigen Code-Prüfung (12. Dezember 2026) kamen weitere Tests hinzu, insgesamt 53: Der Ausgangszustand samt Warteraum-Wahl wird beim Anlegen signiert und vom Server nur mit gültiger Signatur, Version 0 und freier Raumkennung angenommen; ein Gast übernimmt einen ersten Zustand der Version 0 mit Einstellungen; ein fehlender signierter Zustand wird als ungeprüft markiert, bis ein neuerer signierter Zustand vorliegt; eine zurückkehrende Sitzung behält ihren zugelassenen Namen, ein anderer Sitzungsschlüssel gilt als neue Sitzung; ein gesperrter Raum lässt auch aus dem Warteraum niemanden zu; eine Chatnachricht ohne erreichbare Gegenstelle gilt als nicht gesendet; Empfänger verwerfen bei schwankenden Laufzeiten keine regelkonformen Nachrichten (16 statt 8 je 10 Sekunden); Kennungen in Nachweisen, Zertifikaten, Befehlen, Löschungen und bei der Anmeldung müssen echte Zeichenketten sein; zu viele neue Räume erhalten die Ratenlimit-Meldung.

Gegenprobe: 13 absichtlich wieder eingebaute Lücken (Ablehnung von jedem Socket, Ablehnung zugelassener Gäste, ungeprüfter oder zweckfremder signierter Zustand, Warteraum für zurückkehrende Sitzungen, erneute Anfragen Abgelehnter, unsignierte Einstellungen oder höhere Stände bei der Wiederherstellung, ignorierte Chat-Regel, fehlende Ratenbegrenzung, ungeprüfte Löschung, lockere Nachrichtenform, ungeprüfter Chat-Modus) ließen jeweils mindestens einen Test fehlschlagen. Für jeden der neun Prüfbefunde wurde der jeweilige Fix einzeln zurückgenommen; 13 Komponententests und zwei Browserprüfungen (bekannte Sitzung, signierter Zustand bei der Wiederherstellung) schlugen dabei jeweils fehl. Die Browserprüfungen 8, 10 und 11 schlugen zudem gegen den Build vor den Fixes fehl.

Die zwölf Browserprüfungen umfassen:

1. Responsive Einstiegsseite ohne horizontalen Überlauf sowie Manifest, Icons und Service Worker.
2. Zwei geschützte Personenbilder mit echtem Modell, Hintergrundpixelvergleich, Mikrofon-abhängige Kameraqualität, zwei gleichzeitige synthetische Fenster, einzelne Freigabe beenden, Wiederverbindung in einem gesperrten Raum und sicherer Ausfall des Modell-Workers.
3. Ablehnung eines falschen Passworts ohne Konto oder unberechtigte Teilnahme.
4. Ein eigenes Hintergrundbild ersetzt den Raum hinter der Person beim Empfänger.
5. Teilnehmer entfernen, alte Einladung sperren, neue Einladung verwenden, kein neues Zugangstoken beim entfernten Gerät und fortgesetzte Gast-zu-Gast-Medien nach dem Verlassen des Gastgebers.
6. Manipulierte signierte SDP-Fingerprints verhindern eine Medienverbindung.
7. Warteraum: Wartehinweis beim Gast, Eintrag mit Name und Uhrzeit beim Gastgeber, keine Verbindung vor der Zulassung, „Zulassen“; „Ablehnen“ mit Meldung beim Gast, danach sendet er keine Zulassungsanfrage mehr.
8. Warteraum während der Konferenz einschalten, zwei Wartende mit „Alle zulassen“ hereinlassen, beim Ausschalten wird ein Wartender automatisch zugelassen; in einem gesperrten Raum sind „Zulassen“ und „Alle zulassen“ gesperrt, ein Hinweis erscheint, das Ausschalten des Warteraums lässt niemanden herein, erst nach dem Öffnen kommt der Wartende herein.
9. Eine erneute Zulassungsanfrage der bereits zugelassenen Sitzung (wie nach einer längeren Unterbrechung mit abgelaufenem Zertifikat) wird ohne Warteraum mit einem Zertifikat beantwortet. Der Gastgeber ändert die Chat-Regel und setzt mit seinem Link auf einem anderen Gerät (neuer Browser-Kontext ohne gespeicherten Zustand) fort: Warteraum und Chat-Regel sind wiederhergestellt, der Gast erneuert seine Zulassung ohne Warteraum.
10. Ein mit Warteraum angelegter Raum: Der Gastgeberlink wird vor dem ersten Beitritt auf einem anderen Gerät geöffnet, der Warteraum ist dort eingeschaltet und wirkt; hält der Vermittlungsdienst den signierten Zustand zurück (abgefangene Antwort), zeigt die Vorschau einen Hinweis.
11. Chat zu dritt: allein im Raum wird eine Nachricht nicht gesendet und der Entwurf bleibt; Bedienung nur mit der Tastatur, Zahl ungelesener Nachrichten und deren zugänglicher Name, Ansage über `aria-live`, bestätigte Anzeigenamen, Markierung „Gastgeber“, Markup bleibt Text, Zeilenumbrüche bleiben erhalten; ein später Beitretender sieht keine früheren Nachrichten und den Hinweis darauf.
12. Ein manipulierter Gast sendet über seinen echten Datenkanal: eine Nachricht mit vorgetäuschter Gastgeber-Angabe (verworfen), eine mit fremdem Schlüssel signierte Löschung (abgewiesen), eine gefälschte Chat-Regel (abgewiesen) und im Modus „Nur Gastgeber“ eine eigene Nachricht (von allen Empfängern verworfen). Der Gastgeber löscht eine Nachricht bei allen einschließlich des Verfassers; „Aus“ sperrt auch den Gastgeber.

Die Browserprüfungen liefen am 12. Dezember 2026 mit `E2E_PORT=4430` gegen einen eigens gestarteten Dienst, nicht gegen eine laufende Instanz. Weil der Dienst höchstens sechs neue Räume pro Minute und Adresse anlegt, wartet `createRoom` bei einer 429-Antwort das Zeitfenster ab; der gesamte Lauf dauerte rund 1,4 Minuten.

Die Browser-Instrumentierung vergleicht die ursprünglichen Kameratracks mit den an `RTCPeerConnection` übergebenen Tracks. In diesen Prüfungen wurde keine unbearbeitete Kameraquelle angehängt. Zusätzlich werden unerwartete externe HTTP-Anfragen und JavaScript-Seitenfehler geprüft. Das ist ein konkreter Regressionsnachweis, keine allgemeine formale Sicherheitsgarantie.

## 30 Kameras und zwei Freigaben

Letzter vollständiger Messlauf: **2026-11-11, 12:23:10 UTC**, rund 83 Sekunden. Alle 30 Kameras wurden gleichzeitig eingeschaltet. Jeder Browser sollte 29 entfernte Kameras plus die Selbstansicht anzeigen; das entspricht 435 paarweisen Verbindungen beziehungsweise 870 lokalen PeerConnection-Endpunkten. Zwei zusätzliche synthetische Fenster wurden geteilt. Der Bildfortschritt wurde für jedes einzelne Empfangsvideo über acht Sekunden verglichen.

| Offene Mikrofone | Verbundene PeerConnection-Endpunkte | Empfangsvideos mit zuvor empfangenen Bildern | Jedes Empfangsvideo macht weiter Bildfortschritt | Vollständige Medienverbindungen einschließlich Freigaben |
| ---------------- | ----------------------------------- | -------------------------------------------- | ------------------------------------------------ | -------------------------------------------------------- |
| 0                | 870 / 870                           | 870 / 870                                    | Ja                                               | Ja                                                       |
| 2                | 870 / 870                           | 870 / 870                                    | Ja                                               | Ja                                                       |
| 6                | 870 / 870                           | 870 / 870                                    | Nein, einzelne Bilder stocken                    | Ja                                                       |
| 30               | 739 / 870                           | 870 / 870                                    | Nein                                             | Nein                                                     |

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

Bekannte Grenzen von Warteraum und Chat, bewusst noch nicht umgebaut: „Ablehnen“ erneuert den Einladungslink nicht, und Wartende belegen Plätze der Teilnehmergrenze. Die Bildschirmleser-Ansage „Gastgeber <Name>“ lässt sich über einen Gastnamen nachahmen. Bereits vorher bestehend: Der Server betrachtet eine Verbindung nach `ready` mit passendem Zertifikat als zugelassen, ohne Besitznachweis des Sitzungsschlüssels; ein Verwaltungsbefehl, der bei getrennter Gastgeber-Vermittlung angewendet wird, lässt den Server bei der alten Version, sodass er Folgebefehle ablehnt. Einzelheiten in `SECURITY.md`.

Warteraum und Chat wurden nur lokal mit Chromium geprüft, nicht mit Firefox, Safari, Bildschirmlesern oder Mobilgeräten. Eine Konferenz mit gemischten Versionen (alte Clients aus dem Service-Worker-Cache neben neuen) wurde nicht im Browser geprüft; ältere Clients kennen die neuen Verwaltungsaktionen nicht, weisen sie mit einem Hinweis ab und übernehmen erst den nächsten Zustand.

Echte Windows-/Linux-/macOS-/Android-/iPhone-/iPad-Geräte mit unterschiedlichen Routern und Internetanschlüssen; länger laufende 30er-Konferenzen einschließlich vieler offener Mikrofone; reale Auswahl und Minimierung zweier Fenster je Desktopplattform; Audioqualität, Echounterdrückung, Last und Akkuverbrauch auf Mobilgeräten; unabhängige Sicherheitsprüfung des Authentifizierungs-/Wiederverbindungsprotokolls; tatsächlicher HTTPS-/STUN- und Containerbetrieb auf dem Zielserver.

Ohne Medienrelay bleiben Verbindungen in bestimmten Netzen prinzipiell unmöglich. Dazu wird keine erfolgreiche Abnahme behauptet. Die konkreten Vertrauensgrenzen sind in `SECURITY.md` beschrieben.
