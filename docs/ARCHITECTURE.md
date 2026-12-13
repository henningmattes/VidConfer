# Implementierte Architektur

## Module

| Ort                                            | Verantwortung                                                                                                                                       |
| ---------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `apps/web/src/App.vue`                         | Vue-3-Oberfläche, Vorschau, Galerie, Freigaben, Geräte, Gastgeberdialoge                                                                            |
| `apps/web/src/conference.ts`                   | Einladungen, Sitzungsablauf, Zertifikate, Wiederverbindung, Gastgeberzustand, Warteraum, Chat- und Whiteboard-Regeln, Nachlieferung                 |
| `apps/web/src/whiteboard.ts`                   | Zeichenfläche als Datenmodell außerhalb von Vue: Striche, Obergrenzen, Radierer-Treffer, Abbild                                                     |
| `apps/web/src/components/Whiteboard.vue`       | Canvas-Darstellung, Zeigereingabe, Werkzeuge, Gastgeberregel und PNG-Export                                                                         |
| `apps/web/src/media/camera.ts`                 | Ausschließlich zusammengesetzte Kameraquelle und asynchroner Lebenszyklus                                                                           |
| `apps/web/src/media/segmentation.worker.ts`    | Lokale WASM-Inferenz, Maskierung und vollständige Bildkomposition                                                                                   |
| `apps/web/src/media/compositor.ts`, `matte.ts` | Personenbereich, Modelleingabe, zeitliche Glättung, Kantenverfeinerung und Komposition im Worker                                                    |
| `apps/web/src/media/quality.ts`                | Auflösungsstufen, Raumgrenzen und automatische Auflösungswahl                                                                                       |
| `apps/web/src/media/local.ts`                  | Mikrofon, geschützte Kamera und bis zu zwei bewusst gewählte Freigaben                                                                              |
| `apps/web/src/media/mesh.ts`                   | Authentifizierte direkte Peer-Verbindungen, geordnete Signalisierung, Qualitätsbudgets, Chat, Whiteboard und Stummschalten über `vidconfer-control` |
| `apps/web/src/media/transport.ts`              | Gemeinsame Schnittstelle von P2P-Mesh und Servermodus; der signierte Raumzustand wählt                                                              |
| `apps/web/src/media/sfu.ts`                    | Servermodus: eine Verbindung zur SFU, Simulcast-Wahl, Epochenschlüssel, verschlüsselte Nachrichten über die Vermittlung                             |
| `apps/web/src/media/e2ee.worker.ts`            | SFrame-Ver- und Entschlüsselung jedes Bildes im Worker, KID-Prüfung, Schutz vor Wiedereinspielung                                                   |
| `packages/protocol/e2ee.ts`, `sframe.ts`       | Schlüsselverteilung (ECDH, JWE, signierte Epochen), Nachrichtenverschlüsselung, SFrame (RFC 9605)                                                   |
| `apps/server/sfu.ts`                           | Steuerverbindung zur SFU (Wiederverbindung, Ereignisse)                                                                                             |
| `native/sfu`                                   | SFU in Rust (str0m): UDP-Medien, lokale Steuerschnittstelle, Simulcast, Grenzen                                                                     |
| `packages/protocol`                            | Nachrichtentypen, Raumzustand, Eingabegrenzen, Chat- und Whiteboard-Nachrichtenform und JOSE-Authentifizierung                                      |
| `apps/server`                                  | HTTP, WebSocket-Vermittlung und SQLite-Raumablage; keine Medienverarbeitung, keine Chat- und keine Whiteboard-Inhalte                               |
| `apps/server/organizers.ts`, `accounts.ts`     | Nur mit `ORGANIZER_AUTH=app`: Anmeldung, Sitzungen, CSRF, Einrichtungslinks, Admin-API und Kontoablage `accounts.sqlite`                            |
| `apps/server/admin-cli.ts`                     | Admin-Konten ausschließlich auf dem Server anlegen, auflisten und entfernen                                                                         |
| `apps/web/src/AccountApp.vue`                  | Seiten `/anmelden`, `/einrichten` und `/verwaltung` der optionalen Veranstalterverwaltung, getrennt nachgeladen                                     |
| `assets/models`, `licenses`                    | Fixiertes Modell, Herkunft, Prüfsummen und Lizenznachweise                                                                                          |
| `deploy`                                       | Eigener HTTPS-/Vermittlungs-/STUN-Betrieb                                                                                                           |

