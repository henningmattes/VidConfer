# GUI-Prototyp: egui/eframe-Galerie für den nativen Windows-Client

Frage: Rendert egui/eframe (0.38, wgpu) unter Windows 30 Live-Videokacheln und eine
1080p-Bildschirmfreigabe effizient und zugänglich, und welcher Darstellungspfad wird genommen?

**Kurzantwort:** Ja. Beide Pfade halten bei 30 × 640×360 @ 15 fps plus 1920×1080 @ 15 fps
stabil 60 UI-Bilder/s, ohne ein Videobild zu verlieren, bei 100 % und 150 %. Empfohlen ist
**Pfad B (persistente wgpu-Texturen je Strom, Y/UV-Ebenen hochladen, YUV→RGB im Shader über
einen `egui_wgpu`-Paint-Callback) mit dem wgpu-Backend Direct3D 12**: 13–15 % eines
CPU-Kerns für den ganzen Prozess, Bildzeit 0,9 ms (p95 1,0 ms). Zahlen:
[`measurements.md`](measurements.md).

## Was funktioniert

- **eframe 0.38.0 mit wgpu 30.0.2** (alle Versionen exakt fixiert, `Cargo.lock` eingecheckt).
  Der Prototyp wählt unter Windows **Direct3D 12** (Adapter „NVIDIA GeForce RTX 3090 Ti“);
  `--backend auto` überlässt die Wahl eframe/wgpu, das auf dem Messrechner Vulkan nimmt.
- **Synthetische Quellen** (`src/synth.rs`): ein Worker-Thread je Strom, 30 Kameras
  640×360 @ 15 fps in **I420** (BT.601, begrenzter Bereich) und bis zu zwei Freigaben
  1920×1080 @ 15 fps in **NV12** (BT.709). Bewegtes Muster, „Kopf“, Bildzähler und der
  Teilnehmername (8×8-Bitmapschrift) werden direkt in die Ebenen geschrieben. Die Phasen
  der Ströme sind verteilt (keine synchronen Sender). Übergabe an die UI über ein
  Ein-Platz-Postfach („neuestes Bild gewinnt“), Puffer werden über kleine Pools
  wiederverwendet – im Dauerbetrieb keine Allokation je Bild.
- **Zwei zur Laufzeit umschaltbare Darstellungspfade** (Leiste „Prototyp“ oder **F2**):
  - **A – CPU** (`src/cpu_video.rs`, `src/convert.rs`): Die Worker wandeln mit dem
    SIMD-Konverter `yuv` (AVX2/SSE) in RGBA um; egui lädt das Bild in seine eigene Textur.
    Die Textur wird einmal angelegt und danach mit `TextureHandle::set_partial([0,0], …)`
    überschrieben (→ `queue.write_texture` auf die bestehende Textur).
    `TextureHandle::set` würde für jedes Bild eine neue wgpu-Textur und Bind-Group anlegen;
    das misst `--naive-upload`.
  - **B – GPU** (`src/gpu_video.rs`): je Strom persistente `R8Unorm`-Texturen (Y, U, V)
    bzw. `R8Unorm` + `Rg8Unorm` (NV12). Upload gebündelt: alle neuen Ebenen eines UI-Bildes
    über eine `Queue::write_buffer_with`-Staging-Allokation (Zeilen auf 256 Byte
    ausgerichtet) und je Ebene ein `copy_buffer_to_texture` (`--per-plane-upload`: ein
    `queue.write_texture` je Ebene). YUV→RGB, abgerundete Ecken (SDF, kantengeglättet)
    und Spiegelung der Selbstansicht im
    WGSL-Shader. Gezeichnet wird mit einem `egui_wgpu::Callback` direkt im Renderpass von
    egui; Overlays (Name, Mikrofon, Fokusrahmen) liegen darüber. Je Bild gibt es genau
    einen `write_buffer` für alle Draw-Parameter (dynamische Uniform-Offsets).
    Texturen werden nur bei Änderung von Auflösung/Format neu angelegt; der Bericht zählt
    das (`gpu_texture_allocations`, im Messfenster 0).
  - **Aus**: Quellen laufen weiter, nichts wird hochgeladen (Grundlast der Quellen).
