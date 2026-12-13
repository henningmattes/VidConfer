# Prototyp: eigene SFU auf str0m mit SFrame-Ende-zu-Ende-Verschlüsselung

> **Stand Dezember 2026, Branch `feature/sfu`:** Der Prototyp ist zum optionalen Servermodus geworden. Die öffentliche Prototyp-Signalisierung, die Testseite (`web/`) und ihre Playwright-Tests gibt es nicht mehr; die SFU wird nur noch vom Vermittlungsdienst über eine lokale Steuerschnittstelle angesprochen, und die Schlüsselverteilung durch den Gastgeber ist umgesetzt. Den aktuellen Aufbau beschreiben `docs/ARCHITECTURE.md` (Abschnitt „Servermodus (SFU)“) und `SECURITY.md`, den Betrieb `deploy/nginx-systemd/README.md`. Die Optionen unter „Ausführen“ und die Messungen unten beziehen sich auf den Prototyp; die SFrame-Gegenprüfung mit der Crate läuft jetzt als `node --import tsx --test native/sfu/interop/sframe-interop.test.ts`. Von den offenen Risiken sind 3 (Schlüsselbilder nach Schlüsselwechsel, teilweise), 5 (sichtbare Metadaten, dokumentiert), 6 (KID-Zuordnung und Wiedereinspielung) und 8 (Signalisierung, Authentifizierung) bearbeitet; 1, 2, 4 und 7 bleiben offen.