Vue erhält Zustandsänderungen der Bedienung und gedrosselte lokale Verarbeitungswerte, keine einzelnen Videobilder. WebRTC, Videoelemente und die Verarbeitung im Worker bleiben vom reaktiven Oberflächenzustand getrennt.

## Medien

Jedes Teilnehmergerät verbindet sich mit allen anderen zugelassenen Teilnehmern. 30 Personen erzeugen 435 paarweise Peer-Verbindungen. Pro Gerät werden bis zu 29 Empfänger bedient. Ein Kamera-Bitratenbudget von 100 kbit/s bedeutet deshalb etwa 2,9 Mbit/s Video-Upload; 500 kbit/s etwa 14,5 Mbit/s. Hinzu kommen Audio, Protokollaufwand und gegebenenfalls Freigaben.

### Sendeauflösung der Kamera

Unter „Geräte & Hintergrund“ wählt man „Auto“ (Standard) oder eine feste Stufe. Die Wahl wird nur im Browser gespeichert (`localStorage`, Schlüssel `vidconfer-resolution`). Die Stufen (`apps/web/src/media/quality.ts`) mit Obergrenze je Empfänger:

| Stufe | Größe      | Bilder/s | Budget je Empfänger |
| ----- | ---------- | -------- | ------------------- |
| 180p  | 320 × 180  | 8        | 100 kbit/s          |
| 360p  | 640 × 360  | 15       | 300 kbit/s          |
| 540p  | 960 × 540  | 15       | 500 kbit/s          |
| 720p  | 1280 × 720 | 20       | 800 kbit/s          |

Bis acht Teilnehmer gelten die Stufen unverändert, auch bei ausgeschaltetem Mikrofon. Darüber bleiben die bisherigen sparsamen Profile als Obergrenze; nur hier spielt das Mikrofon noch eine Rolle: mehr als acht Teilnehmer 640 × 360, 12 Bilder/s, 500 kbit/s mit offenem und 320 × 180, 5 Bilder/s, 100 kbit/s mit stummem Mikrofon; mehr als 16 Teilnehmer und mehr als vier offene Mikrofone 384 × 216, 6 Bilder/s, 180 kbit/s beziehungsweise 320 × 180, 5 Bilder/s, 60 kbit/s; mehr als zwölf offene Mikrofone 3 beziehungsweise 2 Bilder/s und 120 beziehungsweise 40 kbit/s. Eine feste Stufe wird in Räumen mit mehr als acht Teilnehmern wie ein offenes Mikrofon begrenzt (höchstens 640 × 360); die Einstellungen weisen dann darauf hin, dass die Bandbreite knapp werden kann.

**Auto** beginnt mit 540p und entscheidet alle fünf Sekunden anhand der WebRTC-Statistik (`mesh.ts`): geschätzte verfügbare Senderate je Verbindung (`availableOutgoingBitrate`, kleinster Wert), Paketverlust laut Empfänger (`remote-inbound-rtp.fractionLost`, größter Wert), Begrenzung des Encoders (`qualityLimitationReason` „bandwidth“ oder „cpu“), gleitender Mittelwert der Zeit je Bild im Freistellungs-Worker und tatsächliche Kamerahöhe. Obergrenze nach Teilnehmerzahl: bis vier Teilnehmer 720p, bis acht 540p, darüber die Raumgrenze; nie mehr, als die Kamera liefert.

- Herunter: Verlust über 5 %, verfügbare Rate unter 80 % des Budgets, Encoder-Begrenzung (erst 20 s nach einem Wechsel, Start oder neuen Verbindungen, damit das Hochfahren der Encoder nicht zählt) oder Worker-Zeit über 60 % des Bildabstands, und zwar in zwei Messungen nacheinander; sofort bei über 15 % Verlust oder Worker-Zeit über dem Bildabstand.
- Hinauf: 20 s lang Verlust unter 2 %, verfügbare Rate mindestens das 1,5-Fache des nächsten Budgets (ohne Empfänger entfällt das) und hochgerechnete Worker-Zeit unter 40 % des nächsten Bildabstands.
- Höchstens ein Wechsel je 10 s. Muss ein Hochschalten innerhalb einer Minute zurückgenommen werden, verdoppelt sich die Wartezeit bis zum nächsten Versuch (bis 160 s); nach zwei Minuten Ruhe gilt wieder 10 s. Neue Teilnehmer senken die Obergrenze sofort.

