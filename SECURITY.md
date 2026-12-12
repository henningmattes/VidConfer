# Sicherheit von VidConfer

## Schutz und Vertrauensgrenzen

VidConfer überträgt Audio, bearbeitetes Video und Bildschirmfreigaben direkt zwischen Teilnehmergeräten mit WebRTC-DTLS-SRTP. Die Implementierung verwendet keine SFU und keinen TURN-Medienrelay. Das Einladungspasswort dient als zusätzliche Zugangskontrolle beim eigenen Vermittlungsdienst und ersetzt keine kryptografische Teilnehmerauthentifizierung.

Der Teilnehmerlink enthält im Fragment eine zufällige 256-Bit-Einladungsberechtigung, ein getrenntes Zugangstoken des Vermittlungsdienstes und den öffentlichen Gastgeber-Schlüssel. Der Gastgeberlink enthält zusätzlich die private Gastgeberberechtigung. Das Fragment wird bei einem gewöhnlichen HTTP-Aufruf nicht an den Webserver gesendet. Beim Kopieren einer Teilnehmer-Einladung werden Gastgeberrechte ausdrücklich nicht übernommen.

Die Anwendung erzeugt pro Beitritt einen eigenen ECDSA-P-256-Schlüssel und eine zufällige Sitzungskennung. Der Gastgeber prüft einen kurzlebigen HS256-Einladungsnachweis und stellt anschließend ein ES256-signiertes Teilnehmerzertifikat für Raum, Teilnehmer, Sitzung, Anzeigename, Rolle, öffentlichen Schlüssel, Raumzustand und Raumablaufzeit aus. Das Zertifikat gilt höchstens fünf Minuten und wird bei verfügbarem Gastgeber erneuert. Anzeigenamen bestätigen keine reale Identität.

Vor dem Erstellen einer Peer-Verbindung weist die Gegenstelle ihren privaten Sitzungsschlüssel durch eine ES256-signierte Nachricht nach. SDP einschließlich sämtlicher DTLS-Fingerprints und ICE-Nachrichten werden signiert und an Raum, beide Teilnehmer, beide Sitzungen, Zweck, Ablaufzeit und Sequenz gebunden. Versand, Verifikation und SDP-Verarbeitung werden geordnet. Der Browser bindet anschließend DTLS-SRTP an den authentifizierten Fingerprint. Nur bearbeitete Kameratracks mit internem Herkunftsnachweis werden an einen Sender übergeben.

Die Implementierung verwendet JOSE/JWS/JWT und Web Crypto; sie erfindet keine eigenen Verschlüsselungsprimitive. **Diese anwendungsspezifische Kombination ist nicht unabhängig auditiert.** Automatisierte Tests ersetzen keine unabhängige Protokoll- und Implementierungsprüfung.

## Erneuerung, Sperren und Entfernen

Eine bestehende Medienverbindung kann bei Ausfall von Vermittlung oder Gastgeber weiterlaufen. Neue Verbindungen benötigen eine gültige Teilnahmeberechtigung. Abgelaufene Zertifikate dürfen nur zusammen mit einem frischen privaten Schlüsselbesitznachweis zur erneuten Genehmigung durch den verfügbaren Gastgeber verwendet werden; sie autorisieren selbst keine neue Peer-Verbindung.

Beim Entfernen werden Teilnehmerkennung und Zertifikatsidentität über ihre feste Bindung an diese Kennung gesperrt, Zugangstoken und Einladungsgeheimnis erneuert und bestehende Verbindungen zu diesem Teilnehmer geschlossen. Gastgeberaktionen werden signiert und über Vermittlung sowie bereits authentifizierte verschlüsselte WebRTC-Datenkanäle verbreitet. Das neue Einladungsgeheimnis wird ausschließlich an verbleibende Teilnehmer über die verschlüsselten Datenkanäle gegeben. Der Vermittlungsdienst sieht dieses Geheimnis nicht. Die signierte Entfernung enthält das neue Zugangstoken lesbar; der Vermittlungsdienst leitet sie deshalb nur an den Gastgeber und an Teilnehmer mit einer vom Gastgeber signierten, nicht gesperrten Zulassung weiter. Dazu zählen auch gerade erst zugelassene Gäste und Gäste, die nach einer Netzunterbrechung mit Besitznachweis zurückkehren. Die entfernte Person erhält lediglich einen Hinweis ohne Zugangsdaten. Vermittlungsverbindungen ohne Zulassung durch den Gastgeber werden geschlossen und müssen sich mit dem aktuellen Zugangstoken neu anmelden. Eine Anmeldung, die während einer Entfernung noch geprüft wird, wird vor der Aufnahme erneut gegen das aktuelle Zugangstoken und die Sperrliste geprüft.

Meldet sich ein Gerät nach einer Netzunterbrechung erneut an, während der Vermittlungsdienst die alte Verbindung noch für offen hält, ersetzt die neue Verbindung die alte nur mit einem frischen Besitznachweis des Sitzungsschlüssels. Ohne diesen Nachweis wird die Anmeldung abgewiesen und vom Browser später automatisch wiederholt.

