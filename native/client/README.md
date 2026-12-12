# VidConfer für Windows (native/client)

Ein nativer Windows-Client in Rust: **egui/eframe** für die Oberfläche, **libwebrtc** (LiveKit-Bindings
`libwebrtc` 0.5.0) für die Medien, ein **Velopack**-Installationsprogramm für die Installation pro
Benutzer. Die App tritt einer VidConfer-Konferenz über den Teilnehmerlink als Gast bei und spricht
dasselbe Protokoll wie der Browser; Server und Web-App bleiben unverändert.

Stand: erste benutzbare Version (Meilenstein 1). Der spätere Servermodus (eigene SFU auf str0m,
`native/sfu`) ist nicht Teil davon.

## Was die App kann

- **Beitreten:** Teilnehmerlink (`https://…/room/<id>#k=…&a=…&p=…`) ins Eingabefeld einfügen oder als
  Kommandozeilenargument übergeben (`vidconfer.exe <Link>`). Die App prüft den Link beim Server
  (`GET /api/rooms/<id>`), zeigt Titel und Gültigkeit, fragt Anzeigenamen und bei Bedarf das
  Konferenzpasswort ab. Gastgeberlinks werden mit Hinweis abgewiesen (die App ist Gast), unverschlüsseltes
  `http://` ist nur für `localhost` erlaubt.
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
  (Alt+M/Alt+V), Sendeprofil 960 × 540 bei 15 Bildern/s und 500 kbit/s je Gegenstelle, ab neun
  Teilnehmern die sparsamen Profile des Browsers. Die Wahl von Name und Geräten bleibt in
  `%APPDATA%\VidConfer\einstellungen.json`; Links, Passwörter und Schlüssel werden nie gespeichert.
- **Galerie:** alle Teilnehmer mit Video und Ton, Spaltenwahl wie in der Web-App, Selbstansicht
  gespiegelt, Sprecherrahmen, Großansicht, Bildschirmfreigaben anderer Teilnehmer, Verbindungsstatus.
  „Nur für mich stummschalten“ je Teilnehmer.
- **Chat** über den Datenkanal `vidconfer-control` nach SECURITY.md: Absender, Name und Rolle nur aus
  dem Zertifikat der Gegenstelle, strenge Nachrichtenform, 2000 Zeichen, Steuer- und Bidi-Zeichen
  entfernt, reiner Text, Chat-Regel „Alle/Nur Gastgeber/Aus“ beim Senden und Empfangen, 8 Nachrichten
  je 10 s senden, 16 je Absender annehmen, Entwurf bleibt erhalten, wenn niemand verbunden ist,
  signierte Löschungen (`VC-CHAT-DELETE`) prüfen und einmal weitergeben, Gastgeber-Markierung.
- **Stummschaltbitten** des Gastgebers (`VC-MUTE`) werden wie im Browser geprüft und ausgeführt; die App
  zeigt „Der Gastgeber hat dein Mikrofon stummgeschaltet.“
- **Oberfläche** auf Deutsch im Stil der Web-App, Tastaturbedienung, AccessKit-Namen für Bildschirmleser.

## Verschlüsselung

Der Browser nutzt im P2P-Modus **kein SFrame** und keine Insertable Streams (`apps/web/src` enthält keine
Encoded Transforms; SFrame existiert nur im SFU-Prototyp `native/sfu`). Medien und Datenkanäle sind
Ende-zu-Ende per **WebRTC-DTLS-SRTP** zwischen den Geräten geschützt; die DTLS-Fingerprints stehen in
der vom Sitzungsschlüssel signierten SDP, die an die vom Gastgeber zugelassenen Teilnehmer gebunden ist.
Die App macht genau dasselbe. Ein TURN-Relay sieht nur verschlüsselte Pakete. Für den späteren
SFU-Modus ist SFrame nötig; die LiveKit-Bindings bieten dafür keinen allgemeinen Frame-Transform
(Details und Aufwand: `native/p2p/PROTOTYPE.md`, Abschnitt „Encoded-Frame-Transform für SFrame“).

## Hintergrund (bewusste Lücke)

