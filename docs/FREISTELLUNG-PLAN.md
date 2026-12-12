# Plan: Deutlich bessere Freistellung in VidConfer

Stand: 12.12.2026. Reiner Plan, keine Codeänderung. Zeit- und Qualitätsangaben zu Modellen sind, wo nicht mit Quelle belegt, **Schätzungen** und müssen in Schritt 2 gemessen werden.

## Kurzfassung

- Die auffälligsten Fehler in beiden Bildern (Lampe/Regal, Schreibtisch mit Tastatur, Gegenstand neben der Schulter) sind **semantische Fehler des Modells**. Die laufenden Quick Wins (Seitenverhältnis, Guided Filter, Glättung, Schwellen, Inselentfernung) verbessern Kanten und Flimmern, entfernen aber keine Gegenstände, die an der Person anliegen.
- Die Unschärfe kommt großteils nicht vom Modell: Bei stummem Mikrofon wird nur 320 × 180 mit 8 Bildern/s ausgegeben (`camera.ts`), und die 256er-Maske wird aus einem auf 1:1 gestauchten 16:9-Bild bilinear hochskaliert.
- **Empfehlung:** zuerst ein kleines Mess- und Testset mit einer „Leckfläche“-Metrik bauen (Schritt 2), dann darauf einen Modellvergleich fahren und ein **Zwei-Stufen-System** einführen: ein besseres semantisches Modell als Standard auf WASM (Kandidaten: PP-HumanSegV2-Lite, MediaPipe Selfie Multiclass) und eine Matting-Stufe (MODNet oder PP-MattingV2) nur auf WebGPU bzw. DirectML, deren Alpha durch die semantische Maske begrenzt wird.
- Robust Video Matting (GPL-3.0), MatAnyone 2 (nicht kommerziell) und BiRefNet (zu schwer, unklare Trainingsdaten) scheiden als ausgeliefertes Modell aus. BiRefNet taugt als lokales Hilfsmittel zum Erstellen von Referenzmasken.
- Ein zwischen 2023 und 2026 erschienenes, permissiv lizenziertes Echtzeitmodell, das die genannten klar schlägt, habe ich nicht gefunden.

## 1. Diagnose

| Sichtbarer Fehler                                                               | Ursache                                                                                                                                                                                                                                                                                | Quick Wins helfen?                                                                                                                                         |
| ------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Bild 4: Lampe/Regal links, Schreibtisch mit Tastatur unten links bleiben stehen | Semantik: Das MediaPipe-Selfie-Modell (462 kB) hält kontrastreiche Objekte, die die Silhouette berühren, für Person. Verstärkt durch die gestauchte 1:1-Eingabe (Person wirkt unnatürlich schmal) und die weiche Schwelle 0,45–0,75, die unsichere Bereiche halbtransparent durchlässt | Teilweise: korrektes Seitenverhältnis und härtere Schwellen dämpfen es. Inselentfernung greift nicht, weil die Objekte mit der Person verbunden sind       |
| Bild 3: Gegenstand neben Kopf/Schulter                                          | Semantik, wie oben                                                                                                                                                                                                                                                                     | Nein                                                                                                                                                       |
| Bild 3: ausgefranste, treppige Haar- und Schulterkanten                         | Auflösung: 256 Maskenzellen auf 1280 Pixel Breite sind 5 Pixel je Zelle horizontal; bilineares Hochskalieren ohne Bildbezug; dazu Ausgabe 320 × 180                                                                                                                                    | Ja, deutlich (Guided Filter, höhere Auflösung). Einzelne Haarsträhnen bleiben unerreichbar, weil das Modell eine Segmentierung liefert, kein Alpha-Matting |
| Bild 4: weiche Kanten, insgesamt matschig                                       | Ausgabestufe 320 × 180 bei stummem Mikrofon, 100 kbit/s, Vorschau skaliert hoch                                                                                                                                                                                                        | Ja für Räume bis 8 Personen; darüber bleibt es eine bewusste Laststufe                                                                                     |
| Kantenflimmern, „atmende“ Maske                                                 | Keine zeitliche Glättung, 8 Bilder/s, Kamerarauschen                                                                                                                                                                                                                                   | Ja (zeitliche Glättung); Nachziehen bei schneller Bewegung ist der Preis                                                                                   |
| Dunkle Kapuzenjacke verschmilzt mit dunklen Objekten, Gegenlicht                | Licht und Kamera (Rauschen, Belichtungsautomatik)                                                                                                                                                                                                                                      | Nein; nur Hinweise an Nutzer und ein robusteres Modell                                                                                                     |

