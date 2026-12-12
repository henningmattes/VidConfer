# Prototyp: nativer Rust-P2P-Client (libwebrtc)

Stand: 12.12.2026, Branch `proto/rust-p2p-client`. Ziel war der Nachweis, dass ein
kopfloser Rust-Client ohne WebView als Gast über den bestehenden Vermittlungsdienst und das
bestehende Protokoll einem echten VidConfer-Raum beitritt und Audio/Video mit dem
Browser-Gastgeber austauscht.

**Ergebnis: erreicht.** Im automatisierten Lauf tritt `vidconfer-p2p-probe` einem vom
Browser angelegten Raum bei, wird vom Gastgeber zugelassen, weist seinen Sitzungsschlüssel
per signiertem `hello` nach und tauscht in beiden Rollen (Rust macht das erste Angebot /
Browser macht das erste Angebot) Video und Audio in beide Richtungen aus. 30 von 30 Prüfungen
bestanden. Der Browser zeigt den Rust-Teilnehmer als „verbunden“ mit Schild-Symbol,
laufendem 320×180-Testbild und eingeschaltetem Mikrofon an.

## Aufbau

Hinweis: Die Protokollcrate `vidconfer-protocol` und `interop/crosscheck.ts` liegen seit dem
nativen Windows-Client unter `native/client` (`crates/vidconfer-protocol`,
`interop/crosscheck.ts`) und werden von diesem Prototyp per Pfad eingebunden. Die Pfade in
der folgenden Tabelle und unter „Ausführen“ beschreiben den Stand des Prototyps.

| Ort | Inhalt |
| --- | --- |
| `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml` | eigener Workspace, alle direkten Abhängigkeiten mit `=x.y.z` fixiert |
| `crates/vidconfer-protocol` | Rust-Portierung von `packages/protocol` (Gastseite plus Gastgeberfunktionen für Gegenprüfungen) |
| `crates/vidconfer-p2p-probe` | CLI: Relay, Zulassung, Mesh-Logik, Testbild/Testton, Bericht |
| `crates/vidconfer-p2p-probe/compat/msvc_stl_compat.cpp` | Ersatz für fehlende STL-Hilfsfunktionen älterer MSVC-Versionen (siehe Toolchain) |
| `interop/crosscheck.ts` | Gegenprüfung TypeScript ⇄ Rust für alle Token-Arten |
| `interop/run-interop.mjs` | automatischer Browser-Interop-Lauf mit Playwright |
| `scripts/fetch-libwebrtc.mjs` | lädt das vorgebaute libwebrtc und prüft SHA-256 |

### vidconfer-protocol

Portiert sind `parseInvite`/`inviteUrl` (Geheimnisse im Fragment), `createIdentity`
(ES256/P-256, UUID v4 für Peer und Sitzung), `cleanName`, `invitationProof` (HS256 mit dem
Einladungsgeheimnis), `verifyAdmission`/`verifyRenewableAdmission`, `signSignal`/
`verifySignal`, `signRenewal`/`verifyRenewal`, `verifyAdmin`, `secretHash` sowie für die
Gegenprüfung `verifyInvitationProof`, `issueAdmission` und `signAdmin`. JWS wird ohne
JOSE-Bibliothek erzeugt und geprüft, mit denselben Regeln wie jose `jwtVerify` (Algorithmus,
`typ`, `iss`, `aud`, Pflicht-Claims, `nbf`/`exp`/`maxTokenAge`, 3 s Toleranz) plus den
Zusatzprüfungen aus `crypto.ts` (keine `jku`/`x5u`/`jwk`/`crit`, `jti` als UUID,
Lebensdauergrenzen). JavaScript-Semantik, auf die der TypeScript-Code baut (Truthiness,
`Number.isSafeInteger`, UTF‑16-Längen, `trim()`, Multiline-Regex für den Fingerprint), ist in
`js.rs` nachgebildet. ECDSA-Signaturen mit „hohem S“ (WebCrypto normalisiert nicht) werden
akzeptiert und auch erzeugt.

Bewusste Abweichungen: Felder, die TypeScript mit `String(x)` umwandelt (`peer`, `session`,
`target`), müssen in Rust echte Strings sein (strenger). Ein Name, dessen 60-UTF‑16-Grenze
ein Surrogatpaar teilt, wird in Rust vor dem Paar abgeschnitten (JS behält ein einzelnes
Surrogat, das Rust-Strings nicht darstellen können).

### vidconfer-p2p-probe