1080p wird nicht angeboten: Jede Peer-Verbindung kodiert getrennt, also fielen Upload und Encoderlast pro Empfänger an (bei sieben Empfängern grob 10 Mbit/s und sieben 1080p-Encoder). Der Freistellungs-Worker allein schaffte 1920 × 1080 auf dem Entwicklungsrechner in etwa 26 ms je Bild; der Engpass wären Netz und Kodierung.

Die Verbindungsansicht zeigt lokal die Zielgröße samt Stufe und die Größe, die der Encoder tatsächlich sendet (`outbound-rtp.frameWidth`). Der Browser darf weiterhin geringer auflösen oder weniger Bilder senden; Netz und Gerät bestimmen die erreichten Werte.

Die Kamera wird schon vor dem WebRTC-Sender in der Zielgröße zusammengesetzt und ausgegeben. Dadurch müssen 29 Sender nicht jedes kleine Videobild erneut aus einer 720p-Quelle herunterskalieren. Freistellung und Hintergrund bleiben auch beim Größenwechsel vor der Ausgabe verpflichtend; nach einem Größenwechsel steht bis zum nächsten fertigen Bild der Platzhalter auf der Leinwand. „Nicht ersetzen“ zeichnet das Kamerabild in derselben Zielgröße.

### Freistellung im Worker

`compositor.ts` und `matte.ts` im Worker, je Bild:

1. **Personenbereich.** Das Modell bekommt nicht das ganze, auf 1:1 gestauchte 16:9-Bild, sondern einen unverzerrten, etwa quadratischen Ausschnitt um die Person mit Kopffreiheit, wie bei den Selfies, mit denen es trainiert wurde. Ränder werden in die Polsterung wiederholt. Den Ausschnitt legt eine Ganzbildprüfung fest (unverzerrt mit Polsterung, niedrigere Schwelle), mindestens einmal je Sekunde; dabei läuft das Modell zweimal. Zwischen den Prüfungen wächst der Ausschnitt nur, wenn die Person seinen Rand erreicht, damit er nicht von ihr wegdriften kann. Außerhalb des Ausschnitts ist das Alpha 0, also Hintergrund.
2. **Zeitliche Glättung** der Modellwahrscheinlichkeit (Zeitkonstante 70 ms); wo sich das Bild ändert, folgt die Maske sofort, damit sie bei Bewegung nicht nachzieht.
3. **Inselentfernung:** getrennte Personenbereiche unter 5 % des größten fallen weg; zweite Personen bleiben.
4. **Kantenverfeinerung:** schneller Guided Filter mit der Bildhelligkeit als Leitbild; Koeffizienten in Maskenauflösung, angewendet in Ausgabeauflösung (bis 1280 × 720). Die Kante darf sich nur um 0,3 vom interpolierten Modellwert entfernen, damit Hintergrundkanten außerhalb des Konturbands nicht zur Person werden. Danach Smoothstep 0,4–0,7.

Gemessen auf dem Entwicklungsrechner (i7-13700KF, Chromium 158, WASM mit einem Thread) je Bild im Worker, Median: 320 × 180 11 ms, 640 × 360 12 ms, 960 × 540 15 ms, 1280 × 720 17 ms (bisher 8, 8, 10 und 12 ms). Bilder mit Ganzbildprüfung kosten bis etwa 8 ms mehr. Schwächere Laptops und Mobilgeräte sind langsamer; „Auto“ berücksichtigt das über die gemessene Zeit.

Freigaben erhalten separate Videotracks mit einem Budget bis 1,2 Mbit/s und 10 Bildern/s je Empfänger. Kamera und Freigaben sind getrennte Quellen. Das Beenden einer Freigabe wählt nie automatisch eine andere Quelle aus. Audio bekommt ein kleines getrenntes Budget. Die Mikrofon-Stummschaltung senkt die Kameraqualität nur noch in Räumen mit mehr als acht Teilnehmern.

## Servermodus (SFU)

Optional und nur, wenn der Betreiber `MEDIA_MODES` um `sfu` erweitert. Der Raummodus (`media` im signierten Raumzustand) wählt im Browser die Transportschicht: `Mesh` (oben) oder `SfuTransport`. Beide erfüllen dieselbe Schnittstelle (`transport.ts`); `conference.ts` merkt sich die Zertifikate aller angekündigten Teilnehmer und ersetzt die Transportschicht bei einem signierten Moduswechsel während der Konferenz.