- **Deutsche UI nach dem Vorbild von `App.vue`** (Farben aus `conference.css`/`base.css`):
  Kopfzeile mit Marke, Titel, Laufzeit und „Direkt & verschlüsselt“; Galerie mit
  demselben Spaltenalgorithmus wie die Web-Oberfläche (maximale 16:9-Kachelfläche),
  „dichte“ Darstellung ab 10 Kacheln, Sprecherrahmen, „Du“-Kennzeichnung, gespiegelte
  Selbstansicht; Freigabebereich (47 % der Höhe, bis zu zwei Freigaben, „Freigabe
  beenden“ für die eigene) und Großansicht; Werkzeugleiste (Mikrofon, Kamera, Bildschirm
  teilen, Teilnehmer, Einladen, Einstellungen, Verlassen, Für alle beenden);
  Teilnehmerliste (30 Zeilen, „… entfernen“, Raum sperren); modale Dialoge
  „Konferenz für alle beenden?“ und „Teilnahme beenden?“; Hinweis (Toast) unten mittig.
  Symbole sind als Vektorformen gezeichnet (`src/icons.rs`), weil die Standardschriften
  von egui 0.38 keine Symbolzeichen wie „→“ oder „✕“ enthalten.
- **Tastatur:** Tab/Umschalt+Tab durch alle Bedienelemente, Pfeiltasten zwischen den
  Kacheln (räumliche Fokusnavigation von egui), Enter/Leertaste öffnet die Großansicht,
  Escape schließt Dialog → Großansicht → Teilnehmerliste, Alt+M / Alt+V wie im Web,
  F2 wechselt den Darstellungspfad. Dialoge setzen den Startfokus auf „Abbrechen“, halten
  den Tab-Fokus und geben ihn nach dem Schließen an das auslösende Element zurück.
  Sichtbarer Fokusrahmen (Akzentfarbe) an allen Elementen.
- **AccessKit:** in eframe einkompiliert. Der Baum wird erzeugt, sobald ein Screenreader
  ihn anfordert (`--accesskit` erzwingt ihn ab Start, für die Messung des Mehraufwands).
  Kacheln sind Schaltflächen mit Namen und Zustand („Clara Wagner, Mikrofon an.
  Großansicht öffnen“), Freigaben Bilder („Bildschirmfreigabe: Bildschirm 1 · Anna
  Becker“), die Galerie eine benannte Gruppe, die Teilnehmerliste eine Liste mit
  Listeneinträgen, Werkzeugleisten benannte Toolbars, Dialoge `Dialog`-Knoten mit Titel,
  der Hinweis eine `Status`-Region mit `live = polite`.
- **Tests:** `cargo test` – 9 Unit-Tests (Muster, Pufferpool, SIMD-Konvertierung gegen die
  Shader-Formel, Gitter, Statistik, PNG) und 7 UI-Tests mit `egui_kittest`
  (`tests/ui_a11y.rs`), die jedes Element über seine zugängliche Bezeichnung finden:
  Werkzeugleiste, 30 Kacheln, Freigabe, Teilnehmerliste mit 30 Einträgen,
  Dialog-Startfokus, Tab-Falle und Fokus-Rückgabe, Entfernen-Dialog, Status-Region,
  Tastenkürzel, Pfeiltasten in der Galerie, Pfadumschaltung. `egui_kittest` prüft
  zusätzlich nach jedem Lauf, dass kein Eingabeelement ohne zugänglichen Namen
  sichtbar ist.

## Starten

Voraussetzung: Rust (rustup, stable ≥ 1.95). Alle Befehle in `native/gui-spike`.

```powershell
cargo run --release                       # GPU-Pfad, DX12, 1600x900
cargo run --release -- --path cpu --panel # CPU-Pfad, Teilnehmerliste offen
cargo run --release -- --scale 1.5        # 150 % (egui-Zoomfaktor)
cargo run --release -- --help             # alle Optionen
cargo test                                # Unit- und Barrierefreiheitstests
powershell -ExecutionPolicy Bypass -File scripts\measure.ps1   # alle 21 Läufe (ca. 27 min)
```