Ein Task besitzt den gesamten Zustand; WebRTC-Rückrufe leiten nur Ereignisse in einen Kanal.
Dadurch werden Signale wie in den Promise-Warteschlangen von `mesh.ts` streng in
Eingangsreihenfolge geprüft und angewendet. Umgesetzt aus `conference.ts`/`mesh.ts`:

- WebSocket zu `/api/rooms/<id>/socket` mit `Origin`-Header, `auth`, `hello`,
  `admit` (alle 5 s bis zur Zulassung), `certificate` prüfen (Peer, Sitzung, Schlüssel, Rolle),
  `ready`, `peer`, `signal`, `host-available`, `left`, `admin`, `ended`, `error`;
  Erneuerung (`renew`) alle 90 s; Wiederverbindung mit `resume`-Besitznachweis.
- Raumzustand: Versionsprüfung, Sperrlisten, Ende/Entfernung, Gastgeberbefehle über
  Relay und Datenkanal (inklusive neuem Einladungsgeheimnis nach Hash-Vergleich).
- Mesh: signiertes `hello` vor jeder PeerConnection, Sequenznummern gegen Wiederholung,
  deterministischer erster Anbieter (kleinere Peer-ID), Perfect Negotiation (kleinere ID
  ignoriert kollidierende Angebote, größere rollt zurück), gepufferte ICE-Kandidaten,
  Verwerfen von Kandidaten veralteter ICE-Generationen (ufrag), ICE-Neustart nach Fehler.
- Datenkanal `vidconfer-control` (von der kleineren ID angelegt): `media` beim Öffnen,
  Auswertung von `media`, `admin`, `leave`; beim Verlassen `leave`.
- Medien: `NativeVideoSource` mit bewegtem Farbbalken-Testbild, Bildzähler und wanderndem
  Quadrat (Standard 320×180, 8 Bilder/s), `NativeAudioSource` mit 440-Hz-Ton (48 kHz mono);
  beide mit eigenen MediaStream-IDs, die in Signalen und `media` angekündigt werden.
  Sendeparameter wie `quality()`: Video max. 300 kbit/s und 8 Bilder/s, Audio 40 kbit/s.
- Empfang: dekodierte Videobilder (Anzahl, Auflösung, Zahl unterschiedlicher Bilder per
  Luma-Hash) und Audio-Rahmen (Anzahl, Energie) je Spur; RTP-Statistik am Ende.
- `--role offerer|answerer` setzt den ersten Block der zufälligen Peer-UUID auf
  `00000000`/`ffffffff` (weiterhin gültige v4-UUID) und erzwingt so die Rolle beim ersten
  Angebot.

Nicht portiert: Gastgeberrolle, Bildschirmfreigabe, adaptive Qualitätsprofile nach
Teilnehmer-/Mikrofonzahl, echte Kamera/Mikrofon/Wiedergabe, Statistik-UI.

## Ausführen

Voraussetzungen: Rust (rustup, MSVC-Ziel), Visual Studio 2022 mit C++-Werkzeugen, Node.js 24+,
für den Interop-Lauf `npm ci --ignore-scripts` im Repository und Playwright-Chromium.

```powershell
cd native/p2p
node scripts/fetch-libwebrtc.mjs                 # 114 MB, SHA-256 geprüft, nach target/webrtc
cargo test -p vidconfer-protocol                  # 14 Rust-Tests
cargo build --release -p vidconfer-p2p-probe
cargo test -p vidconfer-p2p-probe                 # Tests der STL-Ersatzfunktionen
cd ../..
node --import tsx native/p2p/interop/crosscheck.ts   # TS ⇄ Rust
node native/p2p/interop/run-interop.mjs              # Browser ⇄ Rust, Port 4411
```

`run-interop.mjs` baut die App bei Bedarf (`npm ci --ignore-scripts`, `npm run build`),
startet `dist/server/apps/server/index.js` mit `PORT=4411`, `ALLOWED_ORIGIN=http://localhost:4411`
und `DATA_DIR=native/p2p/interop/server-data`, verweigert einen bereits belegten Port und
beendet den eigenen Server immer. Optionen: `--roles offerer,answerer`, `--duration 20`,
`--port 4410…4419`, `--probe PFAD`, `--headed`. Ergebnisse, Probe-Logs und Screenshots landen
in `interop/artifacts/` (ignoriert).

Manuell gegen eine laufende Instanz (Link geheim halten, nicht als Argument übergeben):

```powershell
Get-Content einladung.txt | target\release\vidconfer-p2p-probe.exe --invite-stdin --name "Rust" --duration 60
```

