# Messungen: egui/eframe-Galerie (Prototyp `native/gui-spike`)

## Aufbau der Messung

- **Rechner:** Windows 11 Pro 10.0.26200, Intel Core i7-13700KF (16 Kerne, 24 logische
  Prozessoren), NVIDIA GeForce RTX 3090 Ti, Treiber 610.88 (32.0.16.1088), ein Monitor
  1920×1080 @ 60 Hz, Anzeigeskalierung 100 %.
- **wgpu-Adapter:** „NVIDIA GeForce RTX 3090 Ti“, Backend **Vulkan** (Standardwahl von
  eframe/wgpu mit `PowerPreference::HighPerformance`), Oberfläche `Bgra8Unorm`,
  `PresentMode::AutoVsync`. Vergleichslauf mit `--backend dx12`.
- **Last:** 30 Kamerakacheln (inkl. gespiegelter Selbstansicht) 640×360 I420 @ 15 fps und
  eine Bildschirmfreigabe 1920×1080 NV12 @ 15 fps = 465 Videobilder/s, ≈ 202 MB/s
  YUV-Daten. Galerie 8 × 4 unter der Freigabe, Teilnehmerliste geschlossen.
- **Fenster:** randlos bei (0,0), Innengröße 1920×1080 physische Pixel (im Bericht
  geprüft: `window_px`). 150 %: gleicher 1920×1080-Rahmen mit `pixels_per_point = 1.5`
  über den egui-Zoomfaktor (`--scale 1.5`); die Windows-Anzeigeskalierung wurde nicht
  verändert (Systemeinstellung).
- **Ablauf je Lauf** (`scripts/measure.ps1`): Start, 8 s Aufwärmen, **60 s Messfenster**.
  Die App misst selbst im exakt gleichen Fenster: Prozess-CPU-Zeit (`GetProcessTimes`),
  Arbeitsspeicher (Working Set) und private Bytes jede Sekunde, Auslastung des ganzen
  Rechners (`GetSystemTimes`), jede einzelne Bildzeit. Das Skript liest parallel einmal je
  Sekunde die Windows-Leistungsindikatoren `\GPU Engine(pid_<PID>_*)\Utilization
  Percentage` (3D- und Copy-Engine des Prozesses), die 3D-Auslastung aller Prozesse und
  `\GPU Process Memory(pid_<PID>_*)\Dedicated Usage`, und misst die Prozess-CPU zur Kontrolle
  ein zweites Mal von außen (Spalte „Skript“).
- **Bildzeit** = `eframe::Frame::info().cpu_usage`: CPU-Zeit eines kompletten Frames
  (Eingabe, UI-Aufbau, Upload der Videobilder, Tessellierung, Aufzeichnen und Absenden der
  GPU-Befehle) ohne das Warten auf VSync. Zusätzlich im JSON: Bildabstand (VSync-Takt),
  UI-Pass und Upload-Anteil.
- **CPU-Werte** sind in „Prozent eines Kerns“ angegeben (100 % = ein logischer Prozessor
  voll ausgelastet; Taskmanager zeigt Werte ÷ 24). Der Rechner wurde gleichzeitig von drei
  anderen Agenten für Builds und Browser genutzt; die Gesamtauslastung des Rechners steht
  je Lauf in der letzten Spalte. Die Kernläufe wurden deshalb wiederholt (`-rep`).
- Rohdaten: `results/<lauf>.json` (App-Bericht + Leistungsindikatoren), `results/summary.md`.
- Gemessen wurden die Commits `b080f70` (Reihe 1) und der Stand mit gebündeltem Upload
  (Reihe 2), jeweils Release-Build mit `lto = "fat"`, `codegen-units = 1`.

## Kernergebnis (1920×1080, 30 Kacheln + 1 Freigabe, je 60 s)