Wichtig für die Bewertung: Ein stehen gebliebenes Hintergrundobjekt ist bei VidConfer ein **Privatsphäre-Leck**, ein abgeschnittenes Haarbüschel nur ein Schönheitsfehler. Alle Schwellen und Metriken sollten diese Asymmetrie abbilden.

## 2. Modelloptionen (Dezember 2026)

Kosten je Bild sind Schätzungen für einen schwachen Büro-Laptop (4 Kerne, integrierte Grafik), in Millisekunden: WASM 1 Thread / WASM 4 Threads / WebGPU / ort CPU / ort DirectML.

| Modell                                                       | Lizenz Code / Gewichte                                                                 | Größe, Eingabe                                                            | Qualität                                                                                                                  | Zeitverhalten                                    | Kosten (geschätzt)                                                                        |
| ------------------------------------------------------------ | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ | ----------------------------------------------------------------------------------------- |
| **MediaPipe Selfie (aktuell)**, auch als Landscape 144 × 256 | Apache-2.0 / Apache-2.0 (Google-Modellkarte)                                           | 0,46 MB, 256 × 256                                                        | Haare grob, Objekte an der Person oft falsch                                                                              | bildweise, flimmert                              | 5–10 / 3–6 / lohnt nicht / 2 (gemessen 1,6–4) / lohnt nicht                               |
| **MediaPipe Selfie Multiclass**                              | Apache-2.0 laut beigelegter Modellkarte (Mai 2023)                                     | 16,4 MB TFLite, 256 × 256, 6 Klassen (Haar, Haut, Kleidung, Accessoires)  | Deutlich stärkere Semantik (Transformer-Rückgrat), eigene Haarklasse; kein Matting. Google nennt mIoU 77 % über 6 Klassen | bildweise                                        | Pixel 6 laut Karte: 218 ms CPU, 71 ms GPU. Laptop: 80–200 / 40–90 / 15–40 / 30–70 / 8–20  |
| **PP-HumanSegV2-Lite (Porträt)**                             | PaddleSeg Apache-2.0; für die Gewichte keine getrennte Angabe                          | 5,4 MB, 256 × 144 (nativ 16:9)                                            | Auf Videokonferenz-Daten trainiert (PP-HumanSeg14K), mIoU 96,6 % auf diesem Set; Haare grob                               | bildweise; Paddle empfiehlt optischen Fluss dazu | 15,9 ms auf Arm-CPU laut README. Laptop: 10–20 / 5–10 / kaum Vorteil / 4–8 / kaum Vorteil |
| **MODNet**                                                   | Apache-2.0 für „code, models, and demos“                                               | ONNX 25,9 MB (fp32), 13 MB (fp16), 6,6 MB (quantisiert), üblich 512 × 512 | Echtes Alpha, gute Haare; bekannte Schwäche: Semantik (Objekte, Arme) und Flimmern                                        | bildweise                                        | 300–600 / 100–200 / 20–50 / 40–80 / 8–20                                                  |
| **PP-MattingV2-512**                                         | PaddleSeg Apache-2.0; Gewichte nicht getrennt ausgewiesen                              | 8,95 Mio. Parameter (≈ 36 MB fp32), 512                                   | Laut Paddle bessere SAD als MODNet-MobileNetV2 (40,6 zu 50,1) bei halber Rechenlast (7,5 zu 15,7 GFLOPs)                  | bildweise                                        | etwa halb so teuer wie MODNet; ONNX-Export über paddle2onnx ist ein Risiko                |
| **Robust Video Matting**                                     | **GPL-3.0**; Gewichte ohne eigene Lizenz                                               | MobileNetV3 ≈ 15 MB, beliebige Auflösung, rekurrent                       | Sehr gut, zeitlich stabil durch ConvGRU                                                                                   | bestes Zeitverhalten                             | 150–300 / 60–120 / 15–40 / 25–50 / 6–15                                                   |
| **BiRefNet (lite, matting)**                                 | MIT / keine getrennte Angabe; Trainingsdaten u. a. P3M-10k mit unklarer Nutzungslizenz | dreistellige MB, 1024 und mehr                                            | Referenzqualität für Einzelbilder                                                                                         | bildweise                                        | Community-Bericht: etwa 0,85 s je Bild auf WebGPU. Nicht echtzeitfähig                    |
| **MatAnyone 2, SAM2Matting, VideoMaMa, CineMatte** (2025/26) | MatAnyone 2: S-Lab License 1.0, nicht kommerziell; übrige ungeklärt                    | groß, GPU-Klasse                                                          | Stand der Forschung                                                                                                       | sehr stabil                                      | Für Browser und schwache Laptops ungeeignet                                               |