Das Probe gibt am Ende einen JSON-Bericht aus (Zeitleiste, gesendete/empfangene Rahmen,
RTP-Statistik, CPU, Speicher, Fehler). Einladungslinks, SDP und ICE-Adressen werden nicht
protokolliert.

## Nachweise

`interop/crosscheck.ts` (Ausgabe des letzten Laufs):
`{"ok":true,"tsTokensCheckedByRust":61,"rustTokensCheckedByTs":37,"assertions":95,"highS":{"typescript":18,"rust":17,"of":32}}`.
Rust lehnt dabei unter anderem ab: falsches/rotiertes Einladungsgeheimnis, fremder Raum,
fremder Gastgeberschlüssel, HS256-gefälschte Zulassung, abgelaufene und zukünftige
Zulassung, veränderte Signatur oder Nutzlast, Signal von falschem Absender, falsche
Empfänger-/Sitzungs-/Raumbindung, veränderte SDP und ICE, fehlender Fingerprint,
`hello` plus Beschreibung, Sequenz 0, sieben Streams, Zulassung als Gastgeberbefehl.
Die von Rust erzeugten Einladungslinks sind Byte für Byte identisch mit `inviteUrl`.

`interop/run-interop.mjs` (Lauf mit Release-Probe, 30 s je Rolle): 30/30 bestanden, je Rolle:
Gastlink ohne Gastgeberrechte; Rust-Teilnehmer im Browser `data-status="connected"` (330 ms
bzw. 65 ms nach Probe-Start); Name aus der Gastgeber-signierten Zulassung; Browser zeigt
320×180, `currentTime` und `totalVideoFrames` steigen, Pixel ändern sich; `media`-Nachricht
setzt Kamera an und Mikrofon an; Browser-`inbound-rtp` VP8 mit 8 Bilder/s und Opus mit
Pegel 0,092; Probe dekodiert 484 bzw. 434 Gastgeberbilder (640×360, alle unterschiedlich) und
rund 3 200 Audio-Rahmen à 10 ms mit Signal; keine Protokollfehler; nach `leave` entfernt der
Browser die Kachel; keine Seitenfehler, keine externen Anfragen. Als Gastgeberkamera dient
das gemeinfreie Testfoto aus `tests/fixtures`, horizontal bewegt, damit die lokale
Freistellung eine Person behält (Chromiums eigene Testkamera wird vollständig ersetzt und ist
danach nahezu standbildhaft).

Zeitleiste im Probe (ab Prozessstart, Offerer/Answerer): Relay offen 5/4 ms, zugelassen
7/6 ms, `hello` geprüft 10/8 ms, PeerConnection verbunden 96/25 ms, Datenkanal offen
97/26 ms, erstes Gastgeberbild 352/355 ms.

## Messwerte

Rechner: Intel Core i7-13700KF (24 logische Kerne), Windows 11, MSVC 14.39, Rust 1.100.1.

| Messung | Wert |
| --- | --- |
| Download libwebrtc (`webrtc-win-x64-release.zip`, Tag `webrtc-a6e4448`) | 114 386 732 Byte, SHA-256 `464c2aff2ff84f78e08c205a21cff82ef093a2532cf0bd800bb34347a0f0360c` |
| entpackt (`target/webrtc`) | 449 MB, davon `webrtc.lib` 89 MB |
| URL | https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-win-x64-release.zip |
| Release-Build ohne Zielordner (libwebrtc und Crates bereits geladen) | 45 s |
| Debug-Build ohne Zielordner | 79 s (Debug-Binary 27 MB) |
| Release-Binary `vidconfer-p2p-probe.exe` | 22 759 424 Byte (21,7 MiB), statische CRT, keine DLL-Abhängigkeiten außer Windows; PDB getrennt 44 MB |
| CPU des Probes im Gespräch (30 s, 1 Gegenstelle, sendet 320×180@8 VP8 + Opus, empfängt 640×360@~16 VP8 + Opus) | 4,7 % bzw. 10,3 % eines Kerns (≈ 0,2–0,4 % des Rechners) |
| Spitzen-Arbeitsspeicher des Probes | 40 MB bzw. 30 MB |
| Plattenbedarf `native/p2p` nach den Läufen | 3,3 GB: `target/debug` 1,5 GB, `target/release` 1,4 GB, entpacktes libwebrtc 0,43 GB (ZIP nach dem Entpacken gelöscht); dazu im Repository `node_modules` 0,28 GB und Build-Ausgaben 0,06 GB |

## Toolchain-Befunde