Die Web-App sendet nur das freigestellte Kamerabild. **Diese Version ersetzt den Hintergrund nicht**:
Die anderen sehen das echte Kamerabild. Die App sagt das in der Vorschau und im Gerätedialog. Die
Kamerakette ist dafür vorbereitet: Aufnahme → I420 → Skalierung auf das Sendeprofil →
`FrameProcessor` → WebRTC-Quelle und Selbstansicht (`crates/vidconfer-core/src/media.rs`). Nur die
Ausgabe des Prozessors erreicht WebRTC und Vorschau; ein Prozessor kann Bilder verwerfen, aber nie auf
das unbearbeitete Bild zurückfallen. Heute steckt dort `PassThrough`.

## Aufbau

| Ort | Inhalt |
| --- | --- |
| `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` | Workspace, direkte Abhängigkeiten mit `=x.y.z` fixiert, statische CRT, Pfad zu libwebrtc |
| `crates/vidconfer-protocol` | Rust-Portierung von `packages/protocol` (von `native/p2p` hierher verschoben; `native/p2p` nutzt sie per Pfad) |
| `crates/vidconfer-core` | Engine: Linkprüfung, Sitzung (`session.rs`), lokale Medien (`media.rs`, `camera.rs`), Videopostfächer (`video.rs`), Anzeigezustand (`view.rs`); `vidconfer-headless` für Tests |
| `crates/vidconfer-core/compat` | Ersatz für STL-Hilfsfunktionen älterer MSVC-Versionen (siehe `native/p2p/PROTOTYPE.md`, Toolchain) |
| `crates/vidconfer-app` | `vidconfer.exe`: egui-Oberfläche (`app.rs`), wgpu-Videodarstellung (`gpu_video.rs`), Icon und Versionsressource |
| `interop/` | `crosscheck.ts` (TypeScript ⇄ Rust), `run-interop.mjs` (Browser ⇄ App-Kern), `gui-check.mjs` (Browser ⇄ `vidconfer.exe` mit Bildschirmfotos) |
| `scripts/` | `fetch-libwebrtc.mjs` (Download mit SHA-256-Prüfung), `build-installer.ps1` (Velopack) |

Videodarstellung nach der Empfehlung aus `native/gui-spike`: je Videostrom dauerhafte wgpu-Texturen
für Y, U und V, YUV→RGB, Spiegelung und abgerundete Ecken im WGSL-Shader, gezeichnet per
`egui_wgpu`-Callback; Direct3D 12 als Backend, ohne DX12-Adapter die Wahl von wgpu. Ohne wgpu
(Oberflächentests) zeichnen egui-Texturen.

## Bauen

Voraussetzungen: Rust (rustup, MSVC-Ziel, ≥ 1.95), Visual Studio 2022 mit C++-Werkzeugen, Node.js ≥ 24
(Skripte, Interop), für den Installer das .NET-8-SDK. Alle Befehle **im Verzeichnis `native/client`**,
weil Cargo dort `.cargo/config.toml` liest (libwebrtc-Pfad, Compilerschalter). Build-Ausgaben gern
außerhalb von Cloud-Ordnern, z. B. `$env:CARGO_TARGET_DIR = "C:\dev\vidconfer\target-win"`.

```powershell
cd native/client
node scripts/fetch-libwebrtc.mjs          # 114 MB, SHA-256 geprüft, nach target/webrtc
cargo test                                # Protokoll, Kern, Oberfläche (egui_kittest)
cargo build --release -p vidconfer-app    # target/release/vidconfer.exe
cargo run --release -p vidconfer-app -- "<Teilnehmerlink>"
```

Optionen von `vidconfer.exe`: `--backend dx12|vulkan|gl|auto`. Diagnose-Umgebungsvariablen (nur für
automatische Prüfungen): `VIDCONFER_SYNTHETIC=1` (Testbild und Testton statt Geräten),
`VIDCONFER_JOIN_AS=Name`, `VIDCONFER_PANEL=chat|participants`, `VIDCONFER_SCREENSHOT=datei.png` mit
`VIDCONFER_SCREENSHOT_AFTER=Sekunden`.

## Installer erzeugen

