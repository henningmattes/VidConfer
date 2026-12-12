# VidConfer Projektplan

VidConfer ist als selbst hostbare Browseranwendung mit **Vue 3** für **30 Personen mit allen 30 Kamerabildern gleichzeitig sichtbar** implementiert. Teilnehmer öffnen einen Einladungslink und benötigen kein Konto. Audio, lokal bearbeitetes Kameravideo und bewusst freigegebene Bildschirminhalte werden direkt zwischen authentifizierten WebRTC-Gegenstellen verschlüsselt übertragen. Der eigene Server liefert die Anwendung aus und vermittelt Verbindungen; er verarbeitet und verteilt keine Medien. Die Qualität richtet sich nach dem Mikrofonzustand. Im lokalen Versuch liefen alle 30 Kameras und zwei Freigaben mit bis zu zwei offenen Mikrofonen. Bei sechs offenen Mikrofonen stockten einzelne Bilder; bei 30 offenen Mikrofonen blieben Verbindungen unvollständig. Der Nachweis für echte Geräte aller Zielplattformen und verschiedene Internetanschlüsse steht noch aus.

Auf ausdrücklichen Wunsch wurde die Software vollständig im vorhandenen Projektverzeichnis aufgebaut. Die noch offenen Geräte-, Langzeit- und unabhängigen Sicherheitsprüfungen bleiben Abnahmearbeiten; eine allgemeine 30-Kamera-Zusage für alle Mobilgeräte wird aus dem lokalen Versuch nicht abgeleitet.

Stand: 11. November 2026.

# Aktueller Implementierungsstand

Die lauffähige Anwendung, der kleine Vermittlungsdienst, das lokale Modell, PWA, mehrere Freigaben, Gastgeberfunktionen und die automatisierten Prüfungen liegen im Projektverzeichnis vor. README, SECURITY und die Architektur- und Prüfdokumentation beschreiben Start, eigenen Serverbetrieb und tatsächliche Nachweise. Der lokale 30-Browser-Versuch verwendet synthetische Kameraquellen, echte WASM-Inferenz und echte WebRTC-Medienverbindungen auf einem einzigen Windows-Rechner. Er ersetzt keine 30 echten Mobilgeräte oder eine unabhängige Sicherheitsprüfung. Eine externe Instanz und ein öffentliches GitHub-Repository wurden nicht eingerichtet.

# Festgelegte Anforderungen

- **Produktname:** VidConfer.
- **Teilnehmerzahl:** 30 Personen; alle 30 Kamerabilder müssen gleichzeitig sichtbar sein.
- **Videoqualität:** Bei ausgeschaltetem Mikrofon werden Auflösung und Bildrate vor der Übertragung reduziert; bei eingeschaltetem Mikrofon wird eine höhere Qualitätsstufe angestrebt. Alle 30 Kamerabilder bleiben gleichzeitig sichtbar.
- **Plattformen:** Windows, Linux, macOS, Android, iPhone und iPad über aktuelle unterstützte Browser.
- **Zugang:** Einladungslinks, frei gewählte Anzeigenamen, keine Benutzerkonten und ein optionales Passwort je Konferenz.
- **Einfache Nutzung:** Teilnahme per Link ohne Pflichtinstallation und ohne technische Einrichtung; Modelle und Bibliotheken werden automatisch mit der fertigen Anwendung bereitgestellt.
- **Übertragung:** direkte WebRTC-Verbindungen. Der eigene Server verarbeitet und verteilt keine Medien.
- **Verschlüsselung:** Audio, Video und Bildschirmfreigaben werden Ende zu Ende zwischen den zugelassenen Teilnehmergeräten verschlüsselt. Die Gegenstellen müssen authentifiziert werden.
- **Freigaben am Computer:** vollständigen Bildschirm oder mehrere ausgewählte Fenster derselben Person gleichzeitig übertragen. Die erste Version unterstützt mindestens zwei parallele Fensterfreigaben.
- **Mobilgeräte:** Gespräche führen und fremde Freigaben ansehen. Eigene Bildschirmfreigabe auf Mobilgeräten ist optional.
- **Kamerahintergrund:** Menschen lokal freistellen und einen gewählten Hintergrund einsetzen, bevor Bilder die Übertragung erreichen.
- **Ausfallschutz:** Beim Laden, bei Überlastung und bei Fehlern wird niemals automatisch das ursprüngliche Kamerabild gesendet.
- **Datenschutz:** keine Telemetrie, Analyse oder Fehlerberichte an Google, Microsoft, Hugging Face oder andere Dritte; keine externen CDNs, Schriften oder Modellabrufe im laufenden Betrieb.
- **Veröffentlichung:** Quellcode auf GitHub, freie auch kommerzielle Nutzung und Erhaltung der erforderlichen Herkunftshinweise.

# Planungsannahmen

**Verbindliches Kapazitätsziel sind 30 Personen mit gleichzeitig sichtbaren Kamerabildern.** Die zuvor angenommene kleine Runde ist damit ersetzt. Ein Vortragsmodus oder eine Begrenzung auf wenige sichtbare Kameras erfüllt diese Anforderung nicht. Die Medienarchitektur wird vor dem Ausbau anhand dieser Vorgabe entschieden.

Für den Server werden ein Linux-System, eine eigene Domain, HTTPS, WebSocket-Unterstützung und ein öffentlich erreichbarer UDP-Port für STUN angenommen. Die tatsächlichen Möglichkeiten des vorhandenen Servers werden im ersten Arbeitspaket geprüft. Ein eigener STUN-Dienst verschickt nur kleine Hilfsnachrichten für Verbindungsaufbau und Verbindungserhalt.

Die Anwendung verwendet Vue 3, TypeScript und Vite mit deutscher Oberfläche. Eine optionale PWA mit Manifest, Icons und Service Worker ist bereits enthalten. Separate native Desktop- und Mobilpakete bleiben eine spätere Erweiterung; die Browserfassung benötigt keine Installation bei Teilnehmern.

