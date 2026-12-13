# VidConfer für Windows (native/client)

Ein nativer Windows-Client in Rust: **egui/eframe** für die Oberfläche, **libwebrtc** (LiveKit-Bindings
`libwebrtc` 0.5.0) für die Medien, ein **Velopack**-Installationsprogramm für die Installation pro
Benutzer. Die App tritt einer VidConfer-Konferenz als Gast bei oder leitet sie als Gastgeber und
spricht dasselbe Protokoll wie der Browser; Server und Web-App bleiben unverändert.

Stand: Meilenstein 2 (Gast und Gastgeber im P2P-Modus, Bildschirmfreigabe, Hintergrundersatz,
Whiteboard, automatische Auflösung, vorbereitete Updates, dunkles Glas-Design). Der Servermodus
(SFU mit SFrame, `native/sfu`) ist nicht Teil davon: Räume im Servermodus lehnt die App mit Hinweis ab.

## Was die App kann

- **Beitreten:** Teilnehmerlink (`https://…/room/<id>#k=…&a=…&p=…`) ins Eingabefeld einfügen oder als
  Kommandozeilenargument übergeben (`vidconfer.exe <Link>`). Die App prüft den Link beim Server
  (`GET /api/rooms/<id>`), zeigt Titel und Gültigkeit, fragt Anzeigenamen und bei Bedarf das
  Konferenzpasswort ab. Unverschlüsseltes `http://` ist nur für `localhost` erlaubt. Gastgeberlinks
  (`…&h=…&s=…`) öffnen die Konferenz als Gastgeber.
- **Zulassung wie im Browser:** je Beitritt neuer ES256-Sitzungsschlüssel, HS256-Einladungsnachweis,
  Warteraum („Du bist im Warteraum …“), vom Gastgeber signiertes Teilnehmerzertifikat, Besitznachweis
  des Sitzungsschlüssels nach `hello` (`VC-POSSESSION`), `ready` erst danach, Erneuerung alle 90 s,
  Wiederverbindung des Vermittlungssockets mit Besitznachweis (`resume`) und Backoff, Ablehnung,
  Entfernung, Konferenzende und -ablauf, Raumzustand mit Konsistenzprüfung, signierte Gastgeberbefehle
  über Vermittlung und Datenkanal inklusive Linkerneuerung (`remove`, `rotate`) und Weitergabe an
  andere Teilnehmer.
- **Mesh:** signiertes `hello` je Gegenstelle, signierte SDP-/ICE-Nachrichten mit Sequenznummern,
  deterministischer erster Anbieter, Perfect Negotiation, gepufferte und veraltete ICE-Kandidaten,
  ICE-Neustart, „Verbindungen erneut versuchen“. STUN und TURN aus `hello` (nur STUN ohne und TURN mit
  Zugangsdaten, wie `checkIceServers`). Je Gegenstelle zeigt die Teilnehmerliste „Direkt“ oder „Über
  Relay (verschlüsselt)“ (gewähltes Kandidatenpaar aus den WebRTC-Statistiken).
- **Kamera und Mikrofon:** Kamera über Windows Media Foundation (NV12), Mikrofon und Lautsprecher über
  das Plattform-Audio-Modul von libwebrtc (WASAPI) mit WebRTCs Echounterdrückung, Rauschunterdrückung
  und Pegelregelung. Geräteauswahl für Kamera, Mikrofon und Lautsprecher, Mikrofon/Kamera an/aus
  (Alt+M/Alt+V). Die Wahl von Name, Geräten, Auflösung und Hintergrund bleibt in
  `%APPDATA%\VidConfer\einstellungen.json`; Links, Passwörter und Schlüssel werden nie gespeichert.
- **Sendeauflösung (Auto/360p/540p/720p):** Wie in der Web-App wählt der Gerätedialog die
  „Kameraauflösung“: „Auto (empfohlen)“, „360p (640 × 360)“, „540p (960 × 540)“ oder „720p (1280 × 720)“;
  die Wahl gilt sofort und bleibt gespeichert (Werte wie `vidconfer-resolution` im Browser). Auto ist
  eine Portierung von `AutoQuality` aus `quality.ts`: Leiter 180p/360p/540p/720p mit Start bei 540p;
  herunter nach zwei überlasteten 5-s-Intervallen (sofort bei über 15 % Verlust) – verfügbare Senderate
  unter 80 % des Profils, Verlust über 5 %, Encoder durch Bandbreite oder CPU begrenzt (erst 20 s nach
  Kamerastart oder neuen Teilnehmern) oder Hintergrundersatz zu langsam; hinauf nach 20 s Reserve;
  höchstens alle 10 s eine Änderung, ein misslungener Schritt nach oben verdoppelt die Wartezeit.
  Obergrenzen nach Teilnehmerzahl (bis 4: 720p, bis 8: 540p, darüber 360p) und Kamerahöhe, ab neun
  Teilnehmern zusätzlich die Raumgrenzen des Browsers. Die Statistiken (`qualityLimitationReason`,
  `fractionLost`, `availableOutgoingBitrate`) liest die Sitzung alle 5 s wie `mesh.ts`.
- **Hintergrund** (siehe unten): „Nicht ersetzen“, Unschärfe, fünf Farben oder ein eigenes Bild mit
  derselben Selfie-Segmentierung wie der Browser; das rohe Kamerabild geht nie an WebRTC, solange
  ersetzt wird.