```powershell
powershell -ExecutionPolicy Bypass -File native\client\scripts\build-installer.ps1 -Version 0.1.0 -Output C:\dev\vidconfer\installer
```

Ergebnis in `<Output>\Releases`: `VidConfer-win-Setup.exe` (Installationsprogramm), `VidConfer-win-Portable.zip`
und das Velopack-Paket `VidConfer-0.1.0-full.nupkg` mit `RELEASES`/`releases.win.json` für spätere Updates.
Das Setup installiert ohne Administratorrechte nach `%LOCALAPPDATA%\VidConfer`, legt einen
Startmenü-Eintrag „VidConfer“ an und trägt die App unter „Einstellungen → Apps“ zur Deinstallation ein
(`Update.exe --uninstall`). `Setup.exe --silent` installiert ohne Dialog. Velopack verweigert ein zweites Paket derselben
Version im selben `Releases`-Ordner: für einen Neubau die Version erhöhen oder den Ordner leeren. Mitgeliefert werden `LICENSE.txt`,
`NOTICE.txt` und `THIRD_PARTY_NOTICES.txt` (alle Rust-Crates mit Lizenz sowie der Lizenztext des
libwebrtc-Pakets). Velopack ist als lokales dotnet-Werkzeug fixiert (`.config/dotnet-tools.json`, vpk
1.2.161, passend zur Crate `velopack` 1.2.161); `main.rs` ruft als Erstes `VelopackApp::build().run()` für
die Installations- und Deinstallations-Hooks auf.

**Code-Signing (vorbereitet, nicht aktiv):** Ohne Signatur warnt Windows SmartScreen beim ersten Start
des Setups. Zum Signieren `-SignParams` mit signtool-Parametern übergeben, z. B.
`-SignParams '/fd sha256 /tr http://timestamp.digicert.com /td sha256 /sha1 <Zertifikats-Fingerabdruck>'`
(Zertifikat im Benutzerspeicher) – Velopack signiert dann `vidconfer.exe`, `Update.exe` und das Setup.
Alternativ `vpk pack --azureTrustedSignFile metadata.json` für Azure Trusted Signing. Updates über
Velopack (`UpdateManager`) sind nicht eingebaut; es gibt noch keinen Update-Server.

## Prüfen

| Prüfung | Befehl | Nachweis |
| --- | --- | --- |
| Rust-Tests | `cargo test` (in `native/client`) | Protokoll 24 Tests (u. a. Raumzustand mit Warteraum/Chat/Whiteboard, `rotate`, Chat-Löschung, Stummschaltbitten, Besitznachweis, ICE-Server-Regeln), Chat-Regeln, Kern 11 (Medienmeldungen, Qualitätsprofile, Linkprüfung, YUV), Oberfläche 4 + 4 (AccessKit) |
| TypeScript ⇄ Rust | `node --import tsx native/client/interop/crosscheck.ts` (im Repository-Wurzelverzeichnis) | 93 TypeScript-Token/Eingaben von Rust geprüft, 43 Rust-Token von TypeScript, 135 Zusicherungen |
| Browser ⇄ App-Kern | `npm run build`, `cargo build --release -p vidconfer-core --bin vidconfer-headless`, dann `node native/client/interop/run-interop.mjs` | Runden `main`, `waiting`, `renew` (siehe unten) |
| Browser ⇄ `vidconfer.exe` | `cargo build --release -p vidconfer-app`, `node native/client/interop/gui-check.mjs` | Browser sieht das Video der App, Bildschirmfotos `interop/artifacts/gui-*.png` |
| Kamera | `vidconfer-headless --camera-test 4` | öffnet die echte Kamera 4 s, zählt Bilder, speichert und sendet nichts |

`run-interop.mjs` startet den Node-Server dieses Repositorys (oder mit `--repo PFAD` einen anderen Stand)
auf einem freien Port 4410–4419 und bringt Chromium (Playwright, echte Web-App als Gastgeber) und
`vidconfer-headless` (synthetische Quellen) in einen Raum:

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
  erneuert …“, die zugelassene App bleibt verbunden und hält danach genau den neuen Link des Gastgebers
  (verglichen über SHA-256, der Link selbst wird nicht protokolliert).