```
 Browser A                       Node (Vermittlung)                 SFU (Rust, str0m)            Browser B
 Worker: SFrame-Encrypt ─RTP──────────────────────────────────────► UDP :4421 ──────RTP──────► Worker: SFrame-Decrypt
 sfu-join/answer/layer ─WSS──►  Zulassung prüfen ─ws://127.0.0.1──► Steuerung :4422
 relay (JWE+JWS) ───────WSS──►  an zugelassene Teilnehmer ─────────────────────────────WSS──► Nachricht prüfen
 Gastgeber: e2ee-epoch ─WSS──►  nur an Zugelassene ────────────────────────────────────WSS──► Epoche öffnen
```

**Verbindung.** Nach `ready` (mit dem signierten ECDH-Schlüssel `e2ee`) öffnet der Browser eine `RTCPeerConnection` mit vier vorab ausgehandelten Sendern: Mikrofon, Kamera mit Simulcast (`l` halbe Auflösung bis 150 kbit/s, `h` volle bis `SFU_MAX_KBPS`) und zwei Freigaben. Quellen wechseln mit `replaceTrack`, ohne neue Aushandlung. Das Angebot geht ohne Kandidaten als `sfu-join` an den Server, der es mit einer zufälligen Sitzungskennung an die SFU weitergibt (`join`). Fremde Spuren fügt die SFU per Neuverhandlung hinzu (`sfu-offer`), und zwar erst beim ersten Bild einer Spur. Stream- und Track-ID sind `<Teilnehmer>.<mid des Senders>`; der Sender meldet seine mids im verschlüsselten Medienstatus, so ordnet der Empfänger Spuren Kamera, Mikrofon und Freigaben zu. Die SFU spricht nur Opus und VP8.

**Simulcast.** Standard ist `l`. Alle 1,5 Sekunden misst der Browser die Breite der Videoelemente je Teilnehmer: ab 480 Gerätepixeln `h`, für den aktiven Sprecher (höchster Audiopegel laut `getStats`) schon ab 280. Die SFU schaltet am nächsten Schlüsselbild der Zielebene um und rechnet die Zeitstempel fortlaufend um. Die Kamera sendet im Servermodus wie für einen einzigen Empfänger; „Auto“ wertet nur die Verbindung zur SFU aus.

**Schlüssel.** Der Gastgeber führt die Mitgliederliste: sich selbst und alle Teilnehmer mit gültigem `e2ee`-Schlüssel, die nicht gesperrt sind. Ändert sie sich oder wird der Link erneuert, erzeugt er nach 250 ms eine neue Epoche (zufällige 32-Bit-Nummer, 256-Bit-Geheimnis) und schickt jedem Mitglied seine versiegelte Kopie (`e2ee-epoch`). Neue Epochen gelten sofort zum Empfang, zum Senden nach einer Sekunde. KID = Epoche · 256 + Position in der Mitgliederliste. Der Worker behält sechs, die Seite vier Epochen. Nach Schlüsselwechseln fordert der Worker für Empfänger, die mangels Schlüssel verwerfen mussten, ein Schlüsselbild an.

**Nachrichten.** `SfuTransport` bietet dieselben Funktionen wie die Datenkanäle (`broadcast`, `sendTo`, `sendControl`, `openPeers`), aber über `relay`: an alle mit dem Nachrichtenschlüssel der Sendeepoche, an einen Teilnehmer mit dessen ECDH-Schlüssel. Erreichbar ist, wer in der Sendeepoche Mitglied ist. Nachrichten für eine noch nicht eingetroffene Epoche warten bis zu vier Sekunden.

**Server.** Der Vermittlungsdienst hält eine Steuerverbindung zur SFU (`apps/server/sfu.ts`, Neuverbindung mit Rückoff bis 5 s) und eine Zuordnung Sitzung → Vermittlungsverbindung. Er schließt die SFU-Sitzung mit der Vermittlungsverbindung, schickt bei Entfernungen `kick`, bei Ende oder Wechsel zu P2P `close-room`, prüft die Teilnehmerzahl (`SFU_ROOM_LIMIT`) und meldet Ergebnisse als `sfu-closed` mit Grund. Fällt die Steuerverbindung aus, sind alle Sitzungen beendet; die Browser treten mit Rückoff neu bei.

**SFU.** `native/sfu/crates/vidconfer-sfu`: ein Medienthread besitzt den UDP-Socket und alle `Rtc`-Instanzen (Frame-Modus, NACK/RTX, TWCC), ein Thread die lokale HTTP-/WebSocket-Steuerung. Grenzen: Sitzungen gesamt, Größe je Raum, höchstens vier Spuren je Teilnehmer, eingehende Rate je Sitzung (darüber verwirft sie Video und schließt nach 10 s). DTLS-Pakete, die vor dem Abschluss der eigenen ICE-Prüfung eintreffen, hält sie bis zu 2 s statt sie zu verwerfen. Messungen und Entwurfsgeschichte: `native/sfu/PROTOTYPE.md`.

