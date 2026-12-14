# VidConfer

Selbst hostbare Videokonferenzen mit Vue 3 und WebRTC: ohne Konten, mit Einladungslinks, optionalem Konferenzpasswort, lokaler Personenfreistellung und direkt verschlüsselten Medienverbindungen. Optional bietet der Betreiber einen Servermodus an, in dem die Medien Ende-zu-Ende-verschlüsselt über eine eigene SFU laufen und Teilnehmer die IP-Adressen der anderen nicht sehen.

Teilnehmer öffnen ausschließlich einen Link. Sie installieren weder Node.js noch Modelle oder Entwicklerwerkzeuge. Die Anwendung kann zusätzlich als PWA mit eigenem App-Symbol verwendet werden.

## Lokal starten

Voraussetzung für Entwicklung und den **Serverbetreiber**: Node.js 24 oder neuer, vorzugsweise eine unterstützte Node.js-LTS-Version, und npm.

```sh
npm ci --ignore-scripts
npm run build
npm start
```

Anschließend **http://localhost:4310** öffnen. Die gebauten Dateien liegen bereits unter `apps/web/dist` und `dist/server`, wenn das Projekt zuvor gebaut wurde; dann genügt `npm start`.

Für die Entwicklung mit automatischem Neuladen:

```sh
npm run dev
```

Die Oberfläche öffnet man unter **http://localhost:5173**. Node.js vermittelt auf Port 4310. Produktionskamerazugriff benötigt HTTPS; localhost ist für lokale Browsertests erlaubt. Das Öffnen von `index.html` als lokale Datei ersetzt den Server nicht.

## Eine Konferenz durchführen

1. „Konferenz starten“ wählen, Titel und gegebenenfalls Passwort festlegen. Auf Wunsch „Warteraum“ ankreuzen.
2. Einladungslink kopieren und an Teilnehmer weitergeben. Den persönlichen Gastgeberlink privat sichern.
3. Anzeigenamen eingeben, auf Wunsch Kamera und Mikrofon einschalten und „Jetzt beitreten“ wählen.
4. Unter „Geräte & Hintergrund“ Kamera, Mikrofon, Kameraauflösung („Auto“ oder 360p, 540p, 720p), Hintergrundfarbe oder ein eigenes lokales Hintergrundbild wählen.
5. Am Desktop über „Bildschirm teilen“ einen Monitor oder ein Fenster freigeben. „Weiteres Fenster“ fügt eine zweite gleichzeitige Freigabe hinzu.
6. Über „Chat“ Textnachrichten an alle verbundenen Teilnehmer schreiben.
7. Über „Whiteboard“ gemeinsam auf einer Zeichenfläche zeichnen.
8. Über das Mikrofonsymbol einer anderen Person (Galerie oder Teilnehmerliste) deren Ton nur für sich stummschalten; als Gastgeber auch ihr Mikrofon für alle ausschalten.

Der Gastgeber muss für neue Teilnahmen und die Erneuerung von Teilnahmeberechtigungen erreichbar sein. Bereits hergestellte Medienverbindungen laufen unabhängig von seiner Medienvermittlung weiter. Er kann den Raum sperren, Teilnehmer entfernen, einen Warteraum nutzen, Chat und Whiteboard steuern, Mikrofone ausschalten und die Konferenz für alle beenden.

### Warteraum

Ist der Warteraum eingeschaltet, lässt der Browser des Gastgebers neue Teilnehmer nicht mehr automatisch zu. Wartende erscheinen in der Teilnehmerliste unter „Warteraum“ mit Anzeigenamen und Uhrzeit; „Zulassen“, „Ablehnen“ und „Alle zulassen“ entscheiden. Ein Hinweis und eine Zahl an „Teilnehmer“ machen auf neue Wartende aufmerksam. Wartende sehen, dass sie auf den Gastgeber warten. Abgelehnte erhalten eine Meldung und versuchen es nicht erneut.

Mit einer neuen Sitzung könnte ein Abgelehnter mit demselben Link wieder anklopfen. Dafür gibt es „Ablehnen und Link erneuern …“: Nach einer Rückfrage wird der Gast abgelehnt und der Einladungslink erneuert. Der bisherige Link gilt danach nicht mehr, auch nicht für die übrigen Wartenden; sie erhalten einen Hinweis. Wer schon in der Konferenz ist, bleibt verbunden und bekommt den neuen Link; „Einladen“ und „Link kopieren“ liefern ihn. Wartende belegen keinen der 30 Plätze, sondern ein eigenes Kontingent von 30 Verbindungen je Raum; ist es voll, versucht es der Browser des Gastes automatisch erneut.