Das vorgebaute libwebrtc von LiveKit setzt eine neuere Windows-Toolchain voraus als auf dem
Testrechner installiert (VS 2022 17.9 / MSVC 14.39, Windows SDK 10.0.22621). Ohne
Systeminstallation wurde das mit drei Maßnahmen gelöst (`.cargo/config.toml`, `build.rs`):

1. `webrtc.ninja` definiert `NTDDI_VERSION=NTDDI_WIN11_GE`, das erst SDK 10.0.26100 kennt.
   Mit SDK 22621 ist die Konstante 0 und `winbase.h` scheitert (`FILE_INFO_BY_HANDLE_CLASS`).
   Abhilfe: `/DNTDDI_WIN11_GE=0x0A00000C`.
2. MSVC 14.39 lehnt den von cxx erzeugten Code in `candidate.rs.cc` im Strict-Modus ab
   (`C2039 'value'`). Abhilfe: `/permissive`. cxx ist zusätzlich auf 1.0.198 fixiert, die
   Version aus LiveKits Lockfile.
3. `webrtc.lib` ist gegen die STL von VS 17.14 gebaut und referenziert 13 vektorisierte
   Hilfsfunktionen (`__std_search_1`, `__std_remove_8`, `__std_min_element_f` …), die die
   statische C++-Laufzeit von 14.39 nicht enthält. `compat/msvc_stl_compat.cpp` liefert
   skalare Ersatzfunktionen mit den Signaturen aus microsoft/STL `vs-2022-17.14`, nur per
   `/ALTERNATENAME` (bei neuer Toolchain gewinnt die echte Implementierung). Eigene Tests
   prüfen die Semantik.

Außerdem nötig: statische CRT (`+crt-static`), weil libwebrtc mit `/MT` gebaut ist. Auf
einem Build-Rechner mit VS 2022 ≥ 17.14 und SDK 26100 sollten 1 und 3 entfallen; das ist
nicht geprüft.

## Encoded-Frame-Transform für SFrame

**`libwebrtc` 0.5.0 bietet keinen generischen Encoded-Frame-Transform.** Öffentlich sind nur
LiveKits `FrameCryptor` (AES-GCM/AES-CBC in LiveKits eigenem Rahmenformat mit
`KeyProvider`, kein RFC 9605) und der `PacketTrailer` für Zeitstempel/Metadaten. `RtpSender`
und `RtpReceiver` in webrtc-sys tragen ausdrücklich das TODO „FrameTransformer &
FrameEncryptor interface“.

Intern zeigt webrtc-sys aber bereits das Muster: `PacketTrailerTransformer` und
`ChainedFrameTransformer` implementieren `webrtc::FrameTransformerInterface` in C++ und
hängen sich mit `SetEncoderToPacketizerFrameTransformer`/
`SetDepacketizerToDecoderFrameTransformer` an Sender und Empfänger. Das vorgebaute libwebrtc
enthält `api/frame_transformer_interface.h` und `RtpSenderInterface::SetFrameTransformer`;
**libwebrtc selbst muss für einen generischen Transform nicht neu gebaut werden**, nur
webrtc-sys/libwebrtc (Rust) gepatcht.

Schätzung für einen Patch an webrtc-sys 0.4.0 + libwebrtc 0.5.0 (Fork per
`[patch.crates-io]` oder Upstream-PR):

| Teil | Umfang |
| --- | --- |
| C++: `RustFrameTransformer : FrameTransformerInterface` (Transform, Sink-Callbacks je SSRC, Mutex), Anbindung an Sender/Empfänger, Verkettung mit FrameCryptor/PacketTrailer | 250–350 Zeilen |
| cxx-Bridge: Rust-Callback-Typ, Rahmen-Metadaten (SSRC, RTP-Zeitstempel, Payload-Typ, Keyframe, Richtung, MIME) | 80–120 Zeilen |
| sicheres Rust-API in `libwebrtc` (`trait EncodedFrameTransformer`, `RtpSender/RtpReceiver::set_frame_transformer`) | 150–250 Zeilen |
| Tests (Loopback mit XOR-/SFrame-Transform) | 100–200 Zeilen |
| **gesamt** | **ca. 600–900 Zeilen, 3–5 Personentage inkl. Tests**, plus Pflege des Forks bei jedem libwebrtc-Update |

Größenordnung zum Vergleich: `packet_trailer.h/.cpp/.rs` in webrtc-sys haben zusammen
1 236 Zeilen, der Rust-Wrapper 280 Zeilen.

