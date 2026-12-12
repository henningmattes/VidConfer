# Lokal ausgeliefertes Hintergrundmodell

`selfie-segmentation.onnx` ist die unveränderte FP32-ONNX-Datei aus
`onnx-community/mediapipe_selfie_segmentation`, festgeschrieben auf Revision
`be49485c8e027524be38591817fc5cd31bd9d00e`. Sie ist 462.352 Bytes groß.

SHA-256:

```text
3241ac4ad8aa35bdaf33946776db29f7c283a413aa0b0dacb9483594b4531aad
```

## Laden und Vorverarbeitung

Die Anwendung liefert diese Datei zusammen mit ONNX Runtime Web/WASM vom eigenen
Ursprung aus. Die URLs in den Nachweisdateien sind Bezugsquellen für Entwickler,
keine Laufzeit-Abhängigkeiten. MediaPipe und Transformers.js sind nicht erforderlich.
Vor dem Erzeugen einer Sitzung muss die Anwendung die SHA-256-Prüfsumme kontrollieren.

1. Einen Bildausschnitt auf 256 × 256 Pixel bringen. Die Upstream-Konfiguration
   (`preprocessor_config.json`) und MediaPipe strecken das ganze Bild; die
   Modellkarte nennt nur „256 × 256 × 3“. VidConfer streckt nicht: Es skaliert
   einen etwa quadratischen Ausschnitt um die Person unverzerrt hinein und füllt
   den Rest mit wiederholten Randpixeln. Auf synthetischen Szenen mit exakter
   Referenzmaske war das deutlich genauer als das gestreckte 16:9-Bild (siehe
   `docs/VERIFICATION.md`). Die Maske wird exakt auf denselben Ausschnitt
   zurückgerechnet.
2. Ein `Float32Array` mit `3 * 256 * 256` Werten anlegen: zuerst die vollständige
   rote Ebene, danach grün und blau. Jeden 8-Bit-Kanalwert durch 255 teilen.
   Keine Mittelwertsubtraktion, keine Standardabweichungsnormalisierung.
3. `pixel_values` als `float32`-Tensor `[1, 3, 256, 256]` übergeben.
4. `alphas` ist bereits eine Vordergrundwahrscheinlichkeit in `[0, 1]`, Form
   `[1, 1, 256, 256]`. Keine zusätzliche Sigmoid- oder Softmax-Funktion anwenden.
5. Die Maske mit dem Kamerabild als Leitbild auf Ausgabegröße verfeinern und lokal
   mit dem gewünschten Hintergrund zusammensetzen. Ausschließlich das fertige Bild darf
   in den Canvas-Ausgabestream gelangen. Bei Fehlern einen Platzhalter verwenden.

`model-manifest.json` enthält die maschinenlesbaren Angaben. `inspection.json`
enthält die tatsächlich geprüften Tensorformen, Operatoren und Inferenzbefunde.
Der Batch-Dimension im ONNX-Graph ist dynamisch; VidConfer verwendet immer Batch 1.

## Prüfung und Grenzen

Der vollständige ONNX-Checker war erfolgreich. ONNX Runtime CPU 1.31.1 führte
drei uniforme Testbilder und ein menschliches Beispiel aus der Upstream-Dokumentation
erfolgreich aus. Alle Ausgaben waren endlich. Das menschliche Beispiel erzeugte
Werte zwischen 0 und 1 und 30.811 Pixel oberhalb 0,5. Das Beispielbild wurde nicht
im Projekt gespeichert. Diese Prüfung ersetzt weder die Browser/WASM-Prüfung noch
die Qualitäts- und Leistungsprüfung auf echten Teilnehmergeräten.

Das Modell kann bei Haaren, Händen, mehreren Personen, schlechten Lichtverhältnissen
und Bewegung Fehler machen. Eine angewendete Personenmaske ist kein mathematischer
Nachweis, dass jeder Hintergrundpixel entfernt wurde. Der verbindliche technische
Schutz ist, niemals den unverarbeiteten Kamerastream an WebRTC anzuschließen.

## Herkunft und Lizenz

Die ursprüngliche Google-Modellkarte nennt Apache-2.0. Die ONNX-Repositorykarte
deklariert dieselbe Lizenz. Die Karte, die Upstream-Konfigurationen, der vollständige
Lizenztext und die Google-Modellkarte sind unter `licenses/models/` mit ausgeliefert.
Die ONNX-Datei wurde durch VidConfer nicht konvertiert oder verändert.

Die Upstream-Repositorydateien enthalten kein vollständiges Konvertierungsskript.
Dieser Nachweis dokumentiert die veröffentlichten Lizenzangaben und die exakten
Dateien; er behauptet keine unabhängig rekonstruierte Tensor-für-Tensor-Konvertierung
aus einem bestimmten ursprünglichen TFLite-Checkpoint.