Der Schalter „Warteraum“ in der Teilnehmerliste ändert die Einstellung während der Konferenz. Beim Ausschalten werden alle gerade Wartenden zugelassen. Ist der Raum gesperrt, kommt niemand herein, auch nicht aus dem Warteraum; die Teilnehmerliste weist darauf hin. Bereits zugelassene Teilnehmer kommen nach einer Netzunterbrechung, bei der Erneuerung ihrer Berechtigung und nach einem Neuladen des Gastgebers ohne Warteraum und mit ihrem bisherigen Namen zurück. Wer selbst die Seite neu lädt, tritt mit einer neuen Sitzung bei und wartet erneut. Die Einstellung gehört vom Anlegen an zum vom Gastgeber signierten Raumzustand. Sie bleibt nach dem Neuladen und bei der Wiederherstellung mit dem Gastgeberlink auf einem anderen Gerät erhalten, auch wenn der Gastgeber dort zum ersten Mal beitritt. Liefert der Vermittlungsdienst keinen signierten Zustand, etwa bei Räumen aus einer älteren Version, zeigt die Vorschau des Gastgebers einen Hinweis, Warteraum, Chat und Whiteboard zu prüfen.

### Chat

Der Chat sendet Nachrichten mit höchstens 2000 Zeichen über die verschlüsselten direkten Datenkanäle an alle gerade verbundenen Teilnehmer. Der Vermittlungsdienst sieht keine Inhalte, und nichts wird gespeichert. Wer später beitritt, sieht keine früheren Nachrichten. Angezeigt wird der vom Gastgeber bestätigte Anzeigename; Nachrichten des Gastgebers tragen die Markierung „Gastgeber“. Eine Zahl am Knopf „Chat“ zeigt ungelesene Nachrichten, Bildschirmleser lesen neue Nachrichten vor. Enter sendet, Umschalt+Enter beginnt eine neue Zeile, Escape schließt den Chat.

Der Gastgeber legt im Chat fest, wer schreiben darf („Alle“, „Nur Gastgeber“, „Aus“), und kann jede Nachricht für alle löschen. Jedes empfangende Gerät setzt diese Regeln selbst durch. Jeder kann höchstens 8 Nachrichten in 10 Sekunden senden. Ist gerade niemand direkt verbunden, wird eine Nachricht nicht gesendet, und der Entwurf bleibt stehen.

### Whiteboard

„Whiteboard“ in der Werkzeugleiste öffnet eine gemeinsame Zeichenfläche im Freigabebereich, neben eventuellen Bildschirmfreigaben. Jeder öffnet und schließt sie nur für sich; der Inhalt ist für alle derselbe. Werkzeuge: Stift in fünf Farben und zwei Stärken, Radierer und „Rückgängig“ für die eigenen Striche sowie „Als PNG exportieren“ (nur die Zeichenfläche, 1920 × 1080 Pixel, auf dem eigenen Gerät erzeugt). Striche gehen schon während des Zeichnens in kleinen Paketen über die verschlüsselten direkten Datenkanäle an alle verbundenen Teilnehmer. Der Vermittlungsdienst sieht nichts davon, und nichts wird gespeichert. Wer später beitritt, erhält die aktuelle Zeichenfläche von einem verbundenen Teilnehmer, bevorzugt vom Gastgeber; nach einer unterbrochenen Verbindung übergeben sich die Geräte ihre Striche erneut. Ist das Whiteboard geschlossen, zeigt „neu“ am Knopf neue Zeichnungen an. Alle Knöpfe sind mit der Tastatur bedienbar; Strg+Z nimmt den eigenen letzten Strich zurück, Escape schließt das Whiteboard. Bildschirmleser hören, wenn der Gastgeber alles löscht oder die Zeichenregel ändert.