## Whiteboard

Die Zeichenfläche hat ein festes Seitenverhältnis von 16:9 und Koordinaten von 0 bis 10 000 auf beiden Achsen; jedes Gerät rechnet sie in seine Canvas-Größe um (höchstens doppelte Pixeldichte). Striche liegen in einem eigenen Datenmodell außerhalb des reaktiven Vue-Zustands. Vue erhält nur Zähler (Striche, eigene Striche, voll, Aktivität), Regel und Ansagen. Die Komponente zeichnet neue Punkte schrittweise auf das Canvas und malt die ganze Fläche nur nach Entfernen, Löschen oder Größenänderung neu; gebündelt per `requestAnimationFrame`, mit einem kurzen Zeitgeber für Hintergrund-Tabs.

Beim Zeichnen sammelt der Absender Punkte (Bewegungen unter 6 Einheiten entfallen) und sendet etwa alle 80 ms einen Teil mit höchstens 64 Punkten an alle direkt verbundenen Teilnehmer. Bei 60 Zeigerereignissen pro Sekunde sind das rund 12 Nachrichten zu je etwa 150 Byte, also rund 2 KB/s je Empfänger und zeichnender Person, bei 29 Empfängern etwa 0,5 Mbit/s Upload, nur während gezeichnet wird. Längere Striche gehen nach 1000 Punkten nahtlos in einen neuen Strich über.

Öffnet sich ein Datenkanal, zum ersten Mal oder nach einem Abbruch mit neuer Verbindung, übergeben beide Seiten einander ihre eigenen Striche; der Urheber steht über den Kanal fest. Ein später Beitretender fragt zusätzlich nach der ganzen Fläche, auch nach Strichen von Teilnehmern, die gegangen sind oder zu denen kein direkter Kanal besteht: zuerst den Gastgeber, ohne Gastgeberkanal 2,5 Sekunden nach dem ersten offenen Kanal einen Gast (nur unter der Regel „Alle“), nach 6 Sekunden ohne Antwort den nächsten. Nach 20 Sekunden verschwindet der Ladehinweis; weitergegeben wird die Fläche erst, wenn sie vollständig ist. Wer als Erster im Raum ist, hat die Fläche bereits. Die Antwort umfasst bei voller Fläche (40 000 Punkte) etwa 10 Nachrichten zu höchstens 60 000 Zeichen, zusammen rund 0,5 MB; die Listen der verbundenen Urheber kommen zusammen noch einmal höchstens auf diese Größe.

## Auslieferung

Vite erstellt statische App-Dateien und den Worker. Modell und WASM liegen im Release auf demselben Ursprung; Modellbytes werden gegen das ausgelieferte Manifest geprüft. Für den Betrieb werden Dateien vorkomprimiert. Der Service Worker cached ausschließlich eigene öffentliche App-/Laufzeit-/Modelldateien, keine API-Antworten oder Zugangsdaten. Neue Worker warten regulär auf das Ende der alten App-Sitzungen.

Der Node-Dienst hält aktive Sockets im Speicher und speichert Raumdaten in SQLite. Ein Serverneustart erfordert neue Signalisierung, aber keine zentrale Medienwiederherstellung. Der Gastgeber muss zur erneuten Autorisierung verfügbar sein. Caddy terminiert HTTPS; coturn läuft standardmäßig ausschließlich als STUN-Helfer. Optional (`TURN_SECRET`/`TURN_URLS`) gibt der Server authentifizierten Raummitgliedern in `hello` zeitlich begrenzte TURN-REST-Zugangsdaten für einen eigenen coturn-Relay; andere TURN-Angaben werden in Server und Browser abgewiesen.

## Nativer Windows-Client

`native/client` ist ein eigener Cargo-Workspace (Rust) und tritt Räumen als Gast bei, mit demselben Protokoll wie der Browser; Server und Browser bleiben unverändert. Einzelheiten, Bauen und Grenzen: [`native/client/README.md`](../native/client/README.md).