**Was GPL bei RVM hier bedeutet:** Apache-2.0-Code darf in ein GPL-3.0-Werk einfließen, nicht umgekehrt. Würde VidConfer die RVM-Gewichte (oder eine daraus konvertierte ONNX-Datei) mitliefern, müsste die Auslieferung insgesamt GPL-3.0-Bedingungen erfüllen, oder man müsste sich auf die rechtlich ungeklärte Sicht stützen, Gewichte seien bloß beigelegte Daten. Beides widerspricht der Vorgabe „mit Apache-2.0 vereinbar“. RVM also nicht ausliefern; die Idee (rekurrenter Zustand) ist frei und kann bei eigenem Training genutzt werden.

**Offene Lizenzpunkte vor jeder Aufnahme:** (a) Bei PaddleSeg schriftlich klären, ob die Gewichte unter Apache-2.0 stehen und welche Bedingungen PP-HumanSeg14K hat. (b) Multiclass und Paddle-Modelle müssen selbst nach ONNX konvertiert werden; anders als heute („unveränderte Datei“) braucht es dann ein reproduzierbares Konvertierungsskript, Werkzeugversionen und beide SHA-256-Werte (Quelle und Ergebnis) im Manifest. (c) MODNet nennt seine Trainingsdaten nicht; die Lizenzerklärung der Autoren ist eindeutig, das Restrisiko ist zu dokumentieren.

**Empfohlene Kandidaten für den Vergleich:** PP-HumanSegV2-Lite und Multiclass als semantische Stufe, MODNet und PP-MattingV2 als Matting-Stufe, MediaPipe Landscape als sparsamste Stufe.

## 3. Laufzeit

- **WASM-Threads zuerst.** Heute steht `numThreads = 1`. Cross-Origin-Isolation ist gesetzt, also `min(4, hardwareConcurrency / 2)` in kleinen Räumen, 1–2 in großen Räumen, weil bis zu 29 Videodecoder dieselben Kerne brauchen. Wichtig: Jedes Gerät segmentiert nur die eigene Kamera; die Raumgröße erhöht nicht die Inferenzlast, sondern die Konkurrenz um CPU.
- **WebGPU-Provider nur für große Modelle.** Import `onnxruntime-web/webgpu`, zugehörige Laufzeitdateien vom eigenen Ursprung. Für das 0,46-MB-Modell ist WASM schneller (Übertragungskosten überwiegen; ONNX Runtime empfiehlt WASM für sehr kleine Modelle). Ablauf: Adapter prüfen, Sitzung anlegen, aufwärmen, 30 Bilder messen; bei Fehler, verlorenem Gerät oder p95 über Budget zurück auf WASM. Währenddessen Platzhalter, nie Rohbild. WebGPU ist in Chrome/Edge (Windows, macOS) seit 2023, in Firefox für Windows seit Version 141 und in Safari 26 vorhanden; Linux war Ende 2025 noch nicht überall Standard, den Stand für Dezember 2026 konnte ich nicht belegen. Deshalb immer Merkmalserkennung.
- **Vor- und Nachverarbeitung auf die GPU** (WebGL2 als Basis, unabhängig vom Inferenz-Provider): Skalieren, Guided Filter, Komposition. Das spart `getImageData` und macht Vollauflösungsfilter erst bezahlbar.
- **Quantisierung.** fp16 für WebGPU/DirectML halbiert den Download (Merkmal `shader-f16` prüfen). int8 bringt auf WASM geschätzt Faktor 1,5–2,5, verschlechtert aber Kanten und Matting; nur für die semantische Stufe und nur nach Messung.
- **Modell seltener rechnen.** Inferenz mit 8–12 Hz, Komposition mit Kamerarate. Der Guided Filter läuft in jedem Bild mit dem aktuellen Kamerabild als Leitbild und zieht eine ältere Maske an die neuen Kanten. Bei großer Bewegung (mittlere Bilddifferenz in der Maskenzone) sofort neu rechnen.
- **Adaptive Stufen** nach gemessener Inferenzzeit (gleitender Mittelwert, Hysterese) und Raumgröße:

| Stufe        | Modell                                                 | Einsatz                                   |
| ------------ | ------------------------------------------------------ | ----------------------------------------- |
| S (sparsam)  | MediaPipe Landscape oder PP-HumanSeg, 1 Thread, 5–8 Hz | mehr als 16 Personen, schwache Geräte     |
| M (Standard) | Sieger der semantischen Stufe, 2–4 Threads, 10–15 Hz   | Normalfall                                |
| L (hoch)     | zusätzlich Matting 384–512 auf WebGPU/DirectML         | bis 8 Personen und GPU-Budget eingehalten |

Die Freistellung wird nie abgeschaltet; die niedrigste Stufe senkt Rate und Auflösung. Höhere Modelle werden erst bei Bedarf geladen und vom Service Worker gecacht. Das Manifest wird von einer Datei auf eine Liste mit je eigener SHA-256 erweitert. Download-Budget: Stufe S/M zusammen unter 8 MB (mit Multiclass 16 MB), Stufe L höchstens 15 MB zusätzlich.

## 4. Nachbearbeitung über die Quick Wins hinaus

1. **Semantik begrenzt Matting:** `alpha = alpha_matting × erweiterte(semantische Maske)`. So liefert MODNet die Haare, kann aber keine Lampe mehr hinzufügen. Umgekehrt füllt die erodierte semantische Maske Löcher im Körper.
2. **Schnittmenge zweier Modelle** in unsicheren Zonen (Minimum der Wahrscheinlichkeiten) senkt Fehlalarme, kostet aber doppelte Inferenz; nur als Option für Stufe L.
3. **Kantenbewusstes Hochskalieren in voller Auflösung** (Fast Guided Filter oder Joint Bilateral als Shader), Radius abhängig von der Ausgabegröße.
4. **Zeitliche Konsistenz:** asymmetrische Glättung (schnell zu „Hintergrund“, langsam zu „Person“ nur im Kantenband), Hysterese statt fester Schwelle, bewegungsabhängiges Zurücksetzen. Optischer Fluss lohnt erst nativ.
5. **Tisch und Objekte im unteren Bild:** Ein Modell mit Konferenz-Trainingsdaten ist die eigentliche Lösung. Ergänzend: (a) Zusammenhang mit einem Kopf-/Rumpf-Anker fordern und schmale Brücken per morphologischem Öffnen kappen; (b) optional ein lernender Standbild-Hintergrund: Pixel, die lange unverändert sind und zu Sitzungsbeginn ohne Person gesehen wurden, werden abgewertet. (b) ist fehleranfällig (Kamerabewegung, stillsitzende Person), daher nur als abschaltbare Option hinter Messung.
6. **Im Zweifel Hintergrund:** Schwellen so setzen, dass unsichere Pixel verschwinden. Das entspricht dem Schutzversprechen in `SECURITY.md`.
7. **Einpassen ins neue Bild:** Farbsaum-Unterdrückung im Kantenband (Vordergrundfarbe aus dem Inneren schätzen), dezenter Light Wrap (weichgezeichneter Hintergrund scheint 2–4 Pixel in die Kante), sanfte Farb- und Helligkeitsangleichung an das Hintergrundbild. Günstig als Shader, rein kosmetisch, abschaltbar.

## 5. Bewertungsmethode

- **Testset ohne Fremdrechte, drei Teile.**
  1. _Greenscreen-Aufnahmen_ von zwei bis vier einwilligenden Personen (schriftliche Einwilligung, Widerruf möglich), per Chroma-Key exaktes Alpha, zusammengesetzt mit selbst fotografierten Büro- und Wohnräumen. Liefert echte Haar-Referenz und beliebig viele Varianten.
  2. _Echte Webcam-Clips_ (je 5–10 s, 640 × 360) der Problemfälle: Lampe/Regal neben der Schulter, Schreibtisch mit Tastatur, Stuhllehne, Brille, Kopfhörer, Hände und Tasse, Gegenlicht, schwaches Licht, dunkle Kleidung vor dunklem Hintergrund, zweite Person im Hintergrund. 100–150 Bilder von Hand maskiert; ein lokal laufendes BiRefNet darf vorschlagen, der Mensch korrigiert und gibt frei.
  3. Das vorhandene gemeinfreie NASA-Bild bleibt als Rauchtest.