Plan B **`shiguredo_webrtc` 0.160.0 (libwebrtc M160) bietet genau das**: `FrameTransformer::new_with_handler`
mit `trait FrameTransformerHandler { fn transform(&self, frame: TransformableFrame) -> Option<TransformableFrame> }`,
`data()`/`set_data()`, SSRC, Payload-Typ, RTP-Zeitstempel, Richtung, MIME-Typ, bei Video
Keyframe-Flag und Metadaten, sowie `RtpSender/RtpReceiver::set_frame_transformer`. Standardmäßig
werden ein vorgebautes `webrtc_c.lib` und fertige Bindings geladen (SHA-256 geprüft), ohne
CMake/libclang. Nur aus dem Quelltext des Crates geprüft, nicht gebaut: Ob dasselbe
STL-Versionsproblem auftritt, ist offen.

Unabhängig vom Stack: SFrame pro Rahmen verschlüsselt die Nutzlast vor dem Paketierer. Für
VP8/VP9 geht das, weil deren Paketierer die Nutzlast nicht auswerten; H.264 und AV1 parsen
NAL-Einheiten bzw. OBUs und brauchen generische Paketierung (RTP-Payload-Format für SFrame,
draft-ietf-avtcore-rtp-sframe) oder unverschlüsselte Kopfbytes. Der Prototyp verwendet VP8.

## Offene Risiken

- **Toolchain-Kopplung:** LiveKits Binärpaket folgt der jeweils neuesten VS/SDK-Version;
  ältere Toolchains brauchen die obigen Workarounds. Für Releases einen definierten
  Build-Rechner (VS ≥ 17.14, SDK 26100) festlegen.
- **Vertrauenskette:** webrtc-sys lädt ohne Prüfsumme; hier ersetzt durch eigenes Skript mit
  SHA-256. Das Binärpaket selbst (114 MB, Chromium-Toolchain) ist nicht reproduzierbar
  nachgebaut. Lizenzinventar für libwebrtc/LiveKit (`LICENSE.md` im Paket) fehlt noch.
- **SFrame:** erfordert eigenen Patch (oben) oder Wechsel zu shiguredo_webrtc; H.264/AV1
  zusätzlich Paketierungsfrage.
- **API-Stabilität:** libwebrtc 0.5.x ist jung (Felder `#[non_exhaustive]`, häufige
  Änderungen); webrtc-sys 0.4 bündelt LiveKit-Spezifika (ADM-Proxy, Trailer).
- **Protokolldrift:** Der Client dupliziert `packages/protocol` und Teile von
  `conference.ts`/`mesh.ts`. `crosscheck.ts` sollte in CI laufen, sonst laufen Browser und
  nativer Client auseinander. Das Protokoll hat keine Versionskennung.
- **Netz:** Nur lokal per Host-Kandidaten getestet; kein STUN-, NAT-, WAN- oder
  Paketverlusttest, kein TURN (bewusst nicht vorgesehen).
- **Skalierung:** nur eine Gegenstelle. Die Mesh-Logik ist für mehrere Teilnehmer
  geschrieben, aber nicht mit mehreren Browsern getestet.

## Nicht verifiziert

Mehrere gleichzeitige Teilnehmer; Wiederverbindung des Relays während eines Gesprächs,
Zertifikatserneuerung nach 300 s, Sperren/Entfernen/Beenden durch den Gastgeber und
Einladungsrotation (Code vorhanden, nicht im Lauf ausgelöst); Glare (gleichzeitige Angebote)
und ICE-Neustart; Passwort-Räume; `wss://` mit echtem TLS (native-tls/SChannel eingebaut,
nicht getestet); echte Geräte (Kamera, Mikrofon, Wiedergabe); Hardware-Codecs; andere
Browser als Chromium; Betrieb mit neuer Toolchain ohne Workarounds; shiguredo_webrtc nicht
gebaut.

## Beobachtungen am bestehenden Code (nicht geändert)

- `npm run build` schreibt `THIRD_PARTY_NOTICES.txt` und `licenses/dependencies.json` unter
  Windows mit LF neu; bei `core.autocrlf=true` sind beide danach als geändert markiert, ohne
  inhaltliche Änderung.
- `crypto.ts` prüft `peer`, `session`, `role`, `action` und `target` mit
  `UUID.test(String(x))` bzw. `includes(String(x))`. Damit gelten auch Nicht-Strings wie
  `["<uuid>"]` als gültig, und spätere strikte Vergleiche (`admission.peer !== id`) sehen
  einen anderen Typ. Ausnutzbar nur mit Gastgeberschlüssel bzw. Einladungsgeheimnis, daher
  gering; strengere Typprüfung wäre sauberer.