Der Gastgeber legt im Whiteboard fest, wer zeichnen darf („Alle“, „Nur Gastgeber“, „Aus“), und kann mit „Alles löschen“ nach einer Rückfrage die Fläche für alle leeren. Bei „Aus“ zeichnet niemand, auch nicht der Gastgeber, und Gäste können das Whiteboard nicht öffnen; die Striche bleiben für ein späteres Einschalten erhalten. Jedes empfangende Gerät setzt diese Regeln selbst durch. Die Fläche fasst höchstens 1500 Striche mit zusammen 40 000 Punkten; ist sie voll, sagt die Oberfläche das, bis Striche entfernt werden oder der Gastgeber alles löscht. Striche entfernter Teilnehmer verschwinden mit ihnen.

### Stummschalten

Ein Klick auf das Mikrofonsymbol einer anderen Person, in ihrer Kachel oder in der Teilnehmerliste, öffnet ein kleines Menü. Es lässt sich mit der Tastatur bedienen: Enter oder Pfeil nach unten öffnet es, die Pfeiltasten wählen, Escape schließt es.

- „Nur für mich stummschalten“ kann jeder wählen. Dann spielt nur das eigene Gerät den Ton dieser Person nicht mehr ab; niemand erfährt davon, und die anderen hören sie weiter. Ein Lautsprechersymbol an ihrem Mikrofonsymbol zeigt das an. „Für mich wieder hörbar machen“ hebt es auf.
- „Für alle stummschalten“ sieht nur der Gastgeber, und nur solange das Mikrofon der Person an ist. Ihr eigenes Gerät schaltet das Mikrofon dann aus, als hätte sie selbst darauf geklickt; alle sehen es aus. Sie erhält den Hinweis „Der Gastgeber hat dein Mikrofon stummgeschaltet.“, auch für Bildschirmleser, und kann es jederzeit selbst wieder einschalten. Einschalten kann der Gastgeber fremde Mikrofone nicht.
- „Alle stummschalten“ in der Teilnehmerliste schaltet die Mikrofone aller Gäste aus, nicht das des Gastgebers.

Die Bitte geht nur über die direkten Datenkanäle. Ist die Person gerade nicht direkt verbunden, sagt die Oberfläche dem Gastgeber, dass nichts gesendet wurde. Geräte mit einer älteren Version der App ignorieren die Bitte; ihr Mikrofon bleibt dann sichtbar an.

Beim Entfernen wird die Einladung erneuert. **Danach ist nur der aktuelle Gastgeberlink wiederherstellbar**; ein zuvor gesicherter alter Link wird abgewiesen. Den neuen Link erneut sichern. Bereits verbundene berechtigte Geräte erhalten die erneuerte Einladung über verschlüsselte Datenkanäle. Neueinladungen mit dem alten Link funktionieren nicht.

### Wenn eine Verbindung nicht zustande kommt

Steht bei einer Person „Nicht direkt erreichbar“ oder „Verbindet …“, öffnet das Signalsymbol neben ihr in der Teilnehmerliste oder „Diagnose“ im Verbindungsdialog (Schild oben rechts) eine Diagnose. Oben steht ein Befund in Klartext, etwa „Keine Signale von diesem Teilnehmer angekommen“, „Signale kommen an, aber keine Kandidaten“ (WebRTC oder UDP ist bei der anderen Seite gesperrt) oder „Kandidaten da, aber keine Verbindung“ (Firewall; ein TURN-Relay hilft). Darunter stehen die Zähler dahinter. Zur Klärung kopieren **beide Seiten** ihre Diagnose: die Organisation mit „Diagnose kopieren“ bei der betroffenen Person, die betroffene Person mit „Meine Diagnose kopieren“ im Verbindungsdialog. Der Chat läuft über dieselben direkten Verbindungen; die Texte gehen deshalb per Mail oder Messenger an die Organisation. „Verbindung testen“ öffnet die Selbsttestseite `/test` in einem neuen Tab, ohne die Konferenz zu verlassen. Zählungen des Servers (weitergeleitete und verworfene Signale) erscheinen nur, wenn der Server sie anbietet; sonst steht dort „Serverzählung nicht verfügbar“.

## Enthaltene Funktionen