Eigener Code ist unter **Apache-2.0 mit einer NOTICE-Datei** angelegt. Die neutrale Herkunftsangabe lautet „VidConfer contributors“. Vor einer öffentlichen GitHub-Veröffentlichung werden persönliche Rechteinhaberangabe und Repository-Ziel abschließend festgehalten.

# Nutzung, Installation und Auslieferung

Das verbindliche Bedienungsziel ist ein einfacher Einstieg für Menschen ohne technische Vorkenntnisse. Teilnehmer öffnen den Einladungslink, geben gegebenenfalls das Konferenzpasswort und einen Anzeigenamen ein, erlauben Kamera und Mikrofon, prüfen die geschützte Vorschau und wählen „Beitreten“. Gastgeber erstellen über dieselbe Oberfläche einen Raum und kopieren den Einladungslink. Konten, Terminalbefehle und eine manuelle Einrichtung von Bibliotheken oder Modellen gehören nicht zum Teilnahmeablauf.

| Form | Bedienung und Auslieferung | Einplanung |
| --- | --- | --- |
| Browser | Link öffnen; die fertige Anwendung und benötigte Dateien werden automatisch vom eigenen Server geladen | Erste Version und dauerhafter Zugang ohne Pflichtinstallation |
| Installierbare Web-App (PWA) | Auf Wunsch ein App-Symbol und ein eigenes Fenster; weiterhin dieselbe Webanwendung mit den Fähigkeiten des jeweiligen Browsers | Im Browserrelease enthalten; Installation optional |
| Separat gepackte Desktop-App | Gewöhnliches Installationspaket mit allen benötigten Laufzeitkomponenten und Modellen; Teilnahme an denselben Konferenzen | Spätere Option, noch keine Festlegung auf eine Verpackungstechnik |