Alte Gastgeberlinks werden nach einer solchen Rotation bei HTTP- und WebSocket-Zugang abgewiesen. Aktuelle Gastgeberlinks stellen den vollständigen aktuellen Raumzustand wieder her. Widerrufe werden nicht durch einen gleich alten widersprüchlichen Zustand zurückgenommen; ausgehende Verwaltungsaktionen sind serialisiert.

Ein böswilliger Vermittler kann Zustandsnachrichten unterdrücken, Teilnehmer isolieren und Verbindungen verhindern. Eine sofortige, weltweit konsistente Entfernung während einer Netzpartition wird nicht zugesagt. Kurzlebige Zertifikate und direkte Verbreitung von Gastgeberaktionen begrenzen diesen Fall, sind aber kein Konsensprotokoll. Neue Beitritte und Genehmigungen benötigen den verfügbaren Gastgeber.

## Warteraum

Der Warteraum ändert nur, wann der Browser des Gastgebers eine Teilnahmeberechtigung ausstellt. Diese Entscheidung trifft ausschließlich dieser Browser; der Vermittlungsdienst leitet Zulassungsanfragen weiter, kann aber selbst niemanden zulassen. Ob der Warteraum eingeschaltet ist (`waitingRoom`) und welche Chat-Regel gilt (`chat`), ist Teil des Raumzustands, den der Gastgeber in Verwaltungsnachrichten und Teilnehmerzertifikaten signiert. Ältere Zustände ohne diese Felder bleiben gültig und bedeuten „kein Warteraum“ und „Alle dürfen schreiben“.

Zu jeder Verwaltungsnachricht signiert der Gastgeber zusätzlich den reinen Raumzustand (`VC-STATE`). Nur diese Kopie speichert der Server, denn anders als eine Entfernung enthält sie kein lesbares Zugangstoken. Nach einem Neuladen oder mit dem Gastgeberlink auf einem anderen Gerät prüft der Gastgeberbrowser die Signatur selbst; der Server kann die Einstellung deshalb nicht verändern. Er kann allerdings einen älteren, ebenfalls signierten Zustand vorlegen oder den signierten Zustand zurückhalten. Im selben Browser-Tab gilt mindestens der dort zuletzt signierte Zustand. Auf einem Gerät ohne gespeicherten Zustand ist ein solcher Rückgriff nicht erkennbar, bis verbundene Teilnehmer mit ihren Zertifikaten den neueren Zustand übermitteln. Räume, die nur eine ältere Version verändert hat, besitzen keinen signierten Zustand. Dort übernimmt der Gastgeber den gemeldeten Zustand wie bisher, jedoch nur Sperre, Ende und Entfernungen, ohne Warteraum- und Chat-Einstellung und nie über den im Tab gespeicherten Stand hinaus.

Gäste, die der Gastgeber in dieser Sitzung bereits zugelassen hat (gleiche Teilnehmerkennung, Sitzung und Sitzungsschlüssel), und Erneuerungen mit Besitznachweis eines früheren Zertifikats umgehen den Warteraum. Ein neu geladener Gästebrowser erzeugt eine neue Sitzung und wartet erneut. Der Hinweis „Warteraum“ und die Ablehnung sind nicht signiert. Der Server leitet sie nur vom Socket des Gastgebers weiter und nur an Verbindungen, die der Gastgeber nicht zugelassen hat; Gäste erhalten auf solche Nachrichten einen Protokollfehler. Eine Ablehnung beendet die Vermittlungsverbindung endgültig, entfernt aber nie einen zugelassenen Teilnehmer. Dafür bleibt die signierte Entfernung zuständig. Ein böswilliger Vermittler konnte Gäste schon bisher abweisen; einlassen kann er sie auch mit Warteraum nicht.

## Chat

Chatnachrichten laufen ausschließlich über die authentifizierten, DTLS-verschlüsselten WebRTC-Datenkanäle direkt zu den gerade verbundenen Teilnehmern. Der Vermittlungsdienst sieht weder Inhalte noch einzelne Nachrichten; es gibt keinen Verlauf und keine Nachlieferung. Empfänger übernehmen Absender, Anzeigenamen und Rolle ausschließlich aus dem vom Gastgeber signierten Zertifikat der Gegenstelle. Sie akzeptieren nur Nachrichten mit genau Kennung, Zeitstempel und Text; Angaben zu Absender, Name oder Rolle machen eine Nachricht ungültig. Der Text ist auf 2000 Zeichen begrenzt, Steuer- und Bidi-Steuerzeichen werden entfernt, und die Oberfläche zeigt ihn als reinen Text an. Jeder Empfänger setzt die signierte Chat-Regel selbst durch und nimmt je Absender höchstens 8 Nachrichten in 10 Sekunden an. Löschungen signiert der Gastgeber (`VC-CHAT-DELETE`); jeder Empfänger prüft sie und gibt sie einmal an andere direkt verbundene Teilnehmer weiter.