| Konfiguration | Prozess-CPU (1 Kern = 100 %) | Bildzeit Mittel / p95 (ms) | Working Set (MB) | GPU 3D (Prozess) |
| --- | --- | --- | --- | --- |
| **B GPU-Shader, DX12, 100 %** | **13–14 %** | **0,87–0,89 / 1,03–1,06** | 196 | 29 % |
| **B GPU-Shader, DX12, 150 %** | **15 %** | **0,88 / 1,03** | 196 | 29 % |
| A CPU-RGBA, DX12, 100 % | 17–19 % | 1,15–1,17 / 1,50 | 228 | 28 % |
| A CPU-RGBA, DX12, 150 % | 17 % | 1,19 / 1,54 | 228 | 27 % |
| B GPU-Shader, Vulkan, 100 % | 30–32 % | 3,31–3,39 / 4,60–5,14 | 166–186 | 12–15 % |
| B GPU-Shader, Vulkan, 150 % | 31–32 % | 3,33–3,40 / 4,62–4,94 | 167–186 | 12–15 % |
| A CPU-RGBA, Vulkan, 100 % | 64–66 % | 6,86–6,89 / 11,26–11,34 | 222 | 19 % |
| A CPU-RGBA, Vulkan, 150 % | 67 % | 6,98 / 11,27 | 222 | 19 % |
| Grundlast: nur Quellen, keine Anzeige | 7 % | – | 197 | 0,4 % |

In **allen** Läufen: 60,0 UI-Bilder/s (Bildabstand p95 16,8–17,0 ms, Maximum 18,8 ms, also
kein ausgelassener VSync-Takt), 465 angezeigte Videobilder/s (= alle erzeugten),
0 überschriebene und 0 verspätete Videobilder, 0 Texturneuanlagen im Messfenster (Pfad B).
Längste einzelne Bildzeit: 1,9 ms (B, DX12), 3,3 ms (A, DX12), 6,6 ms (B, Vulkan),
12,0 ms (A, Vulkan).

Abzüglich der Grundlast der synthetischen Quellen (7 %) kostet die Anzeige:
Pfad B mit DX12 ≈ 6–8 % eines Kerns, Pfad A mit DX12 ≈ 10–12 %; mit Vulkan ≈ 24 % bzw. ≈ 58 %.
150 % Skalierung ändert die Kosten praktisch nicht (Video wird ohnehin skaliert, die
UI-Geometrie ist gleich groß).

**Release-Binärdatei:** `vidconfer-gui-spike.exe` 9 970 176 Byte (9,5 MiB), `lto = "fat"`,
`codegen-units = 1`, `panic = "abort"`, alle Standard-Backends von wgpu (DX12, Vulkan,
GLES) und naga/WGSL enthalten; PDB getrennt (2,3 MiB).

**wgpu-Adapter:** `NVIDIA GeForce RTX 3090 Ti`, Backend `Vulkan` (Treiber „NVIDIA 610.88“)
bzw. `Dx12` (Treiber 32.0.16.1088), Oberfläche `Bgra8Unorm`, `AutoVsync`.

## Alle Läufe

Spalten: Prozess-CPU (1 Kern = 100 %); Bildzeit Mittel / p95 / p99 in ms; UI-Bilder/s;
Bildabstand p95 in ms; angezeigte Videobilder/s; überschriebene / verspätete Videobilder;
Working Set / private Bytes in MB (Mittel der Sekundenwerte); GPU-3D-Auslastung des
Prozesses in %; dedizierter GPU-Speicher des Prozesses in MB; Auslastung des ganzen
Rechners (alle Prozesse, 24 logische CPUs) im Messfenster.