Die PWA-Installation wird passend zum Gerät erklärt; Browser und Betriebssystem bieten unterschiedliche Abläufe. Auf iPhone und iPad erfolgt das Hinzufügen beispielsweise über das Teilen-Menü zum Home-Bildschirm. Eine PWA hebt die Grenzen der Browserfunktionen für Medien und Fensterfreigaben nicht auf. Die Teilnahme per Link bleibt auch ohne Installation möglich. [PWA-Installation](https://web.dev/learn/pwa/installation), [Apple zu Web-Apps](https://www.apple.com/de/safari/)

Das freigegebene Hintergrundmodell und die benötigte ONNX-/WASM-Laufzeit sind Bestandteil jedes Releases. Im Browser werden diese Dateien automatisch vom eigenen Server geladen und nach Möglichkeit lokal zwischengespeichert. Bei gelöschtem Cache werden sie erneut vom eigenen Server geladen; niemand muss Hugging Face besuchen, eine Modelldatei auswählen oder etwas entpacken. Ladefortschritt und verständliche Fehler werden angezeigt. Bis zur erfolgreichen Verarbeitung erscheint ein Platzhalter; das ursprüngliche Kamerabild wird nie gesendet. Ein Beitritt mit ausgeschalteter Kamera bleibt möglich. [Auslieferung von ONNX Runtime Web und Modellen](https://onnxruntime.ai/docs/tutorials/web/deploy.html)

| Baustein | Aufgabe | Was Teilnehmer installieren |
| --- | --- | --- |
| Vue 3 | Festgelegte und implementierte Oberfläche der Anwendung | Nichts separat; der fertige Oberflächencode wird mitgeliefert |
| TypeScript und Vite | Entwicklung und Erstellen des fertigen Browserpakets | Nichts |
| Node.js | Entwicklungswerkzeuge und Laufzeit des kleinen Vermittlungsdienstes beim Betreiber | Für die Browserfassung nichts |
| ONNX Runtime Web und Modellgewichte | Lokale Personenfreistellung vor der Übertragung | Nichts separat; automatische Bereitstellung durch VidConfer |
| WebRTC | Direkte verschlüsselte Medienverbindungen | In unterstützten Browsern vorhanden |

Eine separate Desktop-App könnte beispielsweise mit Electron dieselbe Oberfläche verwenden und ihre eigene Chromium- und Node.js-Laufzeit mitbringen. Nutzer installieren dann das fertige VidConfer-Paket und benötigen keine zusätzliche Node.js-Installation. Dieses Paket wäre für Windows, macOS und Linux getrennt zu erstellen und zu pflegen. Eigenständige Android- und iOS-Apps wären zusätzliche Auslieferungsprojekte; für diese Geräte bleibt zunächst der Browser vorgesehen. [Electron-Auslieferungsgrundlage](https://www.electronjs.org/docs/latest/)

Der Betreiber richtet einmalig eine VidConfer-Instanz mit Domain, HTTPS, Vermittlungsdienst und eigenem STUN ein. Für die Veröffentlichung ist ein vorkonfiguriertes Serverpaket, vorzugsweise ein versioniertes Containerpaket einschließlich Node.js, vorgesehen. Die genaue Installation wird an den vorhandenen Server angepasst. Der Server liefert die fertigen App-, Laufzeit- und Modelldateien aus; Personenfreistellung und Medienverarbeitung laufen auf den Teilnehmergeräten. Herunterladen und lokale Ausführung von Quellcode sind nur für Entwicklung beziehungsweise eigenes Hosting relevant.

Browserpaket, Laufzeit und Modell werden als zusammenpassende Version ausgeliefert. Aktualisierungen wechseln nicht ungefragt während einer laufenden Konferenz den Clientstand. Die enthaltene PWA nutzt einen versionierten lokalen Cache; der neue Service Worker wartet auf das Ende bestehender App-Sitzungen. Die plattformspezifischen Installations- und Updateabläufe bleiben auf echten Geräten zu prüfen. Teilnehmer sehen Funktionen und verständliche Zustände; Entwicklungswerkzeuge und Modellnamen gehören nicht in den gewöhnlichen Beitrittsdialog.

# Kapazität und adaptive Videoqualität

30 Personen bedeuten pro Gerät 29 entfernte Videobilder und eine lokale Selbstvorschau. Ein vollständiges P2P-Netz überträgt jede Kamera direkt an jede Gegenstelle. Die Belastung wächst nicht nur durch die Bitrate, sondern auch durch Verbindungsverwaltung, Kodierung, Dekodierung, lokale Freistellung und gleichzeitige Anzeige. [RTP-Topologien](https://www.rfc-editor.org/rfc/rfc7667.html#section-4.1)

**Implementierte Qualitätsstufen:** Die Videoqualität richtet sich nach dem Mikrofonzustand, auch bei Sprechpausen. Bei bis zu acht Personen gelten Zielgrößen von 320 × 180 mit höchstens 8 Bildern/s und 100 kbit/s bei ausgeschaltetem Mikrofon sowie bis zu 1280 × 720 mit 20 Bildern/s und 500 kbit/s bei eingeschaltetem Mikrofon. Oberhalb von acht Personen gelten zunächst 5 beziehungsweise 12 Bilder/s und als größere Zielgröße 640 × 360. Bei mehr als 16 Personen und mehr als vier offenen Mikrofonen sinken die Budgets auf 60 beziehungsweise 180 kbit/s, die größere Zielgröße auf 384 × 216 und deren Bildrate auf 6 Bilder/s. Bei mehr als zwölf offenen Mikrofonen gelten 40 beziehungsweise 120 kbit/s und 2 beziehungsweise 3 Bilder/s. Das sind Obergrenzen, keine erreichten Mindestwerte. Die Kameras bleiben sichtbar und Mikrofone werden nicht automatisch gesperrt. Der vollständige lokale Belastungstest mit 30 offenen Mikrofonen war trotz dieser Reduktion nicht stabil. Details und Messbedingungen stehen in docs/ARCHITECTURE.md und docs/VERIFICATION.md.

Die folgende Rechnung ist ein **Bandbreitenbeispiel**, keine Messung oder Qualitätszusage. Angenommen werden 0,10 Mbit/s je kleinem Video und 0,50 Mbit/s je Video mit eingeschaltetem Mikrofon. Audio, Protokollaufwand, Paketwiederholungen und zusätzliche Freigaben sind nicht enthalten.

| Eingeschaltete Mikrofone von 30 | Upload pro Person mit Mikrofon aus | Upload pro Person mit Mikrofon an | Video-Download pro Person |
| --- | --- | --- | --- |
| 0 | 2,90 Mbit/s | entfällt | 2,90 Mbit/s |
| 2 | 2,90 Mbit/s | 14,50 Mbit/s | 3,30–3,70 Mbit/s |
| 6 | 2,90 Mbit/s | 14,50 Mbit/s | 4,90–5,30 Mbit/s |
| 30 | entfällt | 14,50 Mbit/s | 14,50 Mbit/s |

Im vollständigen P2P-Netz beträgt der Video-Upload eines Geräts weiterhin **29 × eigene Videobitrate**. Der Download ist die Summe der 29 fremden Videos; die Spanne in der Tabelle hängt vom eigenen Mikrofonzustand ab. Die höhere Uploadlast trifft deshalb besonders die Personen mit eingeschaltetem Mikrofon.

Die kleineren Videos senken Bandbreite und Bildverarbeitungsaufwand. Unverändert bleiben 29 Gegenstellen je Gerät; die tatsächliche Kodierungs-, Dekodierungs- und Verbindungsbelastung ist auf den Referenzgeräten zu messen. Wiederverwendung einer einzigen Kodierung für sämtliche P2P-Verbindungen wird nicht vorausgesetzt. Die lokale Hintergrundverarbeitung bleibt auch beim Umschalten vor jedem gesendeten Kamerabild verpflichtend.

Die Anwendung steuert die tatsächlich gesendeten Videos über Auflösung, Bildrate und Bitratenbudget; eine bloß kleine Darstellung in der Oberfläche spart keine Übertragungsdaten. WebRTC definiert dafür unter anderem `scaleResolutionDownBy`, `maxFramerate` und `maxBitrate`. Unterstützung, Umschaltverhalten und tatsächlich erreichte Werte werden pro Zielbrowser geprüft. [W3C zu WebRTC-Kodierungsparametern](https://www.w3.org/TR/webrtc/#dom-rtcrtpencodingparameters)

**Geltende Vorgabe:** Der vorhandene kleine Server darf keine Medien weiterleiten. Deshalb wird zunächst der vollständige P2P-Betrieb mit dieser adaptiven Videoqualität nachgewiesen. Viele gleichzeitig eingeschaltete Mikrofone erhöhen die Last; die Zahl offener Mikrofone wird nicht heimlich beschränkt. Der lokale Belastungstest hat die vollständige Matrix noch nicht bestanden. Geräte-, Internet- und Langzeittests müssen die erreichbare Mindestqualität prüfen; eine allgemeine 30-Personen-Freigabe ist weiterhin offen.

**Option bei unzureichendem P2P-Ergebnis:** Eine zusätzlich betriebene SFU könnte verschlüsselte Videoströme verteilen, während der vorhandene Server weiterhin nur vermittelt. Eine SFU benötigt vor allem geeignete Netzkapazität; die Geräte müssten die Kamerabilder nicht jeweils 29-mal hochladen. Die 29 zu empfangenden Bilder und deren Anzeige bleiben eine Aufgabe der Endgeräte. Es wird kein Anbieter und keine Infrastruktur ohne Entscheidung ausgewählt.

Bei dieser Alternative wird eine zusätzliche E2EE-Schicht auf den Endgeräten verpflichtend. Die SFU erhält keinen Klartext und keine Medienschlüssel; Telemetrie bleibt verboten. Das ist technisch mit einer SFU vereinbar. [SFrame-Standard](https://www.rfc-editor.org/rfc/rfc9605.html)

Der nächste Schritt ist der P2P-Techniknachweis mit 30 laufenden Kameras und 0, 2, 6 sowie 30 eingeschalteten Mikrofonen, einschließlich häufiger Zustandswechsel. Erst wenn das Ergebnis die Anforderungen nicht erfüllt, wird eine Änderung der Architektur gemeinsam geprüft. Eine SFU ist weiterhin nicht eingeplant.

# Geplante Architektur

Der bisherige Entwurf verwendet ein vollständiges P2P-Netz: Jedes Gerät verbindet sich mit den 29 anderen Geräten. Bei 30 Personen entstehen 30 × 29 / 2 = **435 paarweise Verbindungen**. Jeder eigene Stream wird bis zu 29-mal gesendet. Das ist ein Prüfentwurf, noch keine belastbar bestätigte Architektur für 30 gleichzeitig sichtbare Kameras auf allen Zielplattformen. Zusätzliche Fensterfreigaben erhöhen den Bedarf weiter. [RTP-Topologien und Skalierung von Mesh-Netzen](https://www.rfc-editor.org/rfc/rfc7667.html#section-4.1)

WebRTC trennt die Signalisierung von der eigentlichen Peer-Verbindung. [WebRTC zum Verbindungsaufbau](https://webrtc.org/getting-started/peer-connections)

```mermaid
flowchart LR
  subgraph A["Teilnehmergerät A"]
    CA["Kamera"] --> PA["Lokale Freistellung und Hintergrund"]
    PA --> WA["WebRTC"]
    FA["Gewählte Fenster"] --> WA
  end
  subgraph B["Teilnehmergerät B"]
    CB["Kamera"] --> PB["Lokale Freistellung und Hintergrund"]
    PB --> WB["WebRTC"]
    FB["Gewählte Fenster"] --> WB
  end
  WA <-->|"Direkte verschlüsselte Medien"| WB
  S["Eigener Signalisierungsserver"] -.->|"Verbindungsdaten"| WA
  S -.->|"Verbindungsdaten"| WB
  T["Eigener STUN-Dienst"] -.->|"ICE-Hilfsnachrichten"| WA
  T -.->|"ICE-Hilfsnachrichten"| WB
```

**Umgesetzter Stack:** Vue 3, TypeScript und Vite für den Browser; Fastify und WebSockets auf Node.js für die Vermittlung, SQLite für Raumdaten und JOSE für die Anwendungsauthentifizierung. Geschützte Kamera, lokale WASM-Inferenz und WebRTC sind eigene Module außerhalb der reaktiven Oberfläche. Modelle und Laufzeit werden mit fixierten Versionen und Prüfsummen selbst ausgeliefert. Weder SFU noch TURN-Relay wurden eingeführt.

Der Server hält aktive Verbindungen und Raumzustände im Speicher. Für vorab erzeugte Einladungen speichert eine kleine SQLite-Datei nur Raumkennung, Ablaufzeit, notwendige Zugangsdaten und gegebenenfalls einen Passwort-Hash. Kamerabilder, Medien und private Endgeräteschlüssel werden nicht gespeichert. Ein Ablaufdatum begrenzt die Aufbewahrung.

STUN läuft selbst gehostet, beispielsweise mit coturn im ausdrücklich konfigurierten `stun-only`-Modus. TURN-Weiterleitung bleibt abgeschaltet und wird auch nicht über fremde Dienste ergänzt. [coturn-Dokumentation](https://github.com/coturn/coturn/blob/master/README.turnserver)

Implementierte Quellstruktur:

```text
apps/web                 Vue-Oberfläche, PWA und statische Auslieferung
apps/web/src/media       WebRTC, Geräte und geschützte Kameraverarbeitung
apps/server              Räume, SQLite und WebSocket-Vermittlung
packages/protocol        Typen, Validierung und JOSE-Authentifizierung
assets/models            Fixiertes Modell und Herkunftsnachweise
licenses                 Lizenzen und Fremdkomponenten-Inventar
tests                    Protokoll-, Server-, Geräte- und Browsertests
scripts                  Build, Lasttest, Lizenzen und Serverpaket
deploy                   Eigener HTTPS-, Vermittlungs- und STUN-Betrieb
docs                     Architektur, Prüfung und Projektplan
```

# Einladung und Konferenzablauf

1. Der Gastgeber erstellt einen Raum und wählt bei Bedarf ein Passwort sowie eine Ablaufzeit.
2. Die Anwendung erzeugt einen Teilnehmerlink und einen getrennten geheimen Zugang für Gastgeberrechte. Gastgeberrechte gehören nicht in den weitergegebenen Teilnehmerlink.
3. Gäste öffnen den Link und sehen eine Vorschau mit Mikrofonwahl, Kamera und Hintergrund. Die Kamera sendet erst, wenn die geschützte Verarbeitung bereit ist.
4. Nach erfolgreichem Zugang und Authentifizierung werden direkte Verbindungen zu den vorhandenen Teilnehmern aufgebaut.
5. In der Konferenz lassen sich Kamera und Mikrofon steuern, Freigaben hinzufügen, einzelne Streams groß anzeigen und Verbindungsprobleme erkennen.
6. Der Gastgeber kann den Raum für neue Teilnehmer sperren und die Konferenz beenden. Ein freiwilliger Warteraum ist eine nachgelagerte Erweiterung.
7. Der Gastgeberlink dient der Wiederaufnahme der Verwaltung. Ohne Konten gibt es keine Wiederherstellung per E-Mail.

Einladungen enthalten eine schwer erratbare Raumkennung und getrennt davon clientseitiges Authentifizierungsmaterial. Geheimnisse werden nicht in gewöhnliche URL-Abfrageparameter oder Logs geschrieben. Ob und wie ein URL-Fragment dafür eingesetzt wird, entscheidet der geprüfte Sicherheitsentwurf.

Das optionale Passwort regelt den Zugang und ersetzt keinen starken Schlüssel. Passwort-Hashes werden mit einer etablierten speicherharten Funktion und mit Begrenzung von Anmeldeversuchen verarbeitet.

Das Fortbestehen bereits aufgebauter Gespräche soll nicht von einer dauerhaften Medienvermittlung durch den Gastgeber abhängen. Für neue Eintritte und Verwaltungsaktionen wird ein verfügbares, berechtigtes Gerät benötigt.

# Sicherheit und Ende zu Ende Verschlüsselung

Die direkten Medienverbindungen nutzen die Verschlüsselung von WebRTC. Zusätzlich muss die Anwendung prüfen, dass eine Verbindung tatsächlich zu einem berechtigten Konferenzteilnehmer gehört. Eine HTTPS-Verbindung zum Signalisierungsserver allein authentifiziert noch nicht die entfernten Teilnehmer gegenüber einem manipulierten Vermittler. [WebRTC-Sicherheitsarchitektur](https://www.rfc-editor.org/rfc/rfc8827.html)

Vor der Umsetzung wird ein Sicherheitsentwurf mit diesen verbindlichen Eigenschaften abgeschlossen:

- Einladung und Gastgeberrechte sind getrennt.
- Die Authentifizierung bindet die zugelassene Teilnehmeridentität an die kryptografische Gegenstelle der WebRTC-Verbindung.
- Manipulierte Fingerprints, wiederholte alte Nachrichten und unberechtigte Beitritte werden zurückgewiesen.
- Entfernte Teilnehmer erhalten keinen erneuten Zugang zu neuen Verbindungen oder Freigaben ohne neue Berechtigung.
- Schlüssel verbleiben auf den Teilnehmergeräten. Zugangsprüfung auf dem Server liefert keine Medienschlüssel.
- Bei fehlender Schlüsselverifikation beginnt keine Medienübertragung.
- Etablierte Protokolle und gepflegte Kryptobibliotheken haben Vorrang; ein neues eigenes Kryptoprotokoll ist kein Abkürzungsweg.

Die konkrete Protokollwahl hängt von der Architekturentscheidung für 30 Kameras ab und erhält vor öffentlichem Einsatz eine gesonderte Sicherheitsprüfung. Bei direktem P2P sind insbesondere die Gegenstellen zu authentifizieren. Falls eine separate SFU zugelassen wird, ist zusätzlich eine echte Verschlüsselung der Medieninhalte zwischen den Endgeräten erforderlich; die normale WebRTC-Transportverschlüsselung zum Medienserver allein genügt dafür nicht. Die SFU darf keine Medienschlüssel erhalten. [SFrame und Ende-zu-Ende-Schutz über SFUs](https://www.rfc-editor.org/rfc/rfc9605.html)

Die Webanwendung setzt vertrauenswürdigen ausgelieferten Clientcode und ein sicheres Endgerät voraus. Ein kompromittierter Webserver könnte veränderten JavaScript-Code ausliefern; normale Browser-E2EE schützt nicht automatisch gegen diese Manipulation. Darauf reagieren wir mit kontrollierten Builds, überprüfbaren Releases und ohne fremde Skripte. Anzeigenamen ohne Accounts bleiben ungeprüfte Angaben.

# Hintergrundverarbeitung ohne Telemetrie

Die Kamerakette lautet: **Kamera → Personensegmentierung → gewählter Hintergrund → fertiger Videostream → WebRTC-Verschlüsselung.** Ausschließlich der fertige Stream darf mit einem Sender verbunden werden. Auch die Selbstvorschau zeigt das bearbeitete Bild.

Als erster Kandidat dient ONNX Runtime Web mit WebAssembly. Die Projektbeschreibung nimmt WebAssembly ausdrücklich von den Telemetrie-Builds aus. Die konkret ausgelieferte Version und der JavaScript-Loader werden trotzdem geprüft. [ONNX-Datenschutzhinweis](https://github.com/microsoft/onnxruntime/blob/main/docs/Privacy.md)

Als erstes Modell wird die [ONNX-Fassung von Selfie Segmentation](https://huggingface.co/onnx-community/mediapipe_selfie_segmentation) erprobt. Für einen Qualitätsvergleich dient [MODNet](https://huggingface.co/Xenova/modnet). Das ursprüngliche MODNet-Projekt veröffentlicht auch die Modellgewichte unter Apache-2.0. [MODNet-Lizenzangabe](https://github.com/ZHKKKe/MODNet#license)

Für jede übernommene Datei werden Ursprung, exakte Revision, Prüfsumme, Lizenz und Änderungen dokumentiert. Hugging Face ist eine Bezugsquelle während der Entwicklung; die Teilnehmer laden nichts von dort nach. ONNX Runtime und Modell sind unabhängig von der MediaPipe-Laufzeit.

Die Verarbeitung läuft soweit auf der jeweiligen Plattform möglich außerhalb des UI-Hauptthreads. Ein eigenes Modul erhält Bilder und erzeugt fertige Bilder. WebAssembly ist die Ausgangsbasis; eine spätere GPU-Beschleunigung erhält dieselben Datenschutzprüfungen.

**Verhalten bei Problemen:** Solange kein gültiges bearbeitetes Bild vorliegt, wird ein Platzhalter übertragen. Bei fehlender Leistung sinken zunächst Verarbeitungsauflösung oder Bildrate. Reicht dies nicht, bleibt die Kamera aus und Audio weiter nutzbar. Ein Ausweichen auf das ursprüngliche Kamerabild ist ausgeschlossen.

Automatische Freistellung kann Konturfehler enthalten. Getestet werden mehrere Menschen, Haare, Hände, schnelle Bewegungen und schwierige Lichtverhältnisse. Als Hintergründe sind eine einfarbige Fläche, mitgelieferte frei lizenzierte Bilder und eigene lokale Bilder vorgesehen.

# Bildschirm und mehrere Fenster

Die erste Desktopfassung unterstützt einen Monitor oder mindestens zwei einzeln ausgewählte Fenster parallel. Jede Freigabe lässt sich hinzufügen und separat beenden; Empfänger können zwischen Übersicht und großer Darstellung wechseln. Das Kamerabild darf parallel sichtbar bleiben.

Der übliche Browserablauf verlangt eine eigene Auswahl und Zustimmung pro Freigabe. Die Anwendung bietet deshalb „Weiteres Fenster hinzufügen“. Eine Mehrfachauswahl in einem einzigen Dialog ist keine Voraussetzung der ersten Version. [W3C zur gleichzeitigen Erfassung mehrerer Quellen](https://github.com/w3c/mediacapture-screen-share-extensions/issues/8)

Geschlossene oder minimierte Fenster sowie beendete Bildschirmfreigaben erhalten einen klaren Zustand. Ein verschwundenes Fenster wird nicht automatisch durch einen ganzen Bildschirm ersetzt. Die unterstützten Fälle werden je Betriebssystem geprüft, unter Linux einschließlich der benötigten Desktop-Freigabeschnittstellen.

Bildschirmfreigaben sind eigenständige, bewusst ausgewählte Inhalte und durchlaufen nicht die Personenfreistellung der Kamera. Systemaudio aus freigegebenen Anwendungen ist wegen der Browserunterschiede eine spätere, separat zu prüfende Funktion.

# Plattformen und Leistungsziele

| Plattform | Abnahme der ersten Version |
| --- | --- |
| Windows | Aktueller Chrome oder Edge; Gespräch, Hintergrundverarbeitung, zwei Fenster und Monitorfreigabe |
| Linux | Aktueller Chromium-basierter Browser; dieselben Desktopfunktionen auf dokumentierter Desktopumgebung |
| macOS | Aktueller Chrome als Ausgangsbasis; dieselben Desktopfunktionen |
| iPhone und iPad | Aktuelles Safari; Gespräch mit lokalem Hintergrund und Empfang mehrerer Freigaben |
| Android | Aktuelles Chrome; Gespräch mit lokalem Hintergrund und Empfang mehrerer Freigaben |

Firefox und Safari auf dem Desktop werden früh mitgetestet und nach bestandener Prüfung als weitere unterstützte Browser aufgenommen. „Alle Plattformen“ bedeutet mindestens einen dokumentierten unterstützten Browser pro Plattform; identische Funktionen in jedem beliebigen Browser werden nicht vorausgesetzt.

Die erste Messrunde definiert Referenzgeräte: ein durchschnittlicher Laptop ohne dedizierte GPU, ein älteres beziehungsweise schwächeres Smartphone, ein iPhone und ein iPad. Browser- und Betriebssystemversionen werden festgehalten.

Die Messmatrix umfasst eine Galerie mit 30 gleichzeitig laufenden Kamerabildern und mikrofonabhängiger Videoqualität. Die implementierten adaptiven Obergrenzen stehen im Abschnitt „Kapazität und adaptive Videoqualität“ sowie in docs/ARCHITECTURE.md. Für 30 Personen sind bislang nur die lokalen Profile mit bis zu zwei offenen Mikrofonen und zwei Freigaben vollständig nachgewiesen; eine geräteübergreifend freigegebene Mindestqualität ist offen. Vergrößerte Einzelansichten und echte 1080p-Dokument-/Präsentationsfreigaben werden gesondert geprüft.

Audio erhält bei Bandbreitenmangel Vorrang. Auflösung und Bildrate von Kamera und Freigaben werden unabhängig regelbar. Der entscheidende Belastungstest umfasst **30 gleichzeitig laufende Kameras** mit 0, 2, 6 und 30 eingeschalteten Mikrofonen, darunter echte Referenzgeräte aller Zielplattformen, und zusätzlich zwei Fensterfreigaben eines Teilnehmers. Gemessen werden auch Qualitätswechsel, Verzögerung, CPU- und Speicherlast, Geräteerwärmung und erreichbare Bildraten. Dauerhaft abgeschaltete Kameras oder das Verbergen eines Teils der Teilnehmer gelten nicht als bestandener 30-Kamera-Test. Bei Überlastung werden die tatsächlichen Qualitätsgrenzen dokumentiert; weder zusätzliche Medienserver noch eine feste Obergrenze offener Mikrofone werden stillschweigend eingeführt.

# Netzwerkgrenzen und Betrieb

Ohne TURN können bestimmte Router, Mobilfunknetze und Firmenfirewalls eine direkte Verbindung verhindern. VidConfer zeigt in diesem Fall nachvollziehbar an, welche Gegenstelle nicht erreichbar ist. Es gibt keinen heimlichen Wechsel zu einem Medienrelay. [WebRTC zur TURN-Weiterleitung](https://webrtc.org/getting-started/turn-server)

Bei mehreren Teilnehmern werden die Verbindungen paarweise überwacht. Eine teilweise verbundene Runde darf nicht als vollständig verbunden erscheinen. Wiederverbindung und Netzwechsel werden geprüft; auch die Auflösung festhängender Verbindungszustände gehört zur ersten stabilen Fassung.

Direkte Verbindungen können den anderen Teilnehmern die öffentliche IP-Adresse offenlegen. Der eigene Web- und STUN-Server sieht ebenfalls notwendige Verbindungsmetadaten. Inhaltliche Vertraulichkeit wird nicht mit vollständiger Anonymität gleichgesetzt.

Die Anwendung lädt ihre Ressourcen vom eigenen Server und kommuniziert für ihre Funktionen nur mit diesem, dem eigenen STUN-Dienst und authentifizierten Teilnehmergeräten. Browser- und Betriebssystemtelemetrie außerhalb der Anwendung ist davon getrennt.

Räume erhalten Ablaufzeiten. Die Serverprotokollierung beschränkt sich auf notwendige Betriebsereignisse; Passwörter, Schlüssel, vollständige Einladungslinks und Medieninhalte werden nicht protokolliert. Es gibt weder Analyse-Pixel noch externe Fehlerberichtsdienste. Schutz gegen Raum- und Verbindungsfluten begrenzt die Last des kleinen Servers.

Die Auslieferung erhält eine restriktive Content Security Policy und ausschließlich eigene Ressourcen. Da die Konferenz selbst Netzwerkzugriffe benötigt, wird das Hintergrundmodul zusätzlich isoliert getestet. Eine Policy allein ersetzt keinen Netzwerk- und Quellcodecheck.

# Umsetzung in Meilensteinen

Die geltende Architekturvorgabe ist ein vollständiges P2P-Netz ohne Medienweiterleitung durch den kleinen Server. Der Konferenzkern ist auf ausdrücklichen Wunsch bereits implementiert. Seine öffentliche Freigabe bleibt vom vollständigen Kapazitätsnachweis mit realen Geräten, lokaler Hintergrundverarbeitung und mehreren Freigaben abhängig. Der bisherige lokale Versuch hat die Profile mit sechs und 30 offenen Mikrofonen noch nicht vollständig bestanden.

| Phase | Softwarestand | Noch offene Abnahme |
| --- | --- | --- |
| M0 Architektur und Techniknachweis | Vollständiges P2P-Netz und lokaler 30-Browser-Versuch implementiert | Echte Referenzgeräte, verschiedene Internetanschlüsse und freigegebene Mindestqualität |
| M1 Konferenzkern | Räume, Audio, Video, 30er-Galerie und Wiederverbindung implementiert | Praxisbetrieb auf der vollständigen Geräte- und Netzmatrix |
| M2 Zugang und Sicherheit | Einladungen, Gastgeberrechte, Passwort, Teilnehmerzertifikate, signierte Verbindungsdaten und Negativtests implementiert | Unabhängige Protokoll- und Implementierungsprüfung |
| M3 Bedienung und Freigaben | Vorschau, Gerätewahl, responsive Galerie, zwei parallele Freigaben und Gastgeberdialoge implementiert | Reale Auswahl-/Minimierabläufe auf Windows, Linux und macOS |
| M4 Hintergrundintegration | Gepinntes ONNX-Modell, lokale WASM-Inferenz, geschützte Ausgabe und Fehlerbehandlung implementiert | Breiter Qualitätsvergleich, Beleuchtung, mehrere Menschen und schwache Mobilgeräte |
| M5 Geräte und Belastung | Automatisierte Browser- und Lasttests sowie lokale Netzwerkprüfung vorhanden | Einstündige echte Gruppenversuche und Mobilfunk-/Netzwechseltests |
| M6 Veröffentlichung | Quellcode, Build, CI, Serverpaket, Docker-/HTTPS-/STUN-Konfiguration, Lizenzen und Anleitung vorhanden | Öffentlicher Repository-Ort, unabhängige Freigabe und Betrieb auf dem tatsächlichen Server |

Die Softwareimplementierung liegt vor. Der verbleibende Aufwand betrifft insbesondere echte Geräte- und Internettests, Mindestqualität bei vielen offenen Mikrofonen, Langzeitbetrieb, unabhängige Sicherheitsprüfung und den tatsächlichen Serverbetrieb. Eine belastbare Aufwandsschätzung für diese Abnahme setzt verfügbare Referenzgeräte und einen festgelegten Zielserver voraus.

Die öffentliche Freigabe erfolgt erst, wenn die verbindlichen Funktionen und Sicherheitsprüfungen bestanden sind. Frühe Prototypen werden als solche gekennzeichnet.

# Abnahmekriterien

| Bereich | Nachweis |
| --- | --- |
| Ohne Accounts | Ein neuer Browser kann per Teilnehmerlink und gegebenenfalls Passwort beitreten, ohne Registrierung |
| Einfacher Einstieg | Neue Teilnehmer ohne technische Vorkenntnisse treten auf den Referenzplattformen ohne Terminal, Bibliotheksinstallation oder manuelle Modellauswahl bei; Erststart ohne Cache, Berechtigungsablehnung und langsames Laden erhalten verständliche Zustände |
| Zugangsschutz | Falsches Passwort, abgelaufener Link, fehlende Berechtigung und unberechtigte Gastgeberaktionen werden zurückgewiesen |
| Ende zu Ende Schutz | Fingerprint-Manipulation und Nachrichtenaustausch durch einen Testvermittler führen zu Abbruch; der Server hat keine Entschlüsselungsschlüssel |
| Privater Hintergrund | Instrumentierte Kamerakette gibt ausschließlich bearbeitete Bilder oder Platzhalter an Sender; Prüfung bei Start, Kamerawechsel, Modellfehler, Wiederverbindung und Überlastung |
| Mehrere Fenster | Mindestens zwei Fenster eines Teilnehmers sind gleichzeitig sichtbar und separat beendbar; Schließen oder Minimieren wechselt nicht auf eine andere Quelle |
| Keine Telemetrie | Frische Browserprofile und Betrieb ohne warmen Cache erzeugen nur freigegebene Verbindungen; Start, Leerlauf, Fehler, Hintergrundwechsel und längere Gespräche werden überwacht |
| Medienpfade | Unter der geltenden Vorgabe bleiben die Medien vollständig P2P. Eine SFU wird erst nach ausdrücklicher Architekturentscheidung zulässig; in diesem Fall bleiben der vorhandene Vermittlungsserver medienfrei und die Inhalte auch gegenüber der SFU Ende zu Ende verschlüsselt |
| Gruppenbetrieb | 30 aktive Kameras erscheinen gleichzeitig in der Galerie; der Test läuft eine Stunde mit realen Referenzgeräten aller Zielplattformen und dokumentierten Lastclients, 0/2/6/30 offenen Mikrofonen samt Qualitätswechseln, zeitweilig zwei zusätzlichen Freigaben sowie überprüften Netz- und Gerätebudgets |
| Plattformen | Jede zugesagte Plattform besteht die festgelegten Tests mit dokumentierter Version und Referenzgerät |
| Weitergabe | Lizenzinventar, Herkunft und Prüfsummen der Modelle sowie erforderliche Hinweise sind im Build enthalten |

Unit-Tests konzentrieren sich auf Zugangsentscheidungen, Protokollvalidierung und die Sperre unbearbeiteter Kamerastreams. Browser-Integrationstests decken Beitritt, Freigaben und Fehlerfälle ab. Simulierte Browser ersetzen keine echten iPhones, iPads oder Tests über verschiedene Internetanschlüsse.

TLS verschlüsselt auch Testmitschnitte. Deshalb kombiniert die Prüfung Code- und Schlüsselflusskontrolle, instrumentierte Sender, gezielte Manipulationsversuche und beobachtete Netzwerkverbindungen; ein bloßer Paketmitschnitt gilt nicht als Beweis für E2EE oder korrekte Bildverarbeitung.

# Lizenz und Veröffentlichung

Apache-2.0 mit NOTICE ist die angelegte Lizenz für den eigenen Code. Die Herkunftsnennung darf nach dieser Lizenz in den vorgesehenen Hinweisen stehen; eine sichtbare „Powered by VidConfer“-Anzeige in jeder abgeleiteten Oberfläche wird damit nicht erzwungen. [Apache-Lizenz](https://www.apache.org/licenses/LICENSE-2.0)

ONNX Runtime ist MIT-lizenziert. Die geprüften Selfie-Segmentation-Modelle sind laut Google Apache-2.0; eine ONNX-Konvertierung wird samt Herkunft und Änderungen dokumentiert. [ONNX-Lizenz](https://github.com/microsoft/onnxruntime/blob/main/LICENSE), [Google-Modellkarte](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Selfie%20Segmentation.pdf)

Die GitHub-Veröffentlichung enthält LICENSE, NOTICE, THIRD_PARTY_NOTICES, Modellnachweise, README, Installationsanleitung, Sicherheitsbeschreibung und bekannte Einschränkungen. Ein Release entsteht aus festgeschriebenen Abhängigkeiten mit Prüfsummen; automatische externe Modell- oder Bibliotheksupdates im Browser sind ausgeschlossen. Neben dem Quellcode stehen fertige Browserdateien und ein dokumentiertes Serverpaket bereit. Für die Teilnahme genügt der Link zur betriebenen Instanz; ein Download des GitHub-Quellcode-ZIPs ist kein Einrichtungsschritt für Gäste.

Vor der Veröffentlichung werden Rechteinhaber, Repository-Ziel und die relevanten Ergebnisse der Namensrecherche dokumentiert. Die bisherige Auswahl des Namens VidConfer ist keine abgeschlossene weltweite Markenfreigabe.

Cloudaufzeichnung, automatische Transkription, Telefon-Einwahl, Kalenderintegration, externe Analyse und eine Medienserver-Infrastruktur gehören nicht zum ersten Umfang. Eine PWA ist enthalten. Ein P2P-Textchat und eigenständige native Pakete können nach der stabilen Kernfassung ergänzt werden.

# Erste umsetzbare Aufgaben

- [ ] Vorhandenen Server auf HTTPS, WebSockets, UDP und verfügbare Ressourcen prüfen.
- [ ] Referenzgeräte und Mindestqualität für 30 gleichzeitig sichtbare Kameras festlegen.
- [ ] Einen Messaufbau mit 30 sendenden Endpunkten, echten Referenzgeräten und eigenem STUN-Dienst erstellen; das vollständige P2P-Netz mit mikrofonabhängiger Videoqualität, 0/2/6/30 offenen Mikrofonen und Umschaltvorgängen bewerten.
- [ ] Zwei Fensterfreigaben gleichzeitig auf Windows, Linux und macOS nachweisen.
- [ ] Selfie Segmentation über ONNX Runtime Web lokal ausführen und mit MODNet vergleichen.
- [ ] Verarbeitungszeit, Bildrate, Konturqualität und Verhalten mit mehreren Menschen messen.
- [ ] Gesamten Netzverkehr der Kandidaten bei frischem Start und Fehlern erfassen.
- [ ] Sicherheitsentwurf für Einladungen und authentifizierte Peer-Verbindungen abschließen.
- [ ] Architekturentscheidung Browser sowie Laufzeit und Modell anhand dieser Ergebnisse festhalten.
- [x] Konferenzkern auf ausdrücklichen Implementierungsauftrag mit Vue 3 und direktem P2P aufbauen; die ausstehenden echten Geräte- und Sicherheitsnachweise als Abnahmekriterien beibehalten.

Wenn das vollständige P2P-Netz den 30-Kamera-Test nicht besteht, wird weder auf weniger sichtbare Kameras reduziert noch ein Medienserver stillschweigend eingeführt. Stattdessen ist die Architekturvorgabe gemeinsam neu zu entscheiden. Wenn mehrere Fenster auf einer Plattform nicht zuverlässig funktionieren, wird zunächst ein anderer unterstützter Browser geprüft. Eine Desktop-Ergänzung erfordert eine neue Umfangsentscheidung und beseitigt die Bandbreitenlast des P2P-Netzes nicht. Bei zu langsamer Hintergrundverarbeitung werden Modell und Qualität angepasst; der Schutz der Kamerabilder bleibt verbindlich.