Weitere Optionen: `--shares 0|1|2`, `--tiles N`, `--backend dx12|vulkan|gl|auto`, `--per-plane-upload`,
`--naive-upload`, `--accesskit`, `--max-ui-fps F`, `--no-vsync`, `--dialog`,
`--screenshot datei.png`, `--bench SEK --report datei.json`.

## Aufbau

| Datei | Inhalt |
| --- | --- |
| `src/app.rs` | UI-Gerüst, Layout, Dialog, Hinweis, Tastatur, Messmodus |
| `src/synth.rs` | Synthetische I420/NV12-Quellen, Worker-Threads, Postfach, Pufferpools |
| `src/convert.rs` | SIMD-Konvertierung (Pfad A) und Referenzformel des Shaders |
| `src/cpu_video.rs` | Pfad A: egui-Texturen mit `set_partial` |
| `src/gpu_video.rs` | Pfad B: wgpu-Ebenen-Texturen, WGSL-Shader, Paint-Callback |
| `src/stats.rs` | Bildzeiten, Prozess-CPU/-Speicher (Win32), JSON-Bericht |
| `src/theme.rs`, `src/icons.rs` | Farben/Stil der Web-Oberfläche, Vektorsymbole |
| `tests/ui_a11y.rs` | `egui_kittest`-Tests über den AccessKit-Baum |
| `scripts/measure.ps1` | Messreihe inkl. GPU-Leistungsindikatoren |
| `results/` | JSON je Lauf, `summary.md` |
| `src/png.rs` | Minimaler PNG-Schreiber für `--screenshot` |

## Messungen (Auszug)

Je 60 s, Fenster 1920×1080 physische Pixel, 30 Kacheln + eine 1080p-Freigabe, RTX 3090 Ti,
i7-13700KF; CPU in Prozent eines Kerns, unter geteilter Last (Rechner 9–21 % ausgelastet),
Kernläufe wiederholt. Vollständig: [`measurements.md`](measurements.md), Rohdaten
`results/*.json`.

| Konfiguration | Prozess-CPU | Bildzeit Mittel / p95 | Working Set | GPU 3D (Prozess) |
| --- | --- | --- | --- | --- |
| **B, DX12, 100 %** | **13–14 %** | **0,87–0,89 / 1,03–1,06 ms** | 196 MB | 29 % |
| **B, DX12, 150 %** | **15 %** | **0,88 / 1,03 ms** | 196 MB | 29 % |
| A, DX12, 100 % | 17–19 % | 1,15–1,17 / 1,50 ms | 228 MB | 28 % |
| A, DX12, 150 % | 17 % | 1,19 / 1,54 ms | 228 MB | 27 % |
| B, Vulkan, 100 % / 150 % | 30–32 % | 3,3–3,4 / 4,6–5,1 ms | 166–186 MB | 12–15 % |
| A, Vulkan, 100 % / 150 % | 64–67 % | 6,9–7,0 / 11,3 ms | 222 MB | 19 % |
| nur Quellen (Grundlast) | 7 % | – | 197 MB | 0,4 % |

Alle Läufe: 60,0 UI-Bilder/s, längster Bildabstand 18,8 ms, 465 von 465 Videobildern/s
angezeigt, 0 verworfen. AccessKit dauerhaft aktiv: kein messbarer Mehraufwand. Zweite
1080p-Freigabe: +3–4 Prozentpunkte. Release-Binärdatei mit LTO: **9,5 MiB**
(9 970 176 Byte). GPU-Speicher des Prozesses: 194 MB (DX12).

## Empfehlung: Darstellungspfad

**Pfad B** für den Client, mit diesen Festlegungen:

1. **YUV bleibt bis zur GPU YUV.** Je Strom persistente Ebenen-Texturen, Konvertierung,
   Spiegelung und Eckenrundung im Shader, gezeichnet per `egui_wgpu::Callback` im
   egui-Renderpass, sodass Overlays (Name, Mikrofon, Fokus) normal mit egui darüber liegen.
   Gründe: weniger CPU und Arbeitsspeicher, 2,7-mal weniger Upload-Bandwidth (wichtig für
   iGPUs mit geteiltem Speicher und für 1080p/4K-Freigaben), keine CPU-Konvertierung je
   Pixel; NV12 ist zudem das Ausgabeformat von Hardware-Decodern, sodass B der direkte Weg
   zu einem späteren Zero-Copy-Pfad (D3D11/D3D12-Decoder-Textur → wgpu) ist. Pfad A
   müsste dafür zurück in den Hauptspeicher lesen.