| Lauf | Backend | CPU | Bildzeit | UI-fps | Abstand p95 | Video/s | überschr. / versp. | WS / privat | GPU 3D | GPU-Speicher | Rechner |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| gpu-plane-100 | Vulkan | 32 % | 3,36 / 4,91 / 5,13 | 60,0 | 16,92 | 465 | 0 / 0 | 186 / 406 | 11,9 | 270 | 21 % |
| gpu-plane-100-rep | Vulkan | 31 % | 3,31 / 4,60 / 4,65 | 60,0 | 16,93 | 465 | 0 / 0 | 186 / 407 | 12,0 | 270 | 11 % |
| cpu-100 | Vulkan | 64 % | 6,89 / 11,34 / 11,93 | 60,0 | 16,93 | 465 | 0 / 0 | 222 / 441 | 19,1 | 270 | 21 % |
| cpu-100-rep | Vulkan | 66 % | 6,86 / 11,26 / 11,31 | 60,0 | 16,95 | 465 | 0 / 0 | 222 / 442 | 19,1 | 270 | 13 % |
| gpu-plane-150 | Vulkan | 31 % | 3,33 / 4,62 / 4,68 | 60,0 | 16,94 | 465 | 0 / 0 | 186 / 406 | 11,9 | 270 | 15 % |
| cpu-150 | Vulkan | 67 % | 6,98 / 11,27 / 11,33 | 60,0 | 16,95 | 465 | 0 / 0 | 222 / 442 | 19,0 | 270 | 20 % |
| off-100 | Vulkan | 7 % | 1,11 / 1,18 / 1,22 | 5,0 | 200,57 | 0 | – | 197 / 416 | 0,4 | 270 | 9 % |
| cpu-100-naive | Vulkan | 65 % | 6,89 / 10,70 / 11,31 | 60,0 | 16,94 | 465 | 0 / 0 | 222 / 441 | 19,2 | 270 | 13 % |
| gpu-plane-100-a11y | Vulkan | 31 % | 3,34 / 4,84 / 4,89 | 60,0 | 16,92 | 465 | 0 / 0 | 186 / 406 | 11,9 | 270 | 11 % |
| gpu-batch-100 | Vulkan | 30 % | 3,39 / 5,14 / 5,22 | 60,0 | 16,93 | 465 | 0 / 0 | 166 / 385 | 14,6 | 266 | 12 % |
| gpu-batch-150 | Vulkan | 32 % | 3,40 / 4,94 / 5,01 | 60,0 | 16,93 | 465 | 0 / 0 | 167 / 385 | 15,2 | 266 | 11 % |
| gpu-plane-100-dx12 | Dx12 | 16 % | 0,89 / 1,04 / 1,12 | 60,0 | 16,77 | 465 | 0 / 0 | 205 / 364 | 24,7 | 194 | 9 % |
| gpu-plane-150-dx12 | Dx12 | 16 % | 0,89 / 1,04 / 1,11 | 60,0 | 16,77 | 465 | 0 / 0 | 193 / 363 | 24,4 | 194 | 12 % |
| gpu-batch-100-dx12 | Dx12 | 13 % | 0,87 / 1,03 / 1,11 | 60,0 | 16,77 | 465 | 0 / 0 | 197 / 367 | 29,0 | 194 | 9 % |
| gpu-batch-100-dx12-rep | Dx12 | 14 % | 0,89 / 1,06 / 1,16 | 60,0 | 16,78 | 465 | 0 / 0 | 196 / 367 | 29,0 | 194 | 13 % |
| gpu-batch-150-dx12 | Dx12 | 15 % | 0,88 / 1,03 / 1,10 | 60,0 | 16,78 | 465 | 0 / 0 | 196 / 366 | 28,8 | 194 | 10 % |
| cpu-100-dx12 | Dx12 | 19 % | 1,17 / 1,50 / 1,57 | 60,0 | 16,75 | 465 | 0 / 0 | 228 / 398 | 27,7 | 194 | 9 % |
| cpu-100-dx12-rep | Dx12 | 17 % | 1,15 / 1,50 / 1,59 | 60,0 | 16,77 | 465 | 0 / 0 | 228 / 398 | 27,5 | 194 | 11 % |
| cpu-150-dx12 | Dx12 | 17 % | 1,19 / 1,54 / 1,67 | 60,0 | 16,76 | 465 | 0 / 0 | 228 / 398 | 27,4 | 194 | 10 % |
| gpu-batch-100-dx12-30hz | Dx12 | 12 % | 1,34 / 1,47 / 1,56 | 28,9 | 34,78 | 465 | 0 / 0 | 195 / 367 | 23,2 | 194 | 9 % |
| gpu-batch-100-dx12-2shares | Dx12 | 17 % | 0,96 / 1,24 / 1,37 | 60,0 | 16,79 | 480 | 0 / 0 | 200 / 370 | 33,2 | 194 | 13 % |