- Vue 3, TypeScript und Vite; deutsche Oberfläche für Desktop und Mobilgeräte.
- Räume mit Ablaufzeit von 15 Minuten bis 24 Stunden; keine Benutzerkonten für Teilnehmer.
- Optional (`ORGANIZER_AUTH=app`, standardmäßig aus): Veranstalterkonten in der App mit Anmeldung, Verwaltungsseite `/verwaltung`, einmaligen Einrichtungslinks und Admin-Konten ausschließlich über die Kommandozeile des Servers.
- Getrennte Teilnehmer- und Gastgeberlinks; Geheimnisse im URL-Fragment.
- Optionales Passwort mit gesalzenem scrypt-Hash und begrenzten Versuchen.
- Host-signierte Teilnehmerberechtigungen, signierte SDP-/ICE-Nachrichten und direkter WebRTC-DTLS-SRTP-Transport.
- Galerie mit bis zu 30 Teilnehmern; keine automatische Begrenzung auf wenige sichtbare Kameras.
- Kameraauflösung „Auto“ (nach Teilnehmerzahl, gemessener Verbindung, Rechenzeit und Kamera, mit Hysterese) oder fest 360p, 540p, 720p; die Wahl bleibt im Browser gespeichert. Ab neun Teilnehmern begrenzen die sparsamen Profile für große Runden. Der Browser darf die tatsächliche Qualität anpassen.
- Lokale Hintergrundverarbeitung mit ONNX Runtime Web/WASM und einem mitgelieferten Selfie-Segmentation-Modell. Keine MediaPipe-Laufzeit.
- Übertragung ausschließlich des zusammengesetzten Kamerabildes oder eines Platzhalters. Ausfälle geben niemals den ursprünglichen Kamerastream frei.
- Auf ausdrücklichen Wunsch „Hintergrund nicht ersetzen“: Die anderen sehen dann den echten Hintergrund. Die App wählt das nie selbst; nach dem Verlassen gilt wieder der Ersatz.
- Zwei parallele Desktop-Freigaben, Gerätewahl, Teilnehmerliste, Verbindungshinweise und ausschließlich lokal angezeigte Verbindungswerte.
- Optionaler Warteraum mit „Zulassen“, „Ablehnen“, „Ablehnen und Link erneuern“ und „Alle zulassen“; die Einstellung liegt im vom Gastgeber signierten Raumzustand. Wartende belegen keine Teilnehmerplätze.
- Text-Chat über die verschlüsselten direkten Datenkanäle mit Gastgebermarkierung, Schreibrechten „Alle“, „Nur Gastgeber“ oder „Aus“ und signiertem Löschen; ohne Server-Beteiligung und ohne Speicherung.
- Gemeinsames Whiteboard über dieselben Datenkanäle: Stift, Radierer, Rückgängig, PNG-Export, vom Gastgeber signiertes „Alles löschen“, Zeichenrechte „Alle“, „Nur Gastgeber“ oder „Aus“ und Nachlieferung der aktuellen Fläche an später Beitretende; ohne Server-Beteiligung und ohne Speicherung.
- Stummschalten: „Nur für mich“ für jeden, nur auf dem eigenen Gerät; „Für alle“ und „Alle stummschalten“ für den Gastgeber als signierte Bitte über die Datenkanäle, die das Gerät der Person selbst ausführt. Kein Einschalten aus der Ferne.
- PWA-Manifest, Icons, Service Worker und versionierter lokaler Cache; kein automatischer Clientwechsel während einer laufenden Konferenz.
- SQLite-Raumablage, selbst gehostetes STUN, Docker-Compose-/HTTPS-Konfiguration, Lizenzinventar, automatisierte Prüfungen und Release-Paketierung.

## Servermodus (optional)

Ohne weitere Einstellung verbindet sich jedes Gerät direkt mit allen anderen (P2P). Der Betreiber kann zusätzlich einen Servermodus einschalten (`MEDIA_MODES=p2p,sfu`, nur Servermodus mit `MEDIA_MODES=sfu`; in der nginx-/systemd-Variante `einrichten.sh --sfu` beziehungsweise `--nur-sfu`). Dann leitet eine eigene SFU (`native/sfu`, Rust auf str0m) die Medien weiter, ähnlich wie bei Zoom:

- Jedes Gerät lädt Kamera und Mikrofon nur einmal hoch und verbindet sich nur mit dem Server. Teilnehmer sehen die IP-Adressen der anderen nicht.
- Die Medien bleiben Ende-zu-Ende-verschlüsselt: Jeder Browser verschlüsselt jedes Bild und jedes Audiopaket mit SFrame (RFC 9605), bevor es den Rechner verlässt. Den Schlüssel erzeugt der Gastgeber und verpackt ihn für jeden Teilnehmer einzeln; die SFU und der Vermittlungsdienst erhalten ihn nie. Chat, Whiteboard und Stummschaltbitten laufen signiert und verschlüsselt über den Vermittlungsdienst, der sie nicht lesen kann.
- Browser, die Medien nicht selbst verschlüsseln können (ohne Encoded Transform), werden im Servermodus abgewiesen, statt unverschlüsselt zu senden.
- Bietet der Server beide Modi an, wählt der Gastgeber beim Anlegen „Direkt zwischen den Geräten“ oder „Über den Server“ und kann im Verbindungsdialog umschalten. Der Modus ist Teil des vom Gastgeber signierten Raumzustands.
- Die Sicherheitsanzeige im Kopf und der Verbindungsdialog zeigen „Über Server“ und den Stand der Schlüssel.

Was die SFU dennoch sieht (Metadaten, Paketgrößen, wer wann spricht) und welche Grenzen gelten, steht in `SECURITY.md`. Betrieb, Ports und Ressourcengrenzen: `deploy/nginx-systemd/README.md`; Aufbau: `docs/ARCHITECTURE.md`.

## Verbindung testen

Unter `/test` (verlinkt auf der Startseite und in der Einladungsvorschau als „Verbindung testen“) prüft jede Person ohne Raum und ohne Anmeldung, was auf ihrer Seite funktioniert: Browserunterstützung, Erreichbarkeit des Servers, STUN (öffentliche Adresse, IPv4/IPv6, UDP/TCP), den TURN-Relay je angebotenem Transport, eine lokale WebRTC-Verbindung im Browser und auf Knopfdruck Kamera und Mikrofon mit Vorschau und Pegel. Oben steht eine Zusammenfassung mit Empfehlung, etwa „Nur über das Relay (TCP) möglich“ oder „Keine Verbindung zum Relay – bitte ein anderes Netz versuchen“. „Ergebnis kopieren“ legt einen anonymen Textbericht (ohne Adressen und Gerätenamen) in die Zwischenablage, den Teilnehmer an die Organisation schicken können. Der Relay wird ohne echte Zugangsdaten geprüft: Antwortet er mit einem STUN-Fehler wie 401, ist er über diesen Weg erreichbar (geprüft mit Chromium und Firefox). Die nginx-Vorlagen verlangen für `/test` keine Anmeldung; geschützt bleibt nur das Anlegen von Räumen.

## Windows-App (Vorabversion)

Unter `native/client` liegt **VidConfer für Windows**: ein nativer Client in Rust (egui, libwebrtc) mit Installationsprogramm, der Konferenzen über den Teilnehmerlink als Gast beitritt, Kamera und Mikrofon sendet, alle Teilnehmer zeigt und hört und den Chat beherrscht. Warteraum, Zertifikatserneuerung, Wiederverbindung, TURN aus `hello`, Stummschaltbitten und Linkerneuerung folgen dem Browser. **In dieser Version ersetzt die App den Hintergrund noch nicht**; Whiteboard, Bildschirmfreigabe und Gastgeberfunktionen fehlen. Bauen, Installer und Grenzen: [`native/client/README.md`](native/client/README.md).

## Auf dem eigenen Server betreiben

Die vorbereitete Compose-Konfiguration umfasst Anwendung, Caddy für HTTPS und coturn ausschließlich als STUN-Helfer. Die Container-Images sind mit Digest fixiert. Der Server führt keine Personenfreistellung aus und verteilt keine Audio-, Video- oder Bildschirmdaten.

Auf einem Linux-Server mit Docker Compose:

1. Domain mit korrektem A-/gegebenenfalls AAAA-Eintrag auf den Server richten.
2. Eingehend TCP 80/443 und UDP 3478 freigeben. Keine TURN-Relay-Portbereiche öffnen.
3. `deploy/production.env.example` nach `deploy/production.env` kopieren und `VC_DOMAIN` setzen.
4. Starten:

```sh
docker compose --env-file deploy/production.env -f deploy/compose.yaml up --build -d
```

Danach `https://DEINE-DOMAIN` öffnen. Caddy verwaltet HTTPS-Zertifikate. Voraussetzung ist eine funktionierende öffentliche Domain mit erreichbarem Server; Zertifikatsausstellung benötigt die ACME-Zertifizierungsstelle. Das ist Infrastruktur des Betreibers, keine Telemetrie der Teilnehmeranwendung.