Stand: Dezember 2026, Branch `proto/str0m-sfu`. Ziel war der Nachweis, dass eine minimale SFU in Rust auf
[str0m](https://github.com/algesten/str0m) Audio und Video mit Simulcast zwischen mehreren Browsern weiterleiten kann
und dabei ausschließlich Chiffretext sieht. Schlüsselverteilung (Gastgeber verpackt einen Epochenschlüssel je
Teilnehmer mit HPKE) ist nicht Teil des Prototyps: Es gibt einen festen Testschlüssel und für den Negativtest einen
zweiten, falschen Schlüssel.

## Ergebnis

- **Funktioniert.** Drei Browserkontexte sehen je zwei fortlaufende Fremdvideos und empfangen Audio mit Signalenergie;
  alle Frames laufen SFrame-verschlüsselt durch die SFU. Simulcast: Abonnenten erhalten standardmäßig die kleine Ebene
  (320×180) und auf Anfrage die große (640×360); der Wechsel erfolgt am nächsten Schlüsselbild.
- **Falscher Schlüssel:** Der Teilnehmer empfängt Pakete, entschlüsselt aber kein einziges Frame (0 dekodierte Bilder,
  Audioenergie 0), und niemand entschlüsselt seine Medien.
- **Nachweis „nur Chiffretext“:** Die von der SFU gesehenen Frames tragen nach dem Klartextpräfix einen gültigen
  SFrame-Header mit der KID des Senders; der Rest ist statistisch zufällig (Entropie 7,99 bit/Byte, χ² ≈ 255).
  Außerhalb der SFU mit der unabhängigen Rust-Crate `sframe` entschlüsselt ergeben die Stichproben **exakt** die
  Frames, die der sendende Browser kodiert hat (SHA-256-Vergleich je CTR); kein 8-Byte-Fenster des Klartexts kommt in
  den SFU-Daten vor; mit falschem Schlüssel entschlüsselt keine Stichprobe; kein (KID, CTR)-Paar (also keine
  AES-GCM-Nonce) wiederholt sich. Ein Kontrolllauf ohne E2EE zeigt, dass dieselbe Prüfung Klartext erkennt
  (152/152 Stichproben gleich dem Senderklartext, χ² 7 000–18 000).
- **Last:** 3 Teilnehmer 2 %, 10 Teilnehmer 19 %, 20 Teilnehmer 65 % eines CPU-Kerns (alle Mikrofone offen);
  20 Teilnehmer mit 3 offenen Mikrofonen 26 %; 30 Teilnehmer mit 3 offenen Mikrofonen 71 % bei voll ausgelastetem
  Testrechner. Speicher 11 MB (3), 30 MB (10), 86 MB (20), 133 MB (30). Details unten.

## Aufbau

```
native/sfu/
  Cargo.toml, Cargo.lock      eigener Cargo-Workspace, alle Versionen exakt (=x.y.z) fixiert
  crates/vidconfer-sfu/       die SFU (Binary)
    src/main.rs               Konfiguration, Start von Medien- und Signalisierungsthread
    src/sfu.rs                Medienschleife: str0m-Rtc je Client, Weiterleitung, Simulcast, Keyframes
    src/signal.rs             kleiner HTTP-Server: /ws (Signalisierung), Testseite, /debug/*
    src/inspect.rs            nur Test (--inspect): was die SFU von jedem Frame sehen kann
  crates/sframe-check/        Testwerkzeug auf der Crate `sframe` 2.1.0 (RFC 9605), nicht Teil der SFU
  web/                        Testseite in reinem JavaScript (mit tsc --checkJs geprüft)
    app.js                    eine RTCPeerConnection zur SFU, Senden/Empfangen, Testschnittstelle window.vc
    e2ee-worker.js            RTCRtpScriptTransform-Worker: SFrame verschlüsseln/entschlüsseln
    sframe.js                 SFrame AES_128_GCM_SHA256_128 auf WebCrypto
  tests/                      Playwright-Tests mit eigener Konfiguration (playwright.config.ts)
```

```
 Browser A                               SFU (kein Schlüssel)                      Browser B
 Kamera ─► VP8-Encoder (l, h) ─► Worker:                    ┌──────────────┐
 Mikrofon ─► Opus-Encoder ─────► SFrame-Encrypt ─► RTP ───► │ UDP 4421     │ ──► RTP ─► Worker: SFrame-Decrypt
                                 (KID_A, CTR)    DTLS-SRTP  │ str0m je     │  DTLS-SRTP  ─► VP8/Opus-Decoder
                                                            │ Teilnehmer   │
 WebSocket (SDP, Ebenenwahl) ─────────────────────────────► │ TCP 4422     │
                                                            └──────────────┘
```

## Entwurf

### SFU

- **str0m 0.26.0**, Sans-IO. Ein Medienthread besitzt den einzigen UDP-Socket (4421) und alle `Rtc`-Instanzen; die
  Struktur folgt dem `chat`-Beispiel von str0m. Eingehende Datagramme werden über `Rtc::accepts` dem Client
  zugeordnet. Es wird nur der Client gepollt, der Eingaben, Ausgaben oder einen fälligen Timer hat.
- Kryptobackend `aws-lc-rs` (Standard von str0m). `dimpl`, die DTLS-Implementierung von str0m, baut aws-lc ohnehin
  für die Zertifikatserzeugung; ein reines Rust-Backend hätte die C-Abhängigkeit nicht entfernt.
- Codecs auf Opus und VP8 beschränkt. Jeder Client öffnet **eine** PeerConnection: Das Erstangebot des Browsers
  enthält Mikrofon (sendonly) und Kamera (sendonly, Simulcast `l` = halbe, `h` = volle Auflösung). Fremde Spuren fügt
  die SFU per Neuverhandlung hinzu (SFU-Angebot über WebSocket, `msid`-Stream-ID `p<Teilnehmer>`), verlässt jemand
  den Raum, deaktiviert sie die m-Zeilen.
- **Frame-Modus** (nicht RTP-Modus): str0m setzt die RTP-Nutzlast zu Frames zusammen und paketiert sie für jeden
  Abonnenten neu. Die SFU behandelt die Frames als undurchsichtige Bytes. Dadurch sind Simulcast-Umschaltung, eigene
  Sequenznummern je Ausgangsstrom, NACK/RTX und TWCC-Rückmeldung (Bandbreitenschätzung im Browser) ohne eigene
  Paketumschreibung vorhanden. Preis: Depaketierung/Paketierung kosten CPU (siehe Messungen).
- **Simulcast:** Standard ist `l`. Auf `{"type":"layer","publisher":N,"rid":"h"}` fordert die SFU beim Sender
  ein Schlüsselbild der Zielebene an (FIR) und leitet die alte Ebene weiter, bis dieses eintrifft. Erst dann wird
  umgeschaltet; RTP-Zeitstempel werden dabei fortlaufend umgerechnet (die Ebenen haben unabhängige Zeitbasen).
  Schlüsselbilder erkennt die SFU am VP8-Frame-Tag im Klartextpräfix.
- **Schlüsselbildanfragen** (PLI/FIR) der Empfänger gehen an den Sender, und zwar für die Ebene, die der Empfänger
  gerade bekommt; je Sender-Strom höchstens alle 300 ms. Neue Abonnenten starten erst mit einem Schlüsselbild.
- Prototyp-Signalisierung: Thread je Verbindung, Origin-Prüfung, Größengrenzen, max. 32 Teilnehmer je Raum,
  **keine Authentifizierung** (siehe Integration).

### Ende-zu-Ende-Verschlüsselung (SFrame, RFC 9605)

- Chiffre-Suite **AES_128_GCM_SHA256_128** (0x0004). Schlüsselplan nach RFC 9605 Abschnitt 4.4.2:
  `secret = HKDF-Extract("", base_key)`, `key = HKDF-Expand(secret, "SFrame 1.0 Secret key " ‖ KID ‖ suite, 16)`,
  `salt = HKDF-Expand(secret, "SFrame 1.0 Secret salt " ‖ KID ‖ suite, 12)`, Nonce = Salt XOR CTR.
- Frame-Format (identisch zur View-API der `sframe`-Crate):
  `| Metadaten (Klartext, authentisiert) | SFrame-Header (KID, CTR) | Chiffretext | 16-Byte-Tag |`,
  AAD = Header ‖ Metadaten.
- **VP8:** Die Metadaten sind das kleine Klartextpräfix, das die SFU und der empfangende Paketierer brauchen:
  10 Byte bei Schlüsselbildern (Frame-Tag, Startcode, Größe), 3 Byte (Frame-Tag) sonst. Es ist authentisiert;
  Manipulationen lassen die Entschlüsselung scheitern (getestet).
- **Opus** wird vollständig verschlüsselt (kein Präfix).
- **Jede Simulcast-Ebene getrennt:** Jedes kodierte Frame jeder Ebene ist ein eigenes SFrame-Frame mit eigenem CTR.
  Alle Ströme eines Senders (Audio, `l`, `h`) teilen einen Zähler im Worker, jeder Teilnehmer hat eine eigene KID;
  damit ist (KID, CTR) und damit die Nonce eindeutig (von der SFU-Inspektion geprüft).
- Empfänger leiten Schlüssel je KID ab und **verwerfen** jedes Frame, dessen Tag nicht stimmt. Chiffretext oder
  nicht authentisierte Daten erreichen nie den Decoder. Ohne Schlüssel sendet der Worker nichts (kein Klartext-Fallback).
- Der Testschlüssel steht im URL-**Fragment** (`#key=…`) und erreicht den Server nie.

**Warum WebCrypto und nicht die `sframe`-Crate als WASM:** WebCrypto-AES-GCM läuft nativ und hardwarebeschleunigt,
Schlüssel bleiben nicht extrahierbare `CryptoKey`s, es braucht kein WASM-Bundle, kein `wasm-unsafe-eval` in einer
späteren CSP und kein zusätzliches Rust-Ziel (`wasm32`) in der Werkzeugkette. Der Code ist klein (ca. 200 Zeilen).
Das Risiko einer Eigenimplementierung wird durch den Abgleich mit der unabhängigen Crate abgefangen:
`sframe-check vectors` erzeugt Vektoren (KID/CTR von 0 bis 2⁶⁴−1, mit und ohne Präfix), die `web/sframe.js`
**byteweise** reproduziert, und die Crate entschlüsselt Frames von `web/sframe.js`; falscher Schlüssel und
manipuliertes Präfix werden abgewiesen. Die Crate selbst prüft sich gegen die RFC-Testvektoren.

## Ausführen

Voraussetzungen: Rust (rustup), Node.js 24+, im Repository `npm ci --ignore-scripts` (liefert Playwright 1.65 und
TypeScript), Chromium von Playwright im Benutzer-Cache.

```sh
cd native/sfu
cargo build --release
./target/release/vidconfer-sfu            # UDP 127.0.0.1:4421, HTTP 127.0.0.1:4422
# Optionen: --media IP:PORT  --public-ip IP  --http IP:PORT  --web-dir DIR  --allowed-origin URL
#           --debug (/debug/stats)  --inspect (zusätzlich /debug/inspect, nur für Tests)
```

Im Browser: `http://127.0.0.1:4422/?room=demo&name=anna#key=000102030405060708090a0b0c0d0e0f` (zweiter Tab mit
anderem Namen). Firefox nimmt 127.0.0.1 als Kandidat nicht an; dann `--media <LAN-IP>:4421` verwenden.

Tests (aus dem Repository-Wurzelverzeichnis; die Konfiguration baut die Release-Binaries und startet die SFU auf
4421/4422 selbst, ein fremder Dienst auf diesen Ports wird nie wiederverwendet):

```sh
cargo test --manifest-path native/sfu/Cargo.toml          # Rust-Einheitstests (5)
npx tsc -p native/sfu/web/tsconfig.json && npx tsc -p native/sfu/web/tsconfig.worker.json
npx playwright test -c native/sfu/playwright.config.ts    # 7 Tests (+ übersprungene Messung), ca. 45 s
# Messung (opt-in), PowerShell-Beispiel:
$env:SFU_MEASURE='1'; $env:SFU_ARGS='--debug'; $env:SFU_MEASURE_SIZES='3,10'; npx playwright test -c native/sfu/playwright.config.ts sfu-measure
# optional: SFU_MEASURE_MICS=3 (Teilnehmer mit offenem Mikrofon), SFU_MEASURE_SECONDS=30
```

## Testergebnisse

Umgebung: Windows 11, i7-13700KF (24 Threads), 32 GB, Playwright 1.65, Chromium 158 (headless), künstliche
Kamera/Mikrofon (`--use-fake-device-for-media-stream`), alles über Loopback.

| Test | Ergebnis |
| --- | --- |
| Rust-Einheitstests (SFrame-Header-Parser, Präfixlänge, Entropie/χ², Simulcast-Umschaltung und Zeitstempel, `sframe`-Roundtrip mit Manipulation) | 5/5 bestanden |
| `sframe-interop`: `web/sframe.js` reproduziert 7 Crate-Vektoren byteweise; Crate entschlüsselt 20 JS-Frames, falscher Schlüssel und manipuliertes Präfix scheitern | bestanden |
| (a) 3 Teilnehmer: je 2 Fremdvideos mit > 30 neuen Bildern in 3 s, je 2 Audioströme mit `totalAudioEnergy` > 0, je > 100 Frames ver- und entschlüsselt, 0 Fehler; danach verlässt einer den Raum, die anderen sehen nur noch einander | bestanden |
| (a2) Simulcast: Sender kodiert `l` 320 px und `h` 640 px; Empfänger bekommt 320 px, nach Anfrage 640 px, zurück auf 320 px | bestanden |
| (b) falscher Schlüssel: 0 entschlüsselte Frames (≈ 700 Audio-/280 Videoframes abgewiesen), 0 dekodierte Bilder, Audioenergie 0, Pakete kommen an; die anderen entschlüsseln von ihm nichts | bestanden |
| (c) Chiffretext: 6 Ströme, alle Frames mit gültigem SFrame-Header und Sender-KID, Entropie 7,991–7,999 bit/Byte, χ² 210–322; 152 SFU-Stichproben mit der Crate entschlüsselt = Senderklartext (SHA-256 je CTR), 0 von ≈ 78 000 Klartextfenstern in SFU-Daten, 0 doppelte (KID, CTR) | bestanden |
| (c2) Kontrolle ohne E2EE: 152/152 SFU-Stichproben gleich Senderklartext, χ² 7 000–18 000 | bestanden |

## Messungen

SFU-Prozess (Release-Build, nur `--debug`), Fenster 30–35 s nach dem Einschwingen. CPU als Anteil **eines**
Kerns, RSS = Working Set. Alle Teilnehmer senden Kamera (Simulcast) und alle empfangen jeden in der kleinen Ebene.
Die Browser laufen auf demselben Rechner; ab 20 Teilnehmern konkurrieren sie spürbar um die CPU.

| Teilnehmer | offene Mikrofone | SFU-CPU | RSS | Frames ein/aus pro s | UDP-Pakete aus/s | Mbit/s ein/aus | Rechnerlast | min. Bildrate beim Empfänger |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 3 | 3 | 2,3 % | 11 MB | 291 / 453 | 540 | 1,3 / 1,0 | 8 % | 16 fps |
| 10 | 10 | 19,1 % | 30 MB | 980 / 6 866 | 7 433 | 4,4 / 15,8 | 18 % | 15 fps |
| 20 | 20 | 64,7 % | 86 MB | 1 921 / 28 462 | 30 246 | 8,7 / 65,9 | 62 % | 13,5 fps |
| 20 | 3 | 25,9 % | 79 MB | 1 033 / 11 360 | 13 139 | 8,3 / 55,6 | 38 % | 14,6 fps |
| 30 | 3 | 71 % | 133 MB | 968 / 20 077 | 23 544 | 7,0 / 101,4 | 90 % | 8,6 fps |

Leerlauf: 5 MB RSS. Vor der Schleifenoptimierung lagen 10/20 Teilnehmer bei 17,9 %/69,7 %, also gleichauf: Die Kosten
entstehen je weitergeleitetem Paket (rund 20 µs CPU auf diesem Windows-Rechner einschließlich Paketierung,
SRTP-AES-GCM und einem `send_to` je Paket über Loopback), nicht durch das Polling. Offene Mikrofone dominieren die
Paketrate (20 Teilnehmer: zwei Drittel aller Pakete sind Opus). Der 30er-Lauf ist durch die voll ausgelasteten
Browser verzerrt (niedrigere Bildraten, höhere Kosten je Paket), zeigt aber: 30 Teilnehmer mit 29 Fremdvideos je
Teilnehmer laufen ohne einen einzigen Entschlüsselungsfehler. Ein P2P-Netz bräuchte dafür je Teilnehmer 29 Uploads;
hier sind es 1 Upload (beide Ebenen, mit der künstlichen Kamera ≈ 0,2–0,4 Mbit/s) und ≈ 3,4 Mbit/s Download.

## Einbindung in den bestehenden Node-Server (später)

1. **Betreiberschalter `MEDIA_MODES=p2p|sfu|p2p,sfu`** in `.env`. Der Server meldet die erlaubten Modi; ohne `sfu`
   wird kein SFU-Token ausgestellt. Die SFU läuft als eigener Dienst (systemd/Docker) neben Node; öffentlich ist
   nur ihr UDP-Port (ein Port für alle Räume) offen. Ihre Steuer-/Signalisierungsschnittstelle lauscht nur auf
   localhost bzw. hinter dem vorhandenen Reverse Proxy.
2. **Raummodus im host-signierten Raumzustand** (`mediaMode: "p2p" | "sfu"`). Der Gastgeber legt ihn fest; Clients
   folgen nur einem signierten Modus und lehnen einen vom Server untergeschobenen Wechsel ab. Ein Moduswechsel
   ist eine signierte Gastgeberaktion wie Sperren oder Entfernen.
3. **Kurzlebige Tokens nach der Zulassung:** Erst wenn der Gastgeber den Teilnehmer zugelassen hat (bestehendes
   ES256-Teilnehmerzertifikat), stellt Node ein SFU-Token aus (z. B. 60 s gültig, gebunden an Raum, Teilnehmer,
   Sitzung, Modus, maximale Spurzahl; signiert mit einem Schlüssel, dessen öffentlichen Teil die SFU kennt). Die
   SFU prüft es beim `join` und braucht sonst keinen Raumzustand. SDP kann weiter über den vorhandenen
   Node-WebSocket laufen, der an die SFU weiterreicht, dann bleibt die bestehende Authentifizierung zuständig.
4. **Entfernen:** Node weist die SFU über die interne Schnittstelle an, die Sitzung zu trennen; unabhängig davon
   rotiert der Gastgeber den Epochenschlüssel, sodass eine fehlerhafte oder böswillige SFU nichts entschlüsseln
   lässt.
5. **Schlüsselverteilung (nicht im Prototyp):** Gastgeber erzeugt einen Epochenschlüssel, verpackt ihn mit HPKE für
   den Schlüssel im Teilnehmerzertifikat, verteilt ihn über die Signalisierung. KID = Epoche und Teilnehmerindex aus
   dem host-signierten Teilnehmerverzeichnis; damit sind KIDs eindeutig und Empfänger können prüfen, dass ein
   Strom von „Teilnehmer X“ auch die KID von X trägt.

## Offene Risiken

1. **TURN/TCP-Fallback.** Die SFU spricht nur UDP 4421. In Netzen ohne UDP scheitert die Verbindung. str0m kann
   ICE-TCP; nötig wäre ein passiver TCP-Kandidat (z. B. auf 443 hinter einem eigenen Port) oder ein TURN/TLS-Server,
   der nur zur SFU vermittelt. Die bisherige Regel „TURN wird abgewiesen“ müsste für den SFU-Modus neu bewertet
   werden; die IP-Verschleierung zwischen Teilnehmern leistet bereits die SFU.
2. **Firefox und Safari ungeprüft.** Im Playwright-Cache liegt nur Chromium; Firefox wurde nicht installiert.
   Firefox kann `RTCRtpScriptTransform` ab 117, akzeptiert aber keinen 127.0.0.1-Kandidaten, setzt Simulcast mit
   eigenen Regeln um (Reihenfolge/`scaleResolutionDownBy`) und liefert ggf. kein `mimeType` in den Frame-Metadaten
   (der Worker nimmt dann VP8 an). Safari hat zusätzlich eigenes `SFrameTransform`. Beides muss getestet werden.
3. **Schlüsselbilder nach Schlüsselwechsel.** Empfänger verwerfen Frames, die sie (noch) nicht entschlüsseln können.
   Kommt der neue Epochenschlüssel nach den ersten Frames mit neuer KID an, fehlt bis zum nächsten Schlüsselbild
   das Bild. Nötig: neuen Schlüssel zuerst verteilen, Sender schaltet erst nach Bestätigung oder Wartezeit um,
   alter Schlüssel bleibt einige Sekunden gültig, und ein Empfänger fordert nach Entschlüsselungsfehlern ein
   Schlüsselbild an (`RTCRtpScriptTransformer.sendKeyFrameRequest()` bzw. Sender `generateKeyFrame()`; Unterstützung
   in Chrome prüfen) oder bittet die SFU per Signalisierung um ein FIR.
4. **Skalierung auf 30.** Die Medienschleife ist ein einziger Thread; 30 Teilnehmer mit allen Mikrofonen offen
   würden ihn nach den Messungen überlasten. Hebel: Arbeit über Threads verteilen (`Rtc`-Instanzen sind unabhängig;
   Räume oder Abonnenten auf Threads aufteilen), `sendmmsg`/GSO unter Linux, Opus-DTX bzw. kein Audiostrom bei
   ausgeschaltetem Mikrofon, aktive Sprecher bevorzugen, kleinere RTX-Puffer (Speicher wächst quadratisch:
   133 MB bei 30). Die Zahlen stammen von Windows-Loopback; Linux auf einem Server muss gemessen werden.
5. **Metadaten bleiben sichtbar:** IP-Adressen gegenüber der SFU, Paketgrößen und -zeiten, Auflösung über das
   Schlüsselbildpräfix, SFrame-KID/CTR und die RTP-Erweiterung `ssrc-audio-level` (wer spricht). Letztere kann
   weggelassen oder verschlüsselt (Cryptex/RFC 6904) werden, dann kann die SFU keine Sprecher erkennen.
6. **Zuordnung KID ↔ Teilnehmer und Wiedereinspielung.** Der Prototyp akzeptiert jede KID, die sich aus dem
   Raumschlüssel ableiten lässt. Eine böswillige SFU könnte Frames von A im Strom von B ausliefern oder alte Frames
   wiederholen. Gegenmittel: KID muss zur signierten Identität des Stroms passen, Replay-Fenster je KID (die
   `sframe`-Crate hat eine Vorlage).
7. **Nur VP8.** Für H.264/VP9/AV1 braucht es eigene Präfixregeln oder die geplante SFrame-RTP-Paketierung.
8. **Prototyp-Signalisierung** ohne Authentifizierung und ohne TLS, ICE-Neustart nicht unterstützt (Trennung bei
   `Disconnected`), feste Obergrenze von 32 Teilnehmern je Raum. Der Prozess liefert auch die Testseite aus; wie im
   Produkt gilt: Wer den ausgelieferten Code kontrolliert, kann Schlüssel abgreifen (siehe `SECURITY.md`).

## Nicht verifiziert

Firefox, Safari, Mobilgeräte, echte Kameras/Mikrofone, echte Netze (NAT, öffentliche IP, Paketverlust, WAN-Latenz),
TCP/TURN, Linux-Betrieb, Langzeitstabilität (Testläufe dauern Sekunden bis wenige Minuten), Schlüsselrotation und
30 Teilnehmer mit allen Mikrofonen offen.