- **Metriken:** IoU; Boundary-F-Maß im Kantenband; SAD und Gradientenfehler des Alphas in der Haarzone (nur Greenscreen-Teil); **Leckfläche** = Anteil echter Hintergrundpixel mit Alpha über 0,5, getrennt für das untere Bilddrittel; Flimmern = mittlere Alpha-Änderung zwischen Folgebildern abzüglich der Änderung der Referenz; Inferenzzeit p50/p95 je Provider.
- **CI:** Derselbe Worker-Code läuft mit `onnxruntime-node` oder in Playwright auf einer verkleinerten Auswahl (unter 10 MB im Repository, Rest lokal). Der Lauf schlägt fehl, wenn Leckfläche oder Boundary-F gegenüber dem eingecheckten Referenzwert um mehr als eine Toleranz schlechter werden. Zeiten werden protokolliert, aber nicht als Fehlerkriterium genutzt (CI-Rechner schwanken).
- **Manuelle Checkliste** vor jeder Freigabe, mit mindestens einer eingebauten Laptop-Kamera und einer USB-Webcam: Kopf drehen, aufstehen und setzen, Hände vor dem Körper, Gegenstand hochhalten, Stuhl drehen, Licht aus/an, Fenster im Rücken, 30er-Raum auf schwachem Gerät, Modellfehler provozieren (Platzhalter statt Rohbild).

## 6. Einführung

| Nr. | Schritt                                                                                                            | Aufwand                        | Wirkung im Browser                                        | Übertragbar auf Rust-Client       |
| --- | ------------------------------------------------------------------------------------------------------------------ | ------------------------------ | --------------------------------------------------------- | --------------------------------- |
| 1   | Quick Wins (läuft im Worktree `feature/freistellung`)                                                              | läuft                          | sofort: Kanten, Flimmern, Schärfe bis 8 Personen          | Algorithmen ja, Code nein         |
| 2   | Testset, Metriken, Messseite, CI-Prüfung                                                                           | 3–5 Tage                       | keine direkte, aber Grundlage aller Entscheidungen        | vollständig (Daten, Metriken)     |
| 3   | WASM-Threads, adaptive Stufen, Mehr-Modell-Manifest                                                                | 2–4 Tage                       | schnell: höhere Maskenrate, Spielraum für größere Modelle | Stufenlogik und Manifest ja       |
| 4   | Modellvergleich offline (Konvertierung, Lizenzklärung, Messung der fünf Kandidaten)                                | 4–6 Tage                       | Entscheidung                                              | vollständig, gleiche ONNX-Dateien |
| 5   | Sieger der semantischen Stufe als Standardmodell ausliefern, Nachweise unter `assets/models` und `licenses/models` | 2–3 Tage                       | **größter sichtbarer Sprung** (Lampe, Tisch)              | ja                                |
| 6   | Nachverarbeitung auf WebGL2, Vollauflösungsfilter, Maskenfortschreibung                                            | 4–6 Tage                       | Kanten in 720p, weniger CPU                               | Shader-Logik nach WGSL portierbar |
| 7   | WebGPU-Provider und Matting-Stufe L mit semantischer Begrenzung                                                    | 5–8 Tage                       | Haare auf guten Geräten                                   | ja, über `ort` mit DirectML       |
| 8   | Farbsaum, Light Wrap, Farbangleich                                                                                 | 2–3 Tage                       | Feinschliff                                               | ja                                |
| 9   | Nativer Pfad: `ort` (CPU, DirectML), Nachverarbeitung in wgpu                                                      | 5–8 Tage im Rahmen des Clients | keine                                                     | –                                 |
| 10  | Optional: eigenes Nachtrainieren oder Destillieren eines kleinen Modells auf eigenen Daten                         | 2–4 Wochen plus Daten          | langfristig beste Lösung für Tisch und Objekte            | ja                                |