Läuft auf dem Server bereits nginx mit certbot, eignet sich die Variante ohne Docker in `deploy/nginx-systemd`: systemd-Dienst, eigene nginx-Site, Let's-Encrypt-Zertifikat, coturn nur als STUN und eine Anmeldung, die das Anlegen von Räumen auf berechtigte Personen beschränkt (Abschnitt „Wer darf Räume anlegen?“).

Für einen bestehenden Reverse Proxy kann der Node-Dienst separat laufen. `.env.example` enthält die Optionen; eine lokale `.env` wird beim Serverstart geladen. `ALLOWED_ORIGIN` muss exakt zur öffentlichen HTTPS-Adresse passen, ohne abschließenden Schrägstrich. `STUN_URLS` enthält ausschließlich eigene `stun:`-/`stuns:`-Adressen. Ein eigener TURN-Relay ist optional: `TURN_SECRET` (coturn `static-auth-secret`) und `TURN_URLS` (z. B. `turn:video.example.de:3478?transport=udp,turn:video.example.de:3478?transport=tcp`) setzen; dann erhalten Teilnehmer mit Raumzugang zeitlich begrenzte Zugangsdaten. Ohne diese Werte bleibt es bei STUN. `TRUST_PROXY` nur aktivieren, wenn ein eigener vorgeschalteter Proxy den alleinigen Zugriff auf den Backend-Port hat.

Der Ordner beziehungsweise das Volume `data` enthält nur Raumzustände (auch deren vom Gastgeber signierte Kopie), Ablaufzeiten und gehashte Zugangsdaten. Chatnachrichten und Whiteboard-Inhalte gelangen nie auf den Server. Abgelaufene Räume werden gelöscht. Keine privaten Teilnehmer- oder Gastgeber-Signaturschlüssel und keine Medien werden dort gespeichert. Mit eingeschalteter Veranstalterverwaltung kommt `accounts.sqlite` hinzu (Kontonamen, scrypt-Passworthashes sowie Hashes von Einrichtungslinks und Sitzungen); anders als die Räume bleiben diese Daten dauerhaft. Für Backups die SQLite-Dateien konsistent sichern, beispielsweise bei gestopptem Dienst einschließlich WAL-Datei oder über ein SQLite-Backup.

## Wer darf Räume anlegen?

Gäste brauchen in jedem Fall nur ihren Einladungslink. Für das Anlegen von Räumen gibt es zwei Betriebsarten:

- **Voreinstellung (`ORGANIZER_AUTH` nicht gesetzt oder `off`):** Die App prüft nicht, wer einen Raum anlegt, und überlässt das dem vorgeschalteten Proxy. Die nginx-/systemd-Variante schützt `POST /api/rooms` und `/anmelden` mit einer nginx-Anmeldung, verwaltet mit `sudo vidconfer-zugang` auf dem Server. In der Docker-/Caddy-Variante ist das Anlegen ohne weitere Maßnahme für jeden möglich, der die Seite erreicht (begrenzt durch `MAX_ROOMS` und sechs neue Räume pro Minute und Adresse).
- **Veranstalterverwaltung (`ORGANIZER_AUTH=app`):** Nur angemeldete Veranstalter legen Räume an. Admin-Konten entstehen ausschließlich auf dem Server über die Kommandozeile; Admins laden auf `/verwaltung` Veranstalter ein. Jede eingeladene Person legt ihr Passwort über einen eigenen Einrichtungslink fest (24 Stunden gültig, einmal verwendbar), sodass die Admins es nie erfahren. Admins können Veranstalter deaktivieren, wieder aktivieren, mit neuem Einrichtungslink zurücksetzen und entfernen. Der Modus lässt sich nicht über die Weboberfläche einschalten. Andere Werte als `off` und `app` verhindern den Start. Außer `localhost` sind nur HTTPS-Ursprünge erlaubt.

Einschalten in der Docker-/Caddy-Variante: in `deploy/production.env` die Zeile `VC_ORGANIZER_AUTH=app` ergänzen, den Dienst neu starten und das erste Admin-Konto anlegen:

```sh
docker compose --env-file deploy/production.env -f deploy/compose.yaml up -d
docker compose --env-file deploy/production.env -f deploy/compose.yaml exec app node dist/server/apps/server/admin-cli.js admin setzen <Name>
```