2. **Direct3D 12 als wgpu-Backend unter Windows festlegen** (Vulkan als Rückfall). Auf dem
   Messrechner war das der größte Einzeleffekt (Faktor 2–4 bei CPU und Bildzeit).
3. **Hochladen gebündelt, Neuzeichnen bei neuem Videobild, VSync-begrenzt.** Eine
   30-Hz-Grenze bringt kaum etwas. Für 4K-Freigaben oder schwache CPUs als nächster
   Schritt: Upload auf den Decoder-Threads (wgpu `Queue` ist `Send + Sync`) oder ein
   dauerhaft gemappter Upload-Ring, um den UI-Thread ganz frei zu halten.
4. **Pfad A als Rückfall behalten** (≈ 170 Zeilen inkl. Konvertierung): für Umgebungen ohne passenden
   wgpu-Adapter/Shader, für Tests ohne GPU (`egui_kittest` ohne wgpu nutzt ihn bereits)
   und für einzelne Sonderfälle. Er ist unter DX12 ebenfalls schnell genug.

Kosten von B: eigener WGSL-Shader und wgpu-Code (≈ 500 Zeilen), Bindung an die
`egui_wgpu`-Callback-API (ändert sich zwischen egui-Versionen), kein Glow/OpenGL-Backend.

## Erkenntnisse zu egui 0.38 (für den echten Client relevant)

1. **Automatische Widget-IDs sind nicht stabil.** egui leitet IDs (und damit die
   AccessKit-Knoten-IDs) aus einem Zähler im übergeordneten `Ui` ab. Ändert sich davor
   etwas (Panel auf/zu, ein Pass mehr), bekommt dieselbe Schaltfläche eine andere ID –
   Fokus-Rückgabe schlug deshalb zunächst fehl, und ein Screenreader sähe „neue“ Knoten.
   Lösung im Prototyp: jeder Bereich läuft in einem `Ui` mit expliziter `scope_id`
   (`stable(...)` in `app.rs`), Kacheln und Listen-Schaltflächen haben feste IDs.
   Für den Client: Regel „jede interaktive Fläche hat eine explizite, fachliche ID“.
2. **Fokus nach dem Schließen eines Modals.** Im Frame nach dem Schließen gilt in egui noch
   die Modal-Ebene des Vorframes; `Context::create_widget` ruft deshalb für jedes Element
   dahinter `ignore_focus` auf und verwirft einen vorher angeforderten Fokus. Die
   Fokus-Rückgabe an das auslösende Element klappt erst, wenn sie am Ende des nächsten
   Frames angefordert wird (`focus_next_frame`). Durch einen Test abgesichert.
3. **Eigene Button-Stile verdecken den Fokus.** egui zeigt Tastaturfokus über die
   Rahmenfarbe; `.stroke(..)`/`.frame(false)` überschreiben das. Fokusrahmen wird deshalb
   explizit gezeichnet (`button(...)`, `focus_ring(...)`).
4. **Schriften:** egui 0.38 bringt nur „Ubuntu-Light“ und „egui-icons“ mit; „→“ oder „✕“
   fehlen (kittest bricht bei fehlenden Glyphen ab). Für den Client eine eigene Schrift
   mit Symbolen oder Vektorsymbole einplanen, Umlaute/ß sind vorhanden.
5. **`TextureHandle::set` legt je Aufruf eine neue wgpu-Textur samt Bind-Group an**,
   `set_partial([0,0], …)` schreibt in die bestehende. Auf diesem Rechner kostete die
   Neuallokation kaum messbar mehr (`cpu-100-naive`), sie erzeugt aber unnötigen
   Speicher-Umschlag.