Grenzen: Ein veränderter Client kann empfangene Nachrichten behalten oder Löschungen ignorieren. Eine Löschung entfernt die Anzeige auf kooperierenden Geräten, nicht bereits gelesene oder kopierte Inhalte. Ein veränderter Client kann auch gegen die Chat-Regel senden; die übrigen Geräte zeigen solche Nachrichten nicht an. Nachrichten erreichen nur Teilnehmer, zu denen gerade eine direkte Verbindung besteht. Weicht die Uhr des Absenders um mehr als zwei Minuten ab, zeigt der Empfänger die Empfangszeit.

## Hintergrund- und Geräteschutz

Die Kamerakette ist Kamera → lokales ONNX-Modell → Maske und Hintergrund → fertige Canvas-Videoquelle → WebRTC. Die ursprüngliche Kameraquelle wird weder an WebRTC noch an die sichtbare Vorschau gehängt. Bis zur Bereitschaft und bei Fehlern wird ein Platzhalter angezeigt beziehungsweise die Kamera ausgeschaltet. Ein Modellfehler führt nie zu einer Rückkehr zur unbearbeiteten Kamera.

Auch bei verzögerten Kamera-/Mikrofon-/Fensterberechtigungen, Gerätewechsel und Verlassen müssen veraltete asynchrone Ergebnisse geschlossen und ihre Tracks gestoppt werden. Automatische Freistellung kann Konturfehler enthalten und ist keine mathematische Garantie, dass jeder Hintergrundpixel erkannt wird.

## Server, Daten und Netzwerk

- Der Server speichert nur Raumdaten, Ablaufzeit, öffentliche Gastgeber-Schlüssel, Zustand samt dessen vom Gastgeber signierter Kopie, gehashte Zugangstoken und gesalzene scrypt-Passworthashes. Chatnachrichten erreichen ihn nie.
- Private Signaturschlüssel und das Einladungsgeheimnis verbleiben auf Endgeräten. Die Berechtigungen im Link sind selbst Geheimnisse und müssen entsprechend behandelt werden.
- Keine Medienaufzeichnung, Cloud-Inferenz, Telemetrie, Fehlerberichterstattung, externen CDNs, Schrift- oder Modellabrufe im Teilnehmerbetrieb.
- Origin-Prüfung für zustandsändernde HTTP-Anfragen und WebSockets, begrenzte Payloads, Backpressure, Authentifizierungsfristen, Teilnehmer-/Raumgrenzen und begrenzte Anmeldeversuche.
- Keine Zugangslinks, Passwörter, Schlüssel, SDP-Inhalte oder ICE-Adressen in Anwendungslogs. Diagnosewerte im Browser bleiben lokal.
- Eigener STUN ausschließlich für Verbindungshilfe. Direkte Verbindungen können anderen Teilnehmern die öffentliche IP-Adresse zeigen. STUN und Vermittlung sehen notwendige Netzwerkmetadaten.

Ein kompromittierter Server, der veränderten Browsercode ausliefert, kann dessen Geheimnisse auslesen. Browser-E2EE schützt nicht automatisch gegen manipulierte Clientsoftware oder ein kompromittiertes Endgerät. Kontrollierte Releases, fixierte Abhängigkeiten, Hashnachweise und ein gesicherter Auslieferungsweg bleiben erforderlich. Betriebssystem- oder Browserfunktionen außerhalb der Anwendung liegen außerhalb ihrer Telemetriekontrolle.

## Prüfung und Meldungen

Tests umfassen manipulierte Fingerprints/ICE, falsche Schlüssel/Räume/Sitzungen/Zwecke, Ablaufzeiten, Teilnehmergrenzen, Passwortfehler, geschützte Kameraquellen, Modellausfälle, Fensterfreigaben und Wiederverbindung, außerdem Warteraum-Entscheidungen von Gast-Sockets, gefälschte und abweichende signierte Raumzustände, gefälschte Gastgeber-Chatnachrichten, -Löschungen und -Chat-Regeln sowie umgangene Schreibrechte. Weitere Regressionen und der genaue Stand stehen in `docs/VERIFICATION.md`.

Vor einer öffentlichen Produktivfreigabe sind eine unabhängige Prüfung dieser Vertrauensgrenzen und echte Geräte-/Netztests erforderlich. Sicherheitslücken bitte vertraulich über „Report a vulnerability“ im Reiter „Security“ des Repositories https://github.com/henningmattes/VidConfer melden (GitHub Private Vulnerability Reporting), nicht in öffentlichen Issues. Keine Einladungslinks, Passwörter oder Schlüssel in Issues oder Meldungen schreiben.

Standards: [JWS](https://www.rfc-editor.org/rfc/rfc7515), [JWT Best Practices](https://www.rfc-editor.org/rfc/rfc8725), [WebRTC-Sicherheitsarchitektur](https://www.rfc-editor.org/rfc/rfc8827).