Laufnamen: `gpu` = Pfad B, `cpu` = Pfad A, `off` = nur Quellen; `plane` = ein
`write_texture` je Ebene, `batch` = gebündelter Upload; `100`/`150` = Skalierung;
`naive` = `TextureHandle::set` statt `set_partial`; `a11y` = AccessKit-Baum ab Start
erzwungen; `30hz` = UI-Neuzeichnen auf 30 Hz begrenzt; `2shares` = zwei 1080p-Freigaben;
`rep` = Wiederholung. Die Copy-Engine-Auslastung war in allen Läufen 0 % (Ausnahme
`cpu-100-naive`: 0,9 %), wgpu kopiert über die 3D-/Direct-Warteschlange.

## Einordnung

- **Wiederholbarkeit:** Wiederholungsläufe weichen um ≤ 2 Prozentpunkte CPU und ≤ 0,05 ms
  Bildzeit ab, obwohl die Rechnerlast durch andere Agenten zwischen 9 % und 21 % schwankte.
- **Pfad B vs. A:** B braucht mit DX12 ≈ 12–25 % weniger Prozess-CPU (13–15 % statt
  17–19 %), ≈ 25 % kürzere Bildzeiten (0,88 statt 1,16 ms), ≈ 30 MB weniger Arbeitsspeicher
  und lädt nur 202 MB/s statt 539 MB/s hoch (YUV 1,5 Byte/Pixel statt RGBA 4 Byte/Pixel).
  Unter Vulkan halbiert B die CPU-Last. Die SIMD-Konvertierung kostet in A je
  640×360-Bild 0,06 ms (DX12-Läufe) bis 0,23 ms (Vulkan-Läufe) auf den Worker-Threads;
  auch die Mustererzeugung war in den Vulkan-Läufen langsamer (0,16–0,22 statt 0,13 ms) –
  vermutlich Zuteilung auf P-/E-Kerne bzw. Fremdlast, nicht das Backend. Die Kosten
  wachsen linear mit der Auflösung.
- **Backend:** Der größte Einzeleffekt. Unter Vulkan verbringt der UI-Thread ≈ 2,4 ms (B)
  bzw. ≈ 5–6 ms (A, im Painter von egui-wgpu) je Bild mit dem Hochladen, unter DX12
  ≈ 0,35 ms (B). Der gebündelte Upload ist unter DX12 leicht günstiger (13–14 % statt
  16 %), unter Vulkan ohne Wirkung.
- **AccessKit:** Den Baum in jedem Bild zu erzeugen kostet nicht messbar mehr
  (`gpu-plane-100-a11y` 31 % gegenüber 31–32 %).
- **30-Hz-Begrenzung:** spart unter DX12 nur ≈ 1–2 Prozentpunkte, weil das Hochladen von der
  Videobildrate und nicht von der UI-Bildrate abhängt; nicht lohnend.
- **Zweite 1080p-Freigabe:** +3–4 Prozentpunkte CPU, Bildzeit 0,96 / 1,24 ms.
- **GPU-Auslastung:** Die Windows-Zähler messen Belegtzeit relativ zum aktuellen Takt; die
  RTX 3090 Ti bleibt bei dieser Last in niedrigen Taktstufen, deshalb sind 12–33 % kein
  Maß für die Reserve. Für schwächere GPUs (iGPU) muss gesondert gemessen werden.
- **Speicher:** Private Bytes (363–442 MB) enthalten Treiber- und Staging-Speicher;
  das Working Set (166–228 MB) ist die aussagekräftigere Größe. GPU-Speicher des Prozesses:
  194 MB (DX12) bzw. 266–270 MB (Vulkan).