| Ort                         | Verantwortung                                                                                                                                                     |
| --------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/vidconfer-protocol` | Rust-Portierung von `packages/protocol` (Einladungen, JOSE-Nachweise, Zulassungen, signierte Signale, Besitznachweis, Chat-Regeln, Löschungen, Stummschaltbitten) |
| `crates/vidconfer-core`     | Gastseite von `conference.ts`/`mesh.ts` auf libwebrtc (LiveKit-Bindings), Kamera über Media Foundation, Mikrofon/Lautsprecher über libwebrtcs Audio-Geräte-Modul  |
| `crates/vidconfer-app`      | egui-Oberfläche `vidconfer.exe`, Videodarstellung über wgpu/Direct3D 12 (YUV im Shader), Einstellungen                                                            |
| `interop/`                  | Gegenprüfung TypeScript ⇄ Rust, Interop-Läufe mit dem Browser als Gastgeber, Oberflächenprüfung mit Bildschirmfotos                                               |

Ein Task besitzt den gesamten Sitzungszustand; WebRTC-Rückrufe reichen nur Ereignisse weiter, sodass Signale wie in den Warteschlangen von `mesh.ts` in Eingangsreihenfolge geprüft werden. Die Oberfläche liest einen gemeinsamen Anzeigezustand und je Videostrom ein Ein-Platz-Postfach („neuestes Bild gewinnt“). Medien sind wie im Browser-P2P-Modus Ende-zu-Ende per DTLS-SRTP geschützt; die Fingerprints stehen in signierter SDP. SFrame wird im P2P-Modus nicht verwendet. Die Kamerakette hat eine Bearbeitungsstufe vor WebRTC und Vorschau, in die eine spätere Hintergrundersetzung eingesetzt wird; in diesem Stand sendet sie das Kamerabild unbearbeitet und sagt das in der Oberfläche.

## Wer Räume anlegen darf

`ORGANIZER_AUTH` steuert, ob die App selbst prüft, wer `POST /api/rooms` aufrufen darf. In der Voreinstellung (`off`) tut sie das nicht: Sie registriert keine Konto-Routen, öffnet keine Kontodatenbank, und `/api/config` bleibt unverändert; ein vorgeschalteter Proxy entscheidet (nginx-Variante: Basic Auth über `vidconfer-zugang`). Mit `app` registriert `buildServer` die Routen aus `organizers.ts`, liefert `/anmelden`, `/einrichten` und `/verwaltung` als App-Seiten aus und meldet `organizerAuth: true` in `/api/config`. Die Startseite fragt dann den Anmeldestatus ab und schickt `X-CSRF-Token` beim Anlegen mit; Einladungslinks unter `/room/…` fragen nichts davon ab.

`accounts.sqlite` liegt neben `rooms.sqlite` in `DATA_DIR`, damit Räume und Konten getrennt bleiben und Räume weiter ablaufen, während Konten dauerhaft sind. Tabellen:

| Tabelle    | Spalten                                                                                                                                                                   |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `accounts` | `id`, `name` (eindeutig, ohne Groß-/Kleinschreibung), `role` (`admin`/`organizer`), `passwordHash`, `disabled`, `setupHash`, `setupExpiresAt`, `createdAt`, `lastLoginAt` |
| `sessions` | `hash` (SHA-256 des Cookie-Tokens), `accountId`, `createdAt`, `lastSeen`                                                                                                  |

Endpunkte: `GET /api/auth/session`, `POST /api/auth/login`, `POST /api/auth/logout`, `POST /api/auth/setup-info`, `POST /api/auth/setup`; für Admins `GET`/`POST /api/admin/organizers`, `POST /api/admin/organizers/:id/disable|enable|reset` und `DELETE /api/admin/organizers/:id`. Sitzungsprüfung und Ratenbegrenzung der Anmeldung (`LoginThrottle`, im Speicher) sitzen in `organizers.ts`; Passworthashing, Einrichtungslinks und Sitzungsablauf in `accounts.ts`. Die Kommandozeile öffnet dieselbe Datei in einem eigenen Prozess; SQLite im WAL-Modus mit `busy_timeout` ordnet die Zugriffe, und der Dienst liest Konten bei jeder Anfrage neu.

## Offene Abnahme

Die Architektur setzt die gewünschte reine P2P-Verteilung um. Ihre Eignung für 30 Kameras auf allen Referenzgeräten bleibt ein Mess- und Abnahmethema. Ein erfolgreiches lokales Browserexperiment ist keine Zusage für Mobilgeräte oder restriktive Internetanschlüsse. TURN ist als Rückfallebene für P2P optional. Der Servermodus mit SFU ist optional und lokal mit drei Chromium-Browsern geprüft; Messungen auf einem Linux-Server, mit Firefox und Safari und in echten Netzen stehen aus.
