# Implementierte Architektur

## Module

| Ort                                         | Verantwortung                                                                                                                                       |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `apps/web/src/App.vue`                      | Vue-3-Oberfläche, Vorschau, Galerie, Freigaben, Geräte, Gastgeberdialoge                                                                            |
| `apps/web/src/conference.ts`                | Einladungen, Sitzungsablauf, Zertifikate, Wiederverbindung, Gastgeberzustand, Warteraum, Chat- und Whiteboard-Regeln, Nachlieferung                 |
| `apps/web/src/whiteboard.ts`                | Zeichenfläche als Datenmodell außerhalb von Vue: Striche, Obergrenzen, Radierer-Treffer, Abbild                                                     |
| `apps/web/src/components/Whiteboard.vue`    | Canvas-Darstellung, Zeigereingabe, Werkzeuge, Gastgeberregel und PNG-Export                                                                         |
| `apps/web/src/media/camera.ts`              | Ausschließlich zusammengesetzte Kameraquelle und asynchroner Lebenszyklus                                                                           |
| `apps/web/src/media/segmentation.worker.ts` | Lokale WASM-Inferenz, Maskierung und vollständige Bildkomposition                                                                                   |
| `apps/web/src/media/local.ts`               | Mikrofon, geschützte Kamera und bis zu zwei bewusst gewählte Freigaben                                                                              |
| `apps/web/src/media/mesh.ts`                | Authentifizierte direkte Peer-Verbindungen, geordnete Signalisierung, Qualitätsbudgets, Chat, Whiteboard und Stummschalten über `vidconfer-control` |
| `packages/protocol`                         | Nachrichtentypen, Raumzustand, Eingabegrenzen, Chat- und Whiteboard-Nachrichtenform und JOSE-Authentifizierung                                      |
| `apps/server`                               | HTTP, WebSocket-Vermittlung und SQLite-Raumablage; keine Medienverarbeitung, keine Chat- und keine Whiteboard-Inhalte                               |
| `assets/models`, `licenses`                 | Fixiertes Modell, Herkunft, Prüfsummen und Lizenznachweise                                                                                          |
| `deploy`                                    | Eigener HTTPS-/Vermittlungs-/STUN-Betrieb                                                                                                           |

Vue erhält Zustandsänderungen der Bedienung und gedrosselte lokale Verarbeitungswerte, keine einzelnen Videobilder. WebRTC, Videoelemente und die Verarbeitung im Worker bleiben vom reaktiven Oberflächenzustand getrennt.

## Medien

Jedes Teilnehmergerät verbindet sich mit allen anderen zugelassenen Teilnehmern. 30 Personen erzeugen 435 paarweise Peer-Verbindungen. Pro Gerät werden bis zu 29 Empfänger bedient. Ein Kamera-Bitratenbudget von 100 kbit/s bedeutet deshalb etwa 2,9 Mbit/s Video-Upload; 500 kbit/s etwa 14,5 Mbit/s. Hinzu kommen Audio, Protokollaufwand und gegebenenfalls Freigaben.

Ausgeschaltetes Mikrofon: Kamera-Budget 100 kbit/s, höchstens 8 Bilder/s und Ziel 320 × 180. Eingeschaltetes Mikrofon: Budget 500 kbit/s, bis zu 20 Bilder/s und bis zu 1280 × 720. Bei mehr als acht Teilnehmern werden zunächst höchstens 5 Bilder/s im kleinen Profil und 640 × 360 mit höchstens 12 Bildern/s im größeren Profil verwendet. Das sind Obergrenzen beziehungsweise Zielgrößen; der Browser kann geringer auflösen oder weniger Bilder senden. Native Ressourcen, Browserregeln und Netzwerkbedingungen bestimmen die tatsächlich erreichten Werte.

Die Kamera wird schon vor dem WebRTC-Sender in der Zielgröße zusammengesetzt und ausgegeben. Dadurch müssen 29 Sender nicht jedes kleine Videobild erneut aus einer 720p-Quelle herunterskalieren. Freistellung und Hintergrund bleiben auch beim Größenwechsel vor der Ausgabe verpflichtend.

Bei mehr als 16 Teilnehmern und mehr als vier offenen Mikrofonen greift eine zusätzliche sparsame Stufe: 320 × 180, höchstens 5 Bilder/s und 60 kbit/s bei ausgeschaltetem Mikrofon; 384 × 216, höchstens 6 Bilder/s und 180 kbit/s bei eingeschaltetem Mikrofon. Bei mehr als zwölf offenen Mikrofonen sinken diese Budgets auf 2 beziehungsweise 3 Bilder/s und 40 beziehungsweise 120 kbit/s. Damit bleiben alle Kameras sichtbar und offene Mikrofone erhalten weiterhin größere Bilder. Die Segmentierung bekommt unabhängig davon mindestens die räumliche Detailstufe des 256er-Modells, soweit die Kameraquelle das ermöglicht. Das kleine Bild behält beim Wechsel der Laststufe seine Größe, damit nicht alle stummen Kameras gleichzeitig neue Schlüsselbilder erzeugen müssen.