**Hinweise zum nativen Client:** Dieselben ONNX-Dateien, dasselbe Manifest, dieselbe SHA-Prüfung. Die GUI nutzt bereits wgpu mit Direct3D 12, die Nachverarbeitung passt als WGSL-Shader in denselben Pfad. DirectML wird von Microsoft nur noch gepflegt (neue Entwicklung liegt bei Windows ML); als Beschleuniger heute brauchbar, aber hinter einer Abstraktion halten und CPU als Rückfall immer mitliefern. Denkbar ist, die CPU-Nachverarbeitung als gemeinsame Rust-Bibliothek zu schreiben und für den Browser nach WASM zu übersetzen; das lohnt erst, wenn Schritt 6 stabil ist.

**Risiken:**

- _Lizenzen:_ Gewichtslizenz bei Paddle nicht getrennt ausgewiesen; eigene Konvertierung verlangt neue Herkunftsnachweise; Trainingsdaten von MODNet unbekannt. Gegenmittel: Lizenzklärung ist Abnahmekriterium von Schritt 4, im Zweifel Multiclass (klare Apache-2.0-Modellkarte von Google).
- _Downloadgröße:_ 16 MB (Multiclass) oder 13–26 MB (MODNet) gegenüber heute 0,46 MB. Gegenmittel: Start mit Stufe S, Nachladen im Hintergrund, Cache.
- _Leistung:_ Multiclass und Matting sind auf schwachen Laptops ohne GPU zu teuer. Gegenmittel: Stufen mit Messung, nie Abschalten der Freistellung.
- _Konvertierung:_ nicht unterstützte Operatoren im WASM- oder WebGPU-Provider. Früh in Schritt 4 prüfen.
- _Erwartung:_ Auch das beste kleine Modell macht Fehler; die Aussage in `SECURITY.md` bleibt gültig.

**Was ich zuerst tun würde:** Nach dem Zusammenführen der Quick Wins sofort Schritt 2 (Testset mit Leckfläche) und Schritt 3 (Threads, Stufen), dann Schritt 4 und 5. Die beiden Beispielbilder zeigen vor allem semantische Fehler, und nur ein Modellwechsel behebt sie. Ohne Messung wäre die Modellwahl aber geraten.

## Quellen

- MediaPipe Image Segmenter, Modellübersicht: https://developers.google.com/edge/mediapipe/solutions/vision/image_segmenter
- MediaPipe Selfie Multiclass, Modellkarte (Apache-2.0, 16,4 MB, Latenzen): https://huggingface.co/litert-community/MediaPipe-ImageSegmenter-Selfie-Multiclass
- PaddleSeg (Apache-2.0): https://github.com/PaddlePaddle/PaddleSeg
- PP-HumanSeg README: https://github.com/PaddlePaddle/PaddleSeg/blob/release/2.10/contrib/PP-HumanSeg/README.md
- PaddleSeg Matting (PP-MattingV2, MODNet-Varianten): https://github.com/PaddlePaddle/PaddleSeg/blob/release/2.10/Matting/README.md
- PP-HumanSeg-Artikel: https://arxiv.org/pdf/2112.07146
- MODNet (Apache-2.0 für Code, Modelle, Demos): https://github.com/ZHKKKe/MODNet
- MODNet ONNX (Größen): https://huggingface.co/Xenova/modnet
- Robust Video Matting (GPL-3.0): https://github.com/PeterL1n/RobustVideoMatting
- BiRefNet (MIT, Varianten, Trainingsdaten): https://github.com/ZhengPeng7/BiRefNet
- BiRefNet lite auf WebGPU (Community, etwa 0,85 s je Bild): https://huggingface.co/jiabins0303/birefnet-lite-1024-webgpu
- MatAnyone 2: https://arxiv.org/abs/2512.11782 und https://pq-yang.github.io/projects/MatAnyone2
- SAM2Matting: https://arxiv.org/abs/2606.27339
- VideoMaMa: https://arxiv.org/abs/2601.14255
- ONNX Runtime Web, WebGPU-Provider: https://onnxruntime.ai/docs/tutorials/web/ep-webgpu.html
- ONNX Runtime Web, Leistungsdiagnose: https://onnxruntime.ai/docs/tutorials/web/performance-diagnosis.html
- WebGPU in den großen Browsern: https://web.dev/blog/webgpu-supported-major-browsers
- DirectML Execution Provider (Status): https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html
- `ort`-Crate: https://github.com/pykeio/ort