- **Bildschirmfreigabe:** ganzer Bildschirm oder einzelnes Fenster (Windows Graphics Capture über
  Direct3D 11, BGRA → I420 mit libyuv, eingepasst in höchstens 1920 × 1080, etwa 10 Bilder/s, kein Ton).
  Wie im Browser höchstens zwei Freigaben gleichzeitig, jede ein eigener MediaStream `{kind: 'screen'}`
  mit dem Fenstertitel bzw. „Bildschirm N“ als Bezeichnung (≤ 60 Zeichen), gesendet mit den Grenzen aus
  `mesh.ts` (1,2 Mbit/s, 10 Bilder/s je Gegenstelle). „Bildschirm teilen“ öffnet eine Auswahl der
  Bildschirme und sichtbaren Fenster (ohne verborgene, minimierte, Werkzeugfenster und die App selbst);
  die eigene Freigabe zeigt, was gesendet wird, mit „Freigabe beenden“. Schließt sich das Fenster,
  endet die Freigabe mit Hinweis; mit dem Verlassen enden alle. Eigene und empfangene Freigaben
  erscheinen groß und unbeschnitten über der Kameraleiste; bei mehreren wechselt man über Schaltflächen
  oder zeigt sie nebeneinander. Den gelben Aufnahmerahmen schaltet die App ab, soweit Windows es zulässt.
- **Galerie:** alle Teilnehmer mit Video und Ton, Spaltenwahl wie in der Web-App, Selbstansicht
  gespiegelt, Sprecherrahmen, Großansicht, Verbindungsstatus, „Nur für mich stummschalten“.
- **Chat** über den Datenkanal `vidconfer-control` nach SECURITY.md: Absender, Name und Rolle nur aus
  dem Zertifikat der Gegenstelle, strenge Nachrichtenform, 2000 Zeichen, Steuer- und Bidi-Zeichen
  entfernt, reiner Text, Chat-Regel „Alle/Nur Gastgeber/Aus“ beim Senden und Empfangen, 8 Nachrichten
  je 10 s senden, 16 je Absender annehmen, Entwurf bleibt erhalten, wenn niemand verbunden ist,
  signierte Löschungen (`VC-CHAT-DELETE`) prüfen und einmal weitergeben, Gastgeber-Markierung.
- **Whiteboard** über denselben Datenkanal nach SECURITY.md: Urheber aus dem Zertifikat der Gegenstelle,
  strenge Nachrichtenform (`wb-stroke`, `wb-remove`, `wb-sync`, `wb-snapshot`, `wb-own`, `wb-clear`),
  Koordinaten 0–10 000 auf einer 16:9-Fläche, fünf Farben, zwei Stärken, Obergrenzen 64 Punkte je Teil,
  1000 je Strich, 1500 Striche und 40 000 Punkte je Fläche. Die Regel „Alle/Nur Gastgeber/Aus“ gilt beim
  Zeichnen und beim Empfangen. Gesendet werden höchstens 150 Nachrichten in 10 s (Teile etwa alle
  80 ms, Rest in Reihenfolge zurückgehalten), angenommen bis zu 300 je Absender. Radierer und
  „Rückgängig“ (Strg+Z) wirken nur auf eigene Striche; bei jedem neuen Kanal gibt die App ihre eigenen
  Striche weiter. Wer später beitritt, fragt zuerst den Gastgeber nach der Fläche (Vorsprung 2,5 s,
  Wiederholung nach einem Löschen, Aufgabe nach 20 s). Das vom Gastgeber signierte Löschen
  (`VC-WB-CLEAR`) wird geprüft, je Kennung einmal angewendet und einmal weitergegeben. Werkzeuge und
  Hinweistexte wie in der Web-App, Export als PNG in den Ordner „Downloads“; die Fläche liegt groß auf
  der Bühne über der Kameraleiste.
- **Stummschaltbitten** des Gastgebers (`VC-MUTE`) werden wie im Browser geprüft und ausgeführt; die App
  zeigt „Der Gastgeber hat dein Mikrofon stummgeschaltet.“
- **Gastgeber** (siehe unten): Raum anlegen, Warteraum, Zulassen/Ablehnen/„Ablehnen und Link erneuern“,
  Sperren, Entfernen, Stummschalten, Chat- und Whiteboard-Regeln, Einladungslink kopieren und erneuern,
  Gastgeberlink kopieren, „Für alle beenden“.
- **Servermodus:** Räume mit `media: 'sfu'` (Raumprüfung, signierter Zustand in der Zulassung oder ein
  späterer `media`-Befehl des Gastgebers) verlässt die App mit „Diese Konferenz nutzt den Servermodus.
  VidConfer für Windows unterstützt bisher nur direkte Verbindungen; bitte im Browser teilnehmen.“ Die
  neuen Servernachrichten (`sfu-*`, `relay`, `e2ee-epoch`, `e2ee` in `hello`/`peer`) werden ignoriert.
- **Oberfläche** auf Deutsch im dunklen Glas-Design der Web-App, Tastaturbedienung, AccessKit-Namen für
  Bildschirmleser.
- **Updates** (vorbereitet, siehe unten): die installierte App prüft einmal je Start leise auf eine neue
  Version und startet nur auf Wunsch und nie während eines Gesprächs neu.

## Gastgeber