Freigaben erhalten separate Videotracks mit einem Budget bis 1,2 Mbit/s und 10 Bildern/s je Empfänger. Kamera und Freigaben sind getrennte Quellen. Das Beenden einer Freigabe wählt nie automatisch eine andere Quelle aus. Audio bekommt ein kleines getrenntes Budget; Mikrofon-Stummschaltung reduziert die tatsächlich aktive Kameraqualität bereits am Sender.

## Whiteboard

Die Zeichenfläche hat ein festes Seitenverhältnis von 16:9 und Koordinaten von 0 bis 10 000 auf beiden Achsen; jedes Gerät rechnet sie in seine Canvas-Größe um (höchstens doppelte Pixeldichte). Striche liegen in einem eigenen Datenmodell außerhalb des reaktiven Vue-Zustands. Vue erhält nur Zähler (Striche, eigene Striche, voll, Aktivität), Regel und Ansagen. Die Komponente zeichnet neue Punkte schrittweise auf das Canvas und malt die ganze Fläche nur nach Entfernen, Löschen oder Größenänderung neu; gebündelt per `requestAnimationFrame`, mit einem kurzen Zeitgeber für Hintergrund-Tabs.

Beim Zeichnen sammelt der Absender Punkte (Bewegungen unter 6 Einheiten entfallen) und sendet etwa alle 80 ms einen Teil mit höchstens 64 Punkten an alle direkt verbundenen Teilnehmer. Bei 60 Zeigerereignissen pro Sekunde sind das rund 12 Nachrichten zu je etwa 150 Byte, also rund 2 KB/s je Empfänger und zeichnender Person, bei 29 Empfängern etwa 0,5 Mbit/s Upload, nur während gezeichnet wird. Längere Striche gehen nach 1000 Punkten nahtlos in einen neuen Strich über.

Öffnet sich ein Datenkanal, zum ersten Mal oder nach einem Abbruch mit neuer Verbindung, übergeben beide Seiten einander ihre eigenen Striche; der Urheber steht über den Kanal fest. Ein später Beitretender fragt zusätzlich nach der ganzen Fläche, auch nach Strichen von Teilnehmern, die gegangen sind oder zu denen kein direkter Kanal besteht: zuerst den Gastgeber, ohne Gastgeberkanal 2,5 Sekunden nach dem ersten offenen Kanal einen Gast (nur unter der Regel „Alle“), nach 6 Sekunden ohne Antwort den nächsten. Nach 20 Sekunden verschwindet der Ladehinweis; weitergegeben wird die Fläche erst, wenn sie vollständig ist. Wer als Erster im Raum ist, hat die Fläche bereits. Die Antwort umfasst bei voller Fläche (40 000 Punkte) etwa 10 Nachrichten zu höchstens 60 000 Zeichen, zusammen rund 0,5 MB; die Listen der verbundenen Urheber kommen zusammen noch einmal höchstens auf diese Größe.

## Auslieferung

Vite erstellt statische App-Dateien und den Worker. Modell und WASM liegen im Release auf demselben Ursprung; Modellbytes werden gegen das ausgelieferte Manifest geprüft. Für den Betrieb werden Dateien vorkomprimiert. Der Service Worker cached ausschließlich eigene öffentliche App-/Laufzeit-/Modelldateien, keine API-Antworten oder Zugangsdaten. Neue Worker warten regulär auf das Ende der alten App-Sitzungen.

Der Node-Dienst hält aktive Sockets im Speicher und speichert Raumdaten in SQLite. Ein Serverneustart erfordert neue Signalisierung, aber keine zentrale Medienwiederherstellung. Der Gastgeber muss zur erneuten Autorisierung verfügbar sein. Caddy terminiert HTTPS; coturn läuft standardmäßig ausschließlich als STUN-Helfer. Optional (`TURN_SECRET`/`TURN_URLS`) gibt der Server authentifizierten Raummitgliedern in `hello` zeitlich begrenzte TURN-REST-Zugangsdaten für einen eigenen coturn-Relay; andere TURN-Angaben werden in Server und Browser abgewiesen.

## Offene Abnahme

Die Architektur setzt die gewünschte reine P2P-Verteilung um. Ihre Eignung für 30 Kameras auf allen Referenzgeräten bleibt ein Mess- und Abnahmethema. Ein erfolgreiches lokales Browserexperiment ist keine Zusage für Mobilgeräte oder restriktive Internetanschlüsse. Eine zusätzliche SFU oder ein TURN-Fallback wurde nicht eingeführt.