Danach unter `https://DEINE-DOMAIN/verwaltung` anmelden. `admin liste` und `admin entfernen <Name>` funktionieren genauso; `admin setzen` für einen bestehenden Namen ändert das Passwort und beendet dessen Sitzungen. Zurück zur Voreinstellung: die Zeile wieder entfernen (oder `VC_ORGANIZER_AUTH=off`) und den Dienst neu starten; die Konten bleiben in `accounts.sqlite` im Volume erhalten. Ohne vorgeschaltete Anmeldung ist das Anlegen von Räumen dann wieder offen.

Für die nginx-/systemd-Variante schaltet `einrichten.sh --veranstalter-verwaltung` den Modus ein und `--nginx-anmeldung` zurück; ohne Option bleibt der jeweils eingestellte Modus erhalten. Die Einzelheiten stehen in `deploy/nginx-systemd/README.md`. Bei einem eigenen Proxy und lokal genügt `ORGANIZER_AUTH=app` in `.env` oder in der Umgebung; die Kommandozeile `node dist/server/apps/server/admin-cli.js admin setzen <Name>` muss dann unter dem Konto laufen, dem `DATA_DIR` gehört, und verwendet dasselbe `DATA_DIR`.

Sitzungen gelten für Veranstalter bis zu 2 Stunden ohne Aktivität und höchstens 12 Stunden, für Admins 30 Minuten beziehungsweise 8 Stunden. Die Sicherheitsannahmen und offenen Risiken dieser zusätzlichen öffentlichen Anmelde- und Verwaltungsoberfläche beschreibt `SECURITY.md`.

## Prüfen

```sh
npm run build
npm test
npx playwright install chromium
npm run test:e2e
```

Die Browserprüfungen starten den gebauten Dienst auf Port 4310 und für die Veranstalterverwaltung einen zweiten mit `ORGANIZER_AUTH=app` auf dem nächsten Port (4311). Läuft auf 4310 bereits ein Dienst, würde er wiederverwendet; ein belegter zweiter Port bricht den Lauf ab. Dann mit `E2E_PORT` zwei freie aufeinanderfolgende Ports wählen, in PowerShell etwa `$env:E2E_PORT = '4430'; npm run test:e2e`. Weil der Dienst höchstens sechs neue Räume pro Minute und Adresse anlegt, wartet die Testhilfe bei Bedarf auf das nächste Zeitfenster.

Die Browserprüfungen verwenden getrennte Browser-Kontexte, synthetische Kamera-/Fensterquellen und das echte lokale ONNX-Modell. Das NASA-Personenbild unter `tests/fixtures` ist gemeinfrei und dient ausschließlich Tests. Private Kamera-IDs werden im Test mit an WebRTC übergebenen Tracks verglichen, um eine Weitergabe der unbearbeiteten Quelle zu erkennen.

Der Servermodus hat eigene Prüfungen, weil sie die SFU in Rust bauen (im CI ein eigener Job):

```sh
cargo test --locked --manifest-path native/sfu/Cargo.toml
cargo build --release --locked --manifest-path native/sfu/Cargo.toml
node --import tsx --test native/sfu/interop/sframe-interop.test.ts
npx playwright test -c playwright.sfu.config.ts
```

Die Browserprüfungen des Servermodus starten die SFU (UDP auf `E2E_PORT`+2, Steuerung auf `E2E_PORT`+3) und einen Dienst mit `MEDIA_MODES=p2p,sfu` auf `E2E_PORT`. Drei Browser sehen und hören einander über die SFU, ein Client mit falschem Schlüssel entschlüsselt nichts, eine Entfernung beendet die SFU-Sitzung sofort, der Chat funktioniert, und kein Client erhält Kandidaten oder Adressen außer denen der SFU. `CARGO_TARGET_DIR` wird beachtet.

Der zusätzliche Belastungstest ist bewusst getrennt:

```sh
npm run test:load
```

Standard: 30 Browser-Kontexte, tatsächliche WebRTC-Verbindungen und lokale Freistellung mit 0 und 2 eingeschalteten Mikrofonen. Die Umgebungsvariablen `PARTICIPANTS`, `MICROPHONES` und `LOAD_WAIT_SECONDS` steuern Teilnehmerzahl, kommaseparierte Mikrofonprofile und Wartezeit. Für die vollständige Matrix `MICROPHONES=0,2,6,30` und für zwei zusätzliche synthetische Freigaben `LOAD_SCREENS=2` setzen. Ergebnisse und Screenshots landen in `artifacts/`. Ein einzelner Rechner mit künstlichen Quellen ersetzt keine echten Geräte oder verschiedene Internetanschlüsse.