**Raum anlegen:** „Konferenz starten“ auf der Startseite öffnet „Deine Konferenz starten“ wie in der
Web-App: Adresse des VidConfer-Servers, die Anmeldung, falls ein Reverse Proxy sie für `/api/rooms`
verlangt (HTTP Basic Auth wie in `deploy/nginx-systemd`; der Benutzername wird gemerkt, das Passwort
nie), Name, optionales Passwort, Gültigkeit (1–24 Stunden) und Warteraum. Die App erzeugt wie
`prepareRoom()` neue Gastgeberschlüssel und eine Raumkennung, signiert den Anfangszustand (`VC-STATE`,
mit Warteraum, Chat und Whiteboard „Alle“, ohne `media` – also P2P) und sendet `POST /api/rooms` mit dem
Ursprung des Servers als `Origin`. Ohne oder mit falscher Anmeldung erscheint „Der Server verlangt zum
Anlegen eines Raums eine Anmeldung …“ bzw. „Die Anmeldung wurde abgewiesen …“. Der optionale App-Modus
`ORGANIZER_AUTH=app` (Anmeldung mit Sitzung und CSRF-Token unter `/anmelden`) wird nicht unterstützt;
dafür den Raum im Browser anlegen und den Gastgeberlink in der App öffnen.

**Gastgeberlink:** Die Vorschau eines Gastgebers zeigt „Einladungslink kopieren“ und „Gastgeberlink
kopieren“ mit dem Rat, den Gastgeberlink sicher aufzubewahren. Ein Gastgeberlink lässt sich auch später
(oder auf einem anderen Gerät) in der App öffnen: der Zustand kommt dann aus der vom Gastgeber
signierten Kopie des Servers (`stateToken`, `X-Host-Access`) oder, ohne sie, unsigniert mit den
ursprünglichen Feldern und dem Hinweis, dass die Einstellungen veraltet sein könnten. Anders als der
Browser behält die App den Zustand nicht über einen Neustart hinweg; „Erneut beitreten“ nutzt den
neuesten Zustand und Link.

**Im Gespräch** (Port der Gastgeberteile von `conference.ts`, `crates/vidconfer-core/src/session/host.rs`):
eigenes Gastgeberzertifikat bei `hello` und alle 90 s; `admit` mit Einladungsnachweis direkt zulassen
oder in den Warteraum (`waiting` an den Gast, höchstens 50; zurückkehrende Sitzungen behalten den
zugelassenen Namen); `renew` von Gästen prüfen und neu ausstellen; `deny`; signierte Befehle (`lock`,
`unlock`, `remove` mit neuem Zugangstoken und Einladungsgeheimnis, `rotate`, `end`, `waiting-room`,
`chat`, `whiteboard`) über die Datenkanäle (mit neuem Geheimnis) und an den Server (mit signierter
Zustandskopie); unbestätigte Befehle werden nach einer Wiederverbindung in Reihenfolge nachgereicht
(`admin` und `accessBase` in `auth`, Abgleich über `version` in `hello`). Stummschaltbitten für einen
(`VC-MUTE` mit Sitzung) oder alle, Chat-Löschungen (`VC-CHAT-DELETE`), Whiteboard für alle löschen und
Abbilder für Nachzügler. Den Servermodus bietet die App als Gastgeber nicht an.

**Oberfläche:** „Gastgeber“ in der Werkzeugleiste (mit der Zahl der Wartenden) öffnet Raum
sperren/öffnen, Warteraum an/aus, Chat und „Wer darf zeichnen?“ (Alle/Nur Gastgeber/Aus), „Alle
stummschalten“, Einladungslink kopieren/erneuern, Gastgeberlink kopieren und „Für alle beenden“ (mit
Rückfrage, auch im Verlassen-Dialog). Die Teilnehmerliste zeigt oben den Warteraum mit „Zulassen“,
„Ablehnen“, „Ablehnen und Link erneuern“ und „Alle zulassen“ und unter jedem Teilnehmer
„Stummschalten“ und „Entfernen“ (mit Rückfrage); im Chat kann der Gastgeber Nachrichten anderer löschen.

## Verschlüsselung

Der Browser nutzt im P2P-Modus **kein SFrame** und keine Insertable Streams. Medien und Datenkanäle sind
Ende-zu-Ende per **WebRTC-DTLS-SRTP** zwischen den Geräten geschützt; die DTLS-Fingerprints stehen in
der vom Sitzungsschlüssel signierten SDP, die an die vom Gastgeber zugelassenen Teilnehmer gebunden ist.
Die App macht genau dasselbe. Ein TURN-Relay sieht nur verschlüsselte Pakete. Für den Servermodus ist
SFrame nötig; die LiveKit-Bindings bieten dafür keinen allgemeinen Frame-Transform (Details und
Aufwand: `native/p2p/PROTOTYPE.md`, Abschnitt „Encoded-Frame-Transform für SFrame“).

## Hintergrund

Wie in der Web-App (`camera.ts`, `compositor.ts`, `matte.ts`, `segmentation.worker.ts`) ersetzt die App
den Kamerahintergrund auf dem Gerät, bevor das Bild gesendet wird: „Nicht ersetzen“, Unschärfe, die
Farben „Salbei“ (Voreinstellung), „Sand“, „Himmel“, „Nacht“, „Lavendel“ oder ein eigenes Bild (PNG,
JPEG, WebP, Windows-Dateidialog; das Bild bleibt auf dem Gerät, gespeichert wird nur der Pfad). Die
Auswahl steht in der Vorschau und im Gerätedialog, darunter der Zustand („Hintergrundschutz wird
vorbereitet …“, „Hintergrund wird auf diesem Gerät ersetzt.“ usw.).