Letzter Lauf (12.12.2026, gegen `main` 989a713 mit Besitznachweis und `rotate`): **alle 57 Prüfungen
bestanden** (main 25, waiting 15, renew 17).

## Grenzen und offene Punkte

- **Kein Hintergrundersatz** (siehe oben), **kein Whiteboard** (die App ignoriert `wb-*`-Nachrichten: App-Teilnehmer
  sehen das Whiteboard nicht und zeichnen nicht; Browser-Teilnehmer sind davon nicht betroffen), **keine eigene
  Bildschirmfreigabe**, **keine Gastgeberfunktionen** (Gastgeberlinks werden abgewiesen), keine
  automatische Auflösungsstufe („Auto“) – fest 540p mit den Raumgrenzen des Browsers.
- Updates über Velopack sind vorbereitet (Paketformat, Hooks), aber ohne Update-Quelle; Code-Signing nur
  vorbereitet.
- Die Toolchain-Workarounds aus `native/p2p` (NTDDI-Konstante, `/permissive`, STL-Ersatzfunktionen) sind
  weiter nötig, solange VS 2022 < 17.14 und SDK < 26100 im Einsatz sind.
- Protokolldrift: Der Client dupliziert Teile von `packages/protocol`, `conference.ts` und `mesh.ts`. Die
  CI prüft die Protokollcrate und die Gegenprüfung (eigener Job); Änderungen am Ablauf in
  `conference.ts`/`mesh.ts` muss jemand nachziehen. Das Protokoll hat keine Versionskennung für Gäste.

## Was verifiziert ist und was nicht

Automatisch verifiziert (siehe „Prüfen“): Protokoll gegen TypeScript; Beitreten, Warteraum, Zulassung,
Besitznachweis, Erneuerung, Medien beidseitig, Chat beidseitig, Löschung, Stummschaltbitte,
Linkerneuerung, Verlassen gegen den echten Server und die echte Web-App in Chromium; die Oberfläche
über AccessKit; `vidconfer.exe` selbst gegen den Browser mit Bildschirmfotos (GPU-Pfad mit Direct3D 12);
die echte Kamera dieses Rechners („FHD Camera“, Media Foundation, 960 × 540 gesendet); Aufzählung der
Audiogeräte über das Plattform-Audio-Modul; Installer: stille Installation nach
`%LOCALAPPDATA%\VidConfer`, Startmenü-Verknüpfung, Eintrag unter „Apps“, Start der installierten App,
Deinstallation entfernt Dateien, Verknüpfung und Eintrag.

**Nur manuell prüfbar / nicht geprüft:**

- Echtes Gespräch mit Mikrofon und Lautsprecher (Ton hören, Echounterdrückung, Gerätewechsel während
  des Gesprächs), echte Kamera im Gespräch mit einer Gegenstelle, Kamera abziehen/belegt.
- TURN-Relay (kein coturn lokal; der Weg „Über Relay“ ist nur über die Statistiklogik und Oberflächentests
  abgedeckt), NAT/WAN, Paketverlust, Wiederverbindung nach echter Netzunterbrechung (Code vorhanden,
  Ablauf wie im Browser), `wss://` mit echtem Zertifikat (SChannel eingebaut, nicht gegen einen
  öffentlichen Server getestet).
- Mehr als eine Gegenstelle gleichzeitig mit der App (Mesh-Logik ist für 30 ausgelegt), Passwort-Räume,
  Glare unter Last, andere Browser als Chromium.
- Bildschirmleser (NVDA, Sprachausgabe), Hochkontrast, Windows-Skalierung über 100 %, andere GPUs,
  Rechner ohne Direct3D 12.
- Signiertes Setup, SmartScreen-Verhalten, Installation auf einem frischen Windows ohne Visual-Studio-Laufzeit
  (die App ist statisch gegen die CRT gelinkt und braucht keine weiteren Laufzeitbibliotheken).

Messwerte (Release, dieser Rechner): `vidconfer.exe` 38,4 MB (statische CRT, libwebrtc, wgpu),
`VidConfer-win-Setup.exe` 25,4 MB, Paket 17,9 MB.