## Grenzen der bisherigen Abnahme

Die Software ist auf ein vollständiges P2P-Netz mit maximal 30 Teilnehmern ausgelegt; der optionale Servermodus ist für dieselbe Größe gedacht, aber bisher nur lokal mit drei Browsern und im Prototyp mit bis zu 30 künstlichen Teilnehmern gemessen. Im lokalen Test liefen alle 30 Kameras und zwei Freigaben mit 0 oder 2 offenen Mikrofonen. Bei 6 offenen Mikrofonen stockten einzelne Bilder; bei 30 offenen Mikrofonen blieben Verbindungen unvollständig. Unter hoher Last reduziert die Anwendung die Bildraten bis auf 2 beziehungsweise 3 Bilder/s, ohne Kameras auszublenden oder Mikrofone zu sperren. Die genauen Profile stehen in `docs/ARCHITECTURE.md`.

Eine allgemeine Zusage für 30 laufende Kameras einschließlich lokaler Freistellung auf Android, iPhone, iPad und allen Desktopgeräten ist **noch nicht durch echte Geräte- und WAN-Tests belegt**. Auch reale Auswahl-/Minimierabläufe zweier Fenster sind je Desktopbetriebssystem zu prüfen. Der vollständige nachgewiesene Stand steht in `docs/VERIFICATION.md`.

Ohne TURN können Router, Mobilfunknetze und Firmenfirewalls (etwa symmetrisches NAT) direkte Verbindungen verhindern. Die Anwendung zeigt nicht erreichbare Gegenstellen an. Ein eigener TURN-Relay lässt sich als Rückfallebene einschalten (`deploy/nginx-systemd`, `einrichten.sh --turn`); der Verbindungsdialog zeigt je Gegenstelle „Direkt“ oder „Über Relay“. Eine PWA und eine native Verpackung beseitigen diese Netzwerkgrenze nicht. Separate native Desktop-/Mobilpakete sind nicht Bestandteil dieses Browser-Releases.

Die Authentifizierung setzt etablierte JOSE-Verfahren und WebRTC ein, ist aber eine anwendungsspezifische Zusammenstellung, keine unabhängig auditierte Konferenzimplementierung. Vor einer Sicherheitszusage für produktiven öffentlichen Einsatz ist die in `SECURITY.md` beschriebene unabhängige Prüfung erforderlich.

## Veröffentlichung und Lizenzen

Eigener Code: **Apache-2.0** mit `NOTICE`. Diese Lizenz erlaubt auch kommerzielle Nutzung und verlangt den Erhalt einschlägiger Lizenz-/Herkunftshinweise bei Weitergabe. Sie erzwingt weder den Produktnamen einer Abspaltung noch eine sichtbare „Powered by“-Anzeige.

Modellherkunft, exakte Revision und Prüfsumme sind unter `assets/models` und `licenses/models` dokumentiert. ONNX Runtime ist MIT-lizenziert; die verwendeten Modellgewichte sind unter Apache-2.0 dokumentiert. `THIRD_PARTY_NOTICES.txt` und `licenses/dependencies.json` erfassen die Laufzeitabhängigkeiten. Kein Modell wird zur Laufzeit bei Google oder Hugging Face nachgeladen.

```sh
npm run licenses
npm run package:release
```

Die Paketierung setzt einen erfolgreichen Build voraus und erzeugt ein Serverarchiv mit SHA-256 unter `artifacts`. Das Archiv enthält fertige Server-/Browserdateien. Auf dem Server genügt nach Entpacken `npm ci --omit=dev --ignore-scripts` und `npm start`; ein eigener Build ist dort nicht erforderlich. Das Docker-Compose-Beispiel im Archiv ist eine Vorlage für die Quellcode-Variante und benötigt bei Verwendung des `build`-Eintrags den vollständigen Quellcode-Checkout.

Der Quellcode liegt öffentlich unter https://github.com/henningmattes/VidConfer. Eine externe Instanz wurde noch nicht eingerichtet. Vor einer öffentlichen Freigabe müssen Rechteinhaberangabe, Markenrecherche und die offenen Abnahmeprüfungen abschließend festgehalten werden.