6. **Upload-Kosten hängen am wgpu-Backend.** Mit Vulkan (Standardwahl auf der NVIDIA-Karte)
   kostete `Queue::write_texture` für ≈ 3,4 MB je UI-Bild ≈ 2,4 ms CPU auf dem UI-Thread
   (≈ 1,4 GB/s), mit Direct3D 12 ≈ 0,35 ms (≈ 10 GB/s). Ein gebündelter Upload (eine
   Staging-Allokation je Bild) änderte daran unter Vulkan nichts – die Ursache liegt also im
   Schreiben in den Staging-Speicher, nicht in der Zahl der Aufrufe. Vermutung (nicht
   belegt): wgpu legt Staging-Puffer unter Vulkan in gerätelokalen, per ReBAR
   CPU-sichtbaren Speicher, in den die CPU über PCIe schreibt. Der Prototyp nutzt deshalb
   unter Windows standardmäßig **DX12** (`--backend auto` = Wahl von eframe).
7. **API-Wandel:** 0.38 ersetzt `App::update` durch `App::ui`/`App::logic`, `SidePanel` und
   `TopBottomPanel` durch `Panel`, `Id::new` ist veraltet. Bei jedem egui-Update ist mit
   kleineren Umbauten zu rechnen; Versionen exakt fixieren.
8. **Leistungsindikatoren:** Die Windows-Zählersätze „Processor“ heißen auf deutschem
   Windows „Prozessor“; die GPU-Zähler nicht. Die Rechnerlast misst deshalb die App selbst.

## Offene Risiken und nicht Verifiziertes

- **Screenreader:** Nur der AccessKit-Baum wurde automatisch geprüft (Rollen, Namen,
  Fokus, Live-Region). Ob NVDA und Sprachausgabe (Narrator) Kacheln, Dialog und Hinweis
  sinnvoll ansagen, Fokuswechsel melden und den Hinweis tatsächlich vorlesen, muss ein
  Mensch prüfen. Ebenso Hochkontrast-Modus (egui ignoriert die Windows-Kontrastfarben)
  und Windows-Textskalierung.
- **Skalierung:** 150 % wurde über den egui-Zoomfaktor erzeugt (gleiche
  `pixels_per_point` und Renderlast), nicht über die Windows-Anzeigeskalierung, die als
  Systemeinstellung nicht verändert wurde. DPI-Wechsel zur Laufzeit und Fenster über
  Monitore mit unterschiedlicher Skalierung sind ungetestet.
- **Nur eine GPU getestet** (RTX 3090 Ti, Treiber 610.88). Integrierte GPUs (Intel/AMD),
  ältere Treiber, Laptops mit Hybrid-Grafik und WARP/Software-Rendering sind offen; die
  GPU-Auslastung in Prozent ist bei niedrigem Takt der großen Karte nur bedingt
  aussagekräftig.
- **Echte Videodaten:** Synthetische Bilder statt Decoder. Offen sind die Anbindung an
  WebRTC (libwebrtc/webrtc-rs), Hardware-Decoder mit NV12 in D3D11/D3D12-Texturen
  (Zero-Copy erfordert Interop über `wgpu-hal`/geteilte Handles), Farbraum-Metadaten je
  Strom, Rotation, wechselnde Auflösungen (Pfad B legt dann Texturen neu an).
- **Bildtakt:** Neuzeichnen bei jedem neuen Videobild (VSync-begrenzt, 60 Hz). Eine
  30-Hz-Grenze sparte unter DX12 nur 1–2 Prozentpunkte. Reale Bildraten schwanken stärker
  als die synthetischen; Gleichmäßigkeit (Judder) wurde nicht gemessen, nur Bildzeiten.
- **Textdarstellung:** egui rastert selbst (kein ClearType); kleine Schriftgrade
  (9–11 px bei 100 %) wirken weicher als im Browser. IME/Tottasten für Chat-Eingaben
  sind ungetestet.
- **Weitere Fenster** (abgelöste Freigabe, Whiteboard), Chat und Warteraum sind nicht
  Teil des Prototyps; egui unterstützt mehrere Viewports, das Rendering von
  Paint-Callbacks in mehreren Fenstern ist nicht geprüft.
- **Messbedingungen:** CPU-Werte unter geteilter Last (drei andere Agenten); die
  Wiederholungsläufe stimmen auf ±2 Prozentpunkte überein.