- **Modell:** dasselbe Selfie-Segmentierungsmodell wie der Browser (`assets/models/selfie-segmentation.onnx`,
  Lizenz in `licenses/models`), in `vidconfer.exe` eingebettet und beim Laden gegen die SHA-256 aus
  `model-manifest.json` geprüft, ausgeführt mit **tract** (reines Rust, CPU, statische CRT; kein ONNX
  Runtime, kein DirectML). Eingabe 3 × 256 × 256, Personenverfolgung, zeitliche Glättung,
  Inselentfernung und geführter Filter mit denselben Parametern wie `compositor.ts`/`matte.ts`; ein
  optionaler Test vergleicht die Maske mit `matte.ts` (höchstens eine Stufe von 255 Abweichung in 7 von
  76 800 Werten).
- **Grundsatz:** Nur die ausdrückliche Wahl „Nicht ersetzen“ lässt das Kamerabild durch. Bei jeder
  Ersetzung ist ein Bild entweder zusammengesetzt oder ein neutraler Platzhalter (#183735): solange das
  Modell lädt, nach Fehlern und direkt nach einem Wechsel. Zusammengesetzte Bilder tragen die Generation
  ihrer Wahl, sodass ein Wechsel nie ein rohes oder veraltetes Bild durchlässt. Fehler schalten die
  Ersetzung nie ab; die Oberfläche bietet dann „Nicht ersetzen“ an. „Nicht ersetzen“ gilt wie im Browser
  nur bis zum Verlassen der Konferenz und wird nie gespeichert.
- **Kette:** Aufnahme → I420 → Skalierung auf das Sendeprofil → `FrameProcessor` → WebRTC-Quelle und
  Selbstansicht (`media.rs`); nur die Ausgabe des Prozessors erreicht WebRTC und Vorschau. Die
  Zusammensetzung läuft je Kamera in einem eigenen Thread (ein Bild in Arbeit, weitere werden verworfen).

## Design

Die App nutzt dasselbe dunkle Glas-Design wie die Web-App: tiefblauer Verlauf (#0b1020 → #151a3a) mit
weichen Farbfeldern in Indigo, Violett und Cyan, durchscheinende Glasflächen mit hellem 1-px-Rand und
weichem Schatten, Pillen-Buttons und der Akzentverlauf #7c8cff → #22d3ee; Namen und Status als
Glaspillen auf den Kacheln, aktiver Sprecher mit Akzentrand. Farben, Radien und Malhilfen (Hintergrund,
Glasflächen, Pillen, Verläufe, Avatare, Rahmen für Panels, Dialoge und Hinweise) stehen zentral in
`crates/vidconfer-app/src/theme.rs`; neue Oberflächen verwenden diese statt eigener Farbwerte. Ein Test
in `theme.rs` prüft die Kontraste nach WCAG AA (Text mindestens 4,5:1, Feldränder und Fokusring
mindestens 3:1) über den hellsten Stellen des Hintergrunds (354 Farbpaare). Echtes Hintergrund-Blur
gibt es in egui nicht; Dialoge sind dafür zu 95 % deckend.

## Aufbau

| Ort | Inhalt |
| --- | --- |
| `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` | Workspace, direkte Abhängigkeiten mit `=x.y.z` fixiert, statische CRT, Pfad zu libwebrtc |
| `crates/vidconfer-protocol` | Rust-Portierung von `packages/protocol` inklusive Whiteboard (`whiteboard.rs`), Raumzustandskopie (`VC-STATE`) und `media` des Servermodus (`native/p2p` nutzt die Crate per Pfad) |
| `crates/vidconfer-core` | Engine: Linkprüfung und Raum anlegen (`link.rs`), Sitzung (`session.rs`, Gastgeber in `session/host.rs`), lokale Medien (`media.rs`, `media/share.rs`, `camera.rs`), Bildschirmaufnahme (`screen.rs`), Hintergrund (`background/`), Whiteboard (`whiteboard.rs`), Sendequalität (`quality.rs`), Videopostfächer (`video.rs`), Anzeigezustand (`view.rs`); `vidconfer-headless` für Tests |
| `crates/vidconfer-core/compat` | Ersatz für STL-Hilfsfunktionen älterer MSVC-Versionen (siehe `native/p2p/PROTOTYPE.md`, Toolchain) |
| `crates/vidconfer-app` | `vidconfer.exe`: egui-Oberfläche (`app.rs` mit `app/{share,background,whiteboard,host,quality,update}.rs`), Design (`theme.rs`), wgpu-Videodarstellung (`gpu_video.rs`), Update-Prüfung (`update.rs`), Dateidialog (`file_dialog.rs`), Icon und Versionsressource |
| `interop/` | `crosscheck.ts` (TypeScript ⇄ Rust), `run-interop.mjs` (Browser ⇄ App-Kern), `screen-interop.mjs`, `background-interop.mjs`, `whiteboard-interop.mjs`, `host-interop.mjs` (mit Basic-Auth-Proxy), `gui-check.mjs` und `host-gui.mjs` (Bildschirmfotos von `vidconfer.exe`) |
| `scripts/` | `fetch-libwebrtc.mjs` (Download mit SHA-256-Prüfung), `build-installer.ps1` (Velopack, Update-Ordner) |

Videodarstellung nach der Empfehlung aus `native/gui-spike`: je Videostrom dauerhafte wgpu-Texturen
für Y, U und V, YUV→RGB, Spiegelung und abgerundete Ecken im WGSL-Shader, gezeichnet per
`egui_wgpu`-Callback; Direct3D 12 als Backend, ohne DX12-Adapter die Wahl von wgpu. Ohne wgpu
(Oberflächentests) zeichnen egui-Texturen.

## Bauen

Voraussetzungen: Rust (rustup, MSVC-Ziel, ≥ 1.95), Visual Studio 2022 mit C++-Werkzeugen, Node.js ≥ 24
(Skripte, Interop), für den Installer das .NET-8-SDK. Alle Befehle **im Verzeichnis `native/client`**,
weil Cargo dort `.cargo/config.toml` liest (libwebrtc-Pfad, Compilerschalter). Build-Ausgaben gern
außerhalb von Cloud-Ordnern, z. B. `$env:CARGO_TARGET_DIR = "C:\dev\vidconfer\target-win"`. Mehrere
Arbeitsverzeichnisse (Git-Worktrees) können eine libwebrtc-Kopie über `LK_CUSTOM_WEBRTC` (absoluter Pfad)
teilen; die Einstellung in `.cargo/config.toml` überschreibt eine gesetzte Variable nicht.

```powershell
cd native/client
node scripts/fetch-libwebrtc.mjs          # 114 MB, SHA-256 geprüft, nach target/webrtc
cargo test                                # Protokoll, Kern, Oberfläche (egui_kittest)
cargo build --release -p vidconfer-app    # target/release/vidconfer.exe
cargo run --release -p vidconfer-app -- "<Teilnehmer- oder Gastgeberlink>"
```

Optionen von `vidconfer.exe`: `--backend dx12|vulkan|gl|auto`. Diagnose-Umgebungsvariablen (nur für
automatische Prüfungen, beschrieben in `src/main.rs`): `VIDCONFER_SYNTHETIC=1` (Testbild und Testton
statt Geräten), `VIDCONFER_JOIN_AS=Name`, `VIDCONFER_PANEL=chat|participants|share|whiteboard|devices|leave|host|create`,
`VIDCONFER_SHARE=monitor:N|window:TITEL|synthetic`, `VIDCONFER_DRAW=X1;Y1;X2;Y2[;Farbe;Stärke]|…`,
`VIDCONFER_BACKGROUND=none|blur|color:#rrggbb|image:PFAD`, `VIDCONFER_UPDATE_URL`, `VIDCONFER_UPDATE_REPORT`,
`VIDCONFER_UPDATE_AUTO`, `VIDCONFER_SCREENSHOT=datei.png` mit `VIDCONFER_SCREENSHOT_AFTER=Sekunden`.
`vidconfer-headless --help` listet die Optionen des Testclients (u. a. `--share`, `--background`,
`--resolution`, `wb-*`-Skriptschritte, `--create-room`, `--host-script`).

## Installer erzeugen

```powershell
powershell -ExecutionPolicy Bypass -File native\client\scripts\build-installer.ps1 -Version 0.2.0 -Output C:\dev\vidconfer\installer
```

Ergebnis in `<Output>\Releases`: `VidConfer-win-Setup.exe` (Installationsprogramm), `VidConfer-win-Portable.zip`
und die Velopack-Pakete (`VidConfer-<Version>-full.nupkg`, ab der zweiten Version auch `-delta.nupkg`) mit
`RELEASES`/`releases.win.json`. Das Setup installiert ohne Administratorrechte nach `%LOCALAPPDATA%\VidConfer`,
legt einen Startmenü-Eintrag „VidConfer“ an und trägt die App unter „Einstellungen → Apps“ zur
Deinstallation ein (`Update.exe --uninstall`). `Setup.exe --silent` installiert ohne Dialog. Velopack
verweigert ein zweites Paket derselben Version im selben `Releases`-Ordner: für einen Neubau die Version
erhöhen oder den Ordner leeren. Mitgeliefert werden `LICENSE.txt`, `NOTICE.txt` und
`THIRD_PARTY_NOTICES.txt` (alle Rust-Crates mit Lizenz sowie der Lizenztext des libwebrtc-Pakets; das
Skript ist als UTF-8 mit BOM gespeichert, damit Windows PowerShell 5.1 die Umlaute richtig schreibt).
Velopack ist als lokales dotnet-Werkzeug fixiert (`.config/dotnet-tools.json`, vpk 1.2.161, passend zur
Crate `velopack` 1.2.161); `main.rs` ruft als Erstes `VelopackApp::build().run()` für die Installations-
und Deinstallations-Hooks auf.

**Code-Signing (vorbereitet, nicht aktiv):** Ohne Signatur warnt Windows SmartScreen beim ersten Start
des Setups. Zum Signieren `-SignParams` mit signtool-Parametern übergeben, z. B.
`-SignParams '/fd sha256 /tr http://timestamp.digicert.com /td sha256 /sha1 <Zertifikats-Fingerabdruck>'`
(Zertifikat im Benutzerspeicher) – Velopack signiert dann `vidconfer.exe`, `Update.exe` und das Setup.
Alternativ `vpk pack --azureTrustedSignFile metadata.json` für Azure Trusted Signing.

**Updates (vorbereitet, nichts veröffentlicht):** Die installierte App (Setup oder portables Paket) fragt
einmal je Start im Hintergrund nach einer neuen Version; ein Entwicklungsbuild fragt nie.

- Quelle: `VIDCONFER_UPDATE_URL`, sonst die Einstellung `updateUrl`, sonst die GitHub-Releases von
  `https://github.com/henningmattes/VidConfer`. `off` schaltet die Prüfung ab; `http://` ist nur für
  `localhost` erlaubt.
- Die Anfrage verrät der Update-Quelle die IP-Adresse; bei einer HTTP-Quelle stehen außerdem die
  installierte Version, die App-Kennung „VidConfer“ und der Kanal in der Adresse
  (`releases.win.json?localVersion=0.1.0&id=VidConfer&stagingId=`; die Staging-Kennung von Velopack wird
  bewusst leer gesendet). Keine Telemetrie.
- Bei einer neuen Version zeigt die App außerhalb von Gesprächen leise „Eine neue Version ist verfügbar
  (x.y.z).“ mit „Herunterladen und neu starten“ und „Später“; neu gestartet wird nur auf Wunsch und nie
  während eines Gesprächs. Ein heruntergeladenes, noch nicht angewendetes Update spielt Velopack beim
  nächsten Start ein.
- Eigener Server: `build-installer.ps1 -Channel win -UploadDir <Ordner>` legt mit `vpk upload local`
  (ohne Netz) einen Ordner für den Webserver an (`releases.win.json`, `RELEASES`, Voll- und
  Delta-Pakete, Setup, Portable); Inhalt z. B. nach `https://video.if-schule.de/downloads/windows/`
  kopieren und `updateUrl` bzw. `VIDCONFER_UPDATE_URL` darauf setzen.
- GitHub-Release (nur von Hand, mit Token mit Schreibrecht für Inhalte), aus `native\client`:
  `dotnet vpk upload github --outputDir <Output>\Releases --channel win --repoUrl https://github.com/henningmattes/VidConfer --token <TOKEN> --releaseName "VidConfer für Windows <Version>" --tag windows-v<Version>`.
  Ohne `--publish` entsteht ein Entwurf, den die App nicht sieht; nach Prüfung auf GitHub veröffentlichen.

## Prüfen

Alle Interop-Skripte starten den Node-Server dieses Repositorys (oder mit `--repo PFAD` einen anderen,
gebauten Stand: `npm ci && npm run build`) mit eigenem `DATA_DIR` auf einem Port aus 4861–4899 (`--port`;
niedrigere Ports nutzen andere Testläufe auf diesem Rechner) und verwenden nie einen fremden Server.
Bildschirmfotos können mit `--shots DIR` außerhalb des Repositorys landen.

| Prüfung | Befehl | Nachweis |
| --- | --- | --- |
| Rust-Tests | `cargo test` (in `native/client`) | Protokoll 32 (u. a. Raumzustand mit Warteraum/Chat/Whiteboard/`media`, `rotate`, `VC-STATE`, Chat-Löschung, Stummschaltbitten, Besitznachweis, ICE-Server-Regeln, Whiteboard-Nachrichten), Kern 69 (+1 optionaler Masken-Vergleich mit `matte.ts`: Gastgeber, Whiteboard, Hintergrund, Freigaben, Sendequalität, Linkprüfung, Raum anlegen), Oberfläche 16 + 10 über AccessKit (Freigabe, Whiteboard, Hintergrund, Auflösung, Updates, Gastgeber), WCAG-Kontraste |
| TypeScript ⇄ Rust | `node --import tsx native/client/interop/crosscheck.ts` (im Repository-Wurzelverzeichnis; `VIDCONFER_CROSSCHECK_RELEASE=1` nutzt den Release-Build) | 156 TypeScript-Token/Eingaben von Rust geprüft, 44 Rust-Token von TypeScript, 204 Zusicherungen (inklusive 46 Whiteboard-Nachrichten, `media`-Befehle, `VC-STATE`) |
| Browser ⇄ App-Kern | `npm run build`, `cargo build --release -p vidconfer-core --bin vidconfer-headless`, dann `node native/client/interop/run-interop.mjs` | Runden `main`, `waiting`, `renew` (Voreinstellung): 57 von 57 Prüfungen; Runde `resolution` (`--rounds resolution`): 19 von 19 |
| Bildschirmfreigabe | `node native/client/interop/screen-interop.mjs --port 4863` | 38 von 38 Prüfungen (native ⇄ Browser, echter Bildschirm und echtes Fenster, Bildschirmfotos) |
| Hintergrund | `node native/client/interop/background-interop.mjs --port 4867` | 9 von 9 Prüfungen (Platzhalter beim Laden, gewählte Farbe hinter der Person, kein Rohbild vor „Nicht ersetzen“; Modell 10,0 ms je Lauf, Zusammensetzen 18 ms je Bild bei 960 × 540) |
| Whiteboard | `node native/client/interop/whiteboard-interop.mjs --port 4868` | 52 von 52 Prüfungen (Runden `main`, `late`, `hostonly`, `clear`, `gui`) |
| Gastgeber | `node native/client/interop/host-interop.mjs --port 4880` | 39 von 39 Prüfungen (Runden `login`, `host`, `remove`, `deny`, siehe unten) |
| Browser ⇄ `vidconfer.exe` | `cargo build --release -p vidconfer-app`, `node native/client/interop/gui-check.mjs --shots DIR`, `node native/client/interop/host-gui.mjs --shots DIR` | Bildschirmfotos aller Seiten (Start, Vorschau, Chat, Teilnehmer, Geräte, Verlassen, Freigabe, Whiteboard; Gastgeber: Raum anlegen, Vorschau mit Links, Warteraum, Gastgeberdialog, Gespräch mit Aktionen) |
| Kamera | `vidconfer-headless --camera-test 8 [--background blur] [--resolution 720p]` | öffnet die echte Kamera, zählt Bilder, speichert und sendet nichts |
| Bildschirm | `vidconfer-headless --screen-test 5` | nimmt den Hauptbildschirm mit Windows Graphics Capture auf, sendet nichts |

`run-interop.mjs` bringt Chromium (Playwright, echte Web-App als Gastgeber) und `vidconfer-headless`
(synthetische Quellen) in einen Raum:

- **main** (App macht das erste Angebot, ~100 s): Browser zeigt die App als verbunden mit dem Namen aus
  der Zulassung, rendert 640 × 360 mit laufendem Bild, dekodiert VP8 und Opus; die App dekodiert Kamera
  und Mikrofon des Gastgebers; Chat in beide Richtungen mit Gastgeber-Markierung; Löschung durch den
  Gastgeber kommt an; Mikrofon aus/an der App erscheint im Browser; die Stummschaltbitte des Gastgebers
  wird ausgeführt; das Zertifikat wird während des Gesprächs erneuert; keine Protokollfehler; nach dem
  Verlassen entfernt der Browser die Kachel; keine Seitenfehler, keine externen Anfragen.
- **waiting** (Browser macht das erste Angebot): Warteraum an, App wartet mehrere Zulassungsrunden ohne
  Medien, wird zugelassen, Medien und Chat laufen.
- **renew:** Der Gastgeber lehnt eine wartende App mit „Ablehnen und Link erneuern“ ab (`rotate`): die
  abgelehnte App meldet die Ablehnung, eine zweite wartende App „Der Gastgeber hat den Einladungslink
  erneuert …“, die zugelassene App bleibt verbunden und hält danach genau den neuen Link des Gastgebers.
- **resolution** (Testbild 1280 × 720): 360p kommt im Browser als 640 × 360 an, 720p als 1280 × 720 bei
  20 Bildern/s (nach dem Hochlaufen des WebRTC-Encoders, etwa 30 s), Auto startet bei zwei Teilnehmern
  mit 540p (960 × 540).

`screen-interop.mjs`: native → Browser (Testbildschirm „Testbildschirm · Windows-Test“ in 1280 × 720,
bewegt, 10 Bilder/s; nach `share-stop` verschwindet die Kachel, die Kamera bleibt), echter Bildschirm
(„Bildschirm 1“, 1920 × 1080) und echtes Fenster (eine laufende `vidconfer.exe`, 10 Bilder/s);
Browser → native (Chromiums Ersatz-Bildschirmaufnahme, dekodiert mit Bezeichnung und Namen,
1920 × 1080, nach „Beenden“ entfernt); Bildschirmfotos der Freigabe in der App.

`background-interop.mjs` prüft den Grundsatz „kein Rohbild“ gegen die echte Web-App: Die App sendet ihr
Testbild (gesättigte Farbbalken) mit einer eingezeichneten Person und ersetzt den Hintergrund durch
„Himmel“; der Browser misst das empfangene Bild alle 250 ms. Solange das Modell zurückgehalten wird
(`--model-delay 14`), kommt nur der Platzhalter an; danach der gewählte Farbton hinter der Person und
kein einziger Farbbalken; nach ausdrücklichem „Nicht ersetzen“ kommen die Balken an (die Prüfung sieht
Rohbilder also). Der Bericht der App zählt Platzhalter-, zusammengesetzte und Rohbilder.

`whiteboard-interop.mjs`: Striche in beide Richtungen an derselben Stelle, Rückgängig, später Beitritt
mit Abbild des Gastgebers, „Nur Gastgeber“ (die App verweigert lokal, der Browser ignoriert einen
ungeprüften Strich der App), Löschen durch den Gastgeber, Bildschirmfotos von `vidconfer.exe`.

`host-interop.mjs` startet vor dem Server einen kleinen Proxy, der wie die nginx-Vorlage nur
`POST /api/rooms` mit Basic Auth schützt und alles andere samt WebSockets durchreicht:

- **login:** Raum anlegen ohne bzw. mit falscher Anmeldung wird mit dem deutschen Hinweis abgewiesen.
- **host:** `vidconfer-headless --create-room … --waiting-room on` legt über die Anmeldung einen Raum an
  und tritt als Gastgeber bei; ein Browser-Gast wartet im Warteraum, wird zugelassen, sieht Video und
  Namen des Gastgebers aus dessen eigenem Zertifikat, erhält dessen Chat mit Gastgeber-Markierung; der
  Gastgeber löscht die Nachricht des Gasts für alle, schaltet ihn stumm, stellt Chat und Whiteboard auf
  „Nur Gastgeber“ (beides kommt im Browser an) und sperrt den Raum (ein zweiter Gast kommt weder hinein
  noch in den Warteraum: „Die Konferenz ist für neue Teilnehmer gesperrt.“); die App dekodiert Kamera
  und Mikrofon des Gasts.
- **remove:** ohne Warteraum kommt der Gast direkt herein; nach „Entfernen“ zeigt der Browser „Der
  Gastgeber hat deine Teilnahme beendet.“, der alte Link gilt nicht mehr.
- **deny:** ein Gast wird zugelassen, ein zweiter mit „Ablehnen und Link erneuern“ abgelehnt (der Browser
  meldet die Ablehnung, der alte Link gilt nicht mehr, der zugelassene Gast bleibt), danach „Für alle
  beenden“ („Der Gastgeber hat die Konferenz beendet.“).

Letzter Lauf (13.12.2026, `feature/client2` auf `main` 412ec19 mit Servermodus und Glas-Design der Web-App): **alle Prüfungen bestanden** – `run-interop.mjs` 57 + 19, `screen-interop.mjs` 38, `background-interop.mjs` 9, `whiteboard-interop.mjs` 52, `host-interop.mjs` 39, Gegenprüfung 204 Zusicherungen; Bildschirmfotos aller Seiten mit `gui-check.mjs` und `host-gui.mjs`.

## Grenzen und offene Punkte

- **Servermodus (SFU)** nicht unterstützt: die App lehnt solche Räume mit Hinweis ab und bietet ihn als
  Gastgeber nicht an.
- **Gastgeber:** kein `ORGANIZER_AUTH=app`; der Gastgeberzustand und unbestätigte Befehle überleben keinen
  Neustart der App (der Browser hält sie im Tab-Speicher); nach einem Neustart hilft der Gastgeberlink
  mit der signierten Zustandskopie des Servers.
- **Hintergrund:** nur CPU (tract), kein DirectML; bei sehr langsamen Rechnern sinkt die Bildrate (Auto
  stuft dann herunter). Kontur an Haaren wie im Browser nicht perfekt.
- **Bildschirmfreigabe:** keine Vorschaubilder in der Auswahl, minimierte Fenster und andere virtuelle
  Desktops werden nicht angeboten, kein Ton; bei ruhendem Bild wiederholt die App das letzte einmal je
  Sekunde. Mehrere Monitore, HDR und Skalierung über 100 % sind ungetestet.
- **Whiteboard:** echte Stift- und Toucheingabe ungeprüft; der PNG-Export speichert ohne Dialog in den
  Ordner „Downloads“; eine volle Fläche (40 000 Punkte) wird in jedem Bild neu gezeichnet.
- **Auflösung:** Auf localhost erreicht Auto 720p selten, weil die geschätzte Senderate (etwa 1 Mbit/s)
  unter der Schwelle von 1,2 Mbit/s bleibt – wie im Browser. Die Kamera wird nur neu geöffnet, wenn eine
  Wahl mehr braucht.
- **Updates:** die GitHub-Quelle wurde nicht live geprüft (lokale Update-Kette 0.1.0 → 0.1.1 schon);
  Code-Signing nur vorbereitet.
- Die Toolchain-Workarounds aus `native/p2p` (NTDDI-Konstante, `/permissive`, STL-Ersatzfunktionen) sind
  weiter nötig, solange VS 2022 < 17.14 und SDK < 26100 im Einsatz sind.
- Protokolldrift: Der Client dupliziert Teile von `packages/protocol`, `conference.ts` und `mesh.ts`. Die
  CI prüft die Protokollcrate und die Gegenprüfung (Job `native-protocol`); Änderungen am Ablauf in
  `conference.ts`/`mesh.ts` muss jemand nachziehen. Das Protokoll hat keine Versionskennung für Gäste.

## Was verifiziert ist und was nicht

Automatisch verifiziert (siehe „Prüfen“): Protokoll gegen TypeScript; Beitreten, Warteraum, Zulassung,
Besitznachweis, Erneuerung, Medien beidseitig, Chat beidseitig, Löschung, Stummschaltbitte,
Linkerneuerung, Verlassen gegen den echten Server und die echte Web-App in Chromium; Bildschirmfreigabe
in beide Richtungen; Hintergrundersatz ohne Rohbild; Whiteboard in beide Richtungen mit Regeln und
Abbild; die App als Gastgeber (Raum anlegen hinter Basic Auth, Warteraum, Zulassen, Ablehnen, Ablehnen
und Link erneuern, Entfernen, Stummschalten, Chat-Löschung, Chat- und Whiteboard-Regel, Sperren, Ende)
mit Browser-Gästen; Sendeauflösungen 360p/540p/720p; die Oberfläche über AccessKit; `vidconfer.exe`
selbst mit Bildschirmfotos (GPU-Pfad mit Direct3D 12); die echte Kamera dieses Rechners („FHD Camera“,
Media Foundation, 960 × 540) auch mit Unschärfe (8 s: 73 Bilder, davon 72 zusammengesetzt, 1 Platzhalter,
0 Rohbilder, Modell 10,6 ms, Zusammensetzen 22 ms je Bild); Bildschirmaufnahme des Hauptbildschirms;
Update-Erkennung und -Einspielung mit einem lokalen Update-Ordner; Installer: stille Installation nach
`%LOCALAPPDATA%\VidConfer`, Startmenü-Verknüpfung, Eintrag unter „Apps“ (Version 0.2.0), Start der
installierten App, Deinstallation entfernt Dateien, Verknüpfung und Eintrag.

**Nur manuell prüfbar / nicht geprüft:**

- Echtes Gespräch mit Mikrofon und Lautsprecher (Ton hören, Echounterdrückung, Gerätewechsel während
  des Gesprächs), echte Kamera im Gespräch mit einer Gegenstelle, Kamera abziehen/belegt.
- Bedienung mit Maus und Tastatur in der echten App (Klicks in Gastgeberdialog, Dateidialog für ein
  eigenes Hintergrundbild, Freigabe-Auswahl, Zeichnen) – geprüft sind dieselben Wege über AccessKit und
  den Testclient.
- TURN-Relay (kein coturn lokal), NAT/WAN, Paketverlust, Wiederverbindung nach echter
  Netzunterbrechung (Code vorhanden, Ablauf wie im Browser), `wss://` mit echtem Zertifikat (SChannel
  eingebaut, nicht gegen einen öffentlichen Server getestet), echte nginx-Basic-Auth.
- Mehr als zwei Gegenstellen gleichzeitig mit der App, Glare unter Last, andere Browser als Chromium.
- Bildschirmleser (NVDA, Sprachausgabe), Hochkontrast, Windows-Skalierung über 100 %, andere GPUs,
  Rechner ohne Direct3D 12.
- Signiertes Setup, SmartScreen-Verhalten, Installation auf einem frischen Windows.

Messwerte (Release, dieser Rechner): `vidconfer.exe` 65,6 MB (statische CRT, libwebrtc, wgpu,
eingebettetes Segmentierungsmodell, tract), `VidConfer-win-Setup.exe` 34,2 MB, Paket 26,7 MB,
Delta 0.1.0 → 0.2.0 13,2 MB.
