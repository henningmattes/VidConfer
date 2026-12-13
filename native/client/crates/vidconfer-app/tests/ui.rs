//! Interface tests through the AccessKit tree: elements are found by their accessible German
//! labels, like a screen reader would. `egui_kittest` also fails a test whenever an input
//! widget without an accessible name is on screen. The engine runs with synthetic media and
//! the call view is filled with participants and messages directly, without a relay.

use std::sync::Arc;

use eframe::egui::{self, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use vidconfer_app::VidConferApp;
use vidconfer_core::protocol::{ChatMode, Role as PeerRole};
use vidconfer_core::view::{AudioLevel, RoomInfo};
use vidconfer_core::{ChatEntry, Engine, EngineOptions, MediaOptions, PeerStatus, PeerView, Route, Stage};

fn engine() -> Arc<Engine> {
    let options = EngineOptions { media: MediaOptions { synthetic: true, ..Default::default() }, ..Default::default() };
    Engine::new(options, Arc::new(|| {}))
}

fn harness(engine: Arc<Engine>) -> Harness<'static, VidConferApp> {
    Harness::builder()
        .with_size(egui::vec2(1400.0, 860.0))
        .build_eframe(move |_cc| VidConferApp::with_render_state(engine.clone(), None, None))
}

fn peer(id: &str, name: &str, role: PeerRole, status: PeerStatus, route: Option<Route>, mic: bool) -> PeerView {
    PeerView {
        id: id.into(),
        name: name.into(),
        role,
        status,
        route,
        microphone_on: mic,
        camera_on: false,
        camera: None,
        screens: Vec::new(),
        level: Arc::new(AudioLevel::default()),
        locally_muted: false,
    }
}

fn message(key: &str, name: &str, host: bool, text: &str, deleted: bool) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        id: key.into(),
        from: key.into(),
        name: name.into(),
        host,
        own: false,
        at: 1_700_000_000_000,
        text: text.into(),
        deleted,
    }
}

#[test]
fn start_page_explains_invalid_and_host_links() {
    let mut h = harness(engine());
    h.run();
    h.get_by_label("Einladungslink").type_text("kein Link");
    h.run();
    h.get_by_label("Weiter").click();
    h.run();
    h.get_by_role_and_label(Role::Alert, "Bitte einen vollständigen VidConfer-Einladungslink verwenden.");
    h.get_by_label_contains("Kein Konto. Keine Telemetrie.");
}

#[test]
fn preview_offers_the_background_replacement() {
    use vidconfer_core::background::{Background, BackgroundChoice, BackgroundOptions, TEXT_LOADING, TEXT_NONE};
    // The model is held back: the preview says that the protection is being prepared.
    let background = Background::with_options(
        BackgroundChoice::default(),
        BackgroundOptions { model_delay: std::time::Duration::from_secs(600), ..Default::default() },
    );
    let options = EngineOptions {
        media: MediaOptions { synthetic: true, ..Default::default() },
        background: Some(background.clone()),
        ..Default::default()
    };
    let engine = Engine::new(options, Arc::new(|| {}));
    engine.shared().update(|v| {
        v.stage = Stage::Preview;
        v.room = Some(RoomInfo { title: "Teamrunde".into(), expires_at: 1_700_000_000_000, ..Default::default() });
    });
    let mut h = harness(engine);
    h.run();
    h.get_by_label("Teamrunde");
    h.get_by_label("Dein Anzeigename");
    for label in ["Mikrofon einschalten", "Geräte auswählen", "Jetzt beitreten"] {
        h.get_by_label(label);
    }
    h.get_by_role_and_label(Role::Group, "Dein Hintergrund");
    h.get_by_role_and_label(Role::Status, TEXT_LOADING);
    assert_eq!(h.get_by_label("Hintergrund Salbei").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    for label in ["Hintergrund weichzeichnen", "Hintergrund Nacht", "Eigenes Hintergrundbild auswählen"] {
        assert_eq!(h.get_by_label(label).accesskit_node().role(), Role::Button, "{label}");
    }
    // "Nicht ersetzen" is an explicit choice and says what the others see.
    h.get_by_label("Hintergrund nicht ersetzen").click();
    h.run();
    assert_eq!(background.choice(), BackgroundChoice::None);
    h.get_by_role_and_label(Role::Status, TEXT_NONE);
}

#[test]
fn call_shows_participants_routes_and_chat_rules() {
    let engine = engine();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.authenticated = true;
        v.signal_online = true;
        v.name = "Alex".into();
        v.room = Some(RoomInfo { title: "Teamrunde".into(), ..Default::default() });
        v.peers = vec![
            peer("a", "Anna", PeerRole::Host, PeerStatus::Connected, Some(Route::Direct), true),
            peer("b", "Ben", PeerRole::Guest, PeerStatus::Connected, Some(Route::Relay), false),
            peer("c", "Clara", PeerRole::Guest, PeerStatus::Failed, None, false),
        ];
        v.chat = vec![
            message("m1", "Anna", true, "Willkommen!", false),
            message("m2", "Ben", false, "", true),
        ];
        v.chat_incoming = 2;
        v.chat_mode = ChatMode::All;
    });
    let mut h = harness(engine.clone());
    h.run();
    for label in ["Mikrofon einschalten", "Kamera einschalten", "Teilnehmerliste öffnen", "Einladungslink kopieren", "Geräte auswählen", "Verlassen"] {
        assert_eq!(h.get_by_label(label).accesskit_node().role(), Role::Button, "{label}");
    }
    h.get_by_role_and_label(Role::Group, "Teilnehmergalerie");
    h.get_by_label("Anna, Mikrofon an, Kamera aus, Direkt. Großansicht öffnen");
    h.get_by_label("Ben, Mikrofon aus, Kamera aus, Über Relay (verschlüsselt). Großansicht öffnen");
    // Unread messages are announced on the chat button.
    h.get_by_label("Chat, 2 ungelesene Nachrichten");

    h.get_by_label("Teilnehmerliste öffnen").click();
    h.run();
    h.get_by_role_and_label(Role::ListItem, "Alex (Du), Teilnehmer, Mikrofon aus");
    h.get_by_role_and_label(Role::ListItem, "Anna, Gastgeber · Direkt, Mikrofon an");
    h.get_by_role_and_label(Role::ListItem, "Ben, Über Relay (verschlüsselt), Mikrofon aus");
    h.get_by_role_and_label(Role::ListItem, "Clara, Fehlgeschlagen, Mikrofon aus");
    h.get_by_label("Verbindungen erneut versuchen");
    // Two controls close the panel: the toolbar toggle and the panel's own close button.
    assert_eq!(h.get_all_by_label("Teilnehmerliste schließen").count(), 2);
    h.get_all_by_label("Teilnehmerliste schließen").next().unwrap().click();
    h.run();

    h.get_by_label("Chat, 2 ungelesene Nachrichten").click();
    h.run();
    h.get_by_role_and_label(Role::List, "Chatverlauf");
    assert!(h.get_all_by_label_contains("Gastgeber Anna, ").any(|n| n.accesskit_node().role() == Role::ListItem));
    assert!(h.get_all_by_label_contains("Ben, ").any(|n| n.accesskit_node().role() == Role::ListItem && n.accesskit_node().label().unwrap_or_default().ends_with("Vom Gastgeber für alle gelöscht.")));
    h.get_by_label("Nachricht an alle");
    h.get_by_label_contains("Enter sendet");

    // The host switches the chat to "Nur Gastgeber": the input is disabled and says why.
    engine.shared().update(|v| v.chat_mode = ChatMode::Host);
    h.run();
    h.get_by_label("Nur der Gastgeber kann gerade schreiben.");
}

#[test]
fn the_device_dialog_offers_the_sending_resolution() {
    let engine = engine();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.authenticated = true;
        v.signal_online = true;
        v.name = "Alex".into();
    });
    let mut h = harness(engine.clone());
    h.run();
    h.get_by_label("Geräte auswählen").click();
    h.run();
    h.get_by_role_and_label(Role::ComboBox, "Kameraauflösung");
    // The hint names the current sending profile (the stored choice of this computer).
    let p = engine.media().profile();
    h.get_by_label_contains(&format!("{} × {}, höchstens {} Bilder/s", p.width, p.height, p.frame_rate));
}

#[test]
fn a_new_version_is_offered_quietly_and_never_during_a_call() {
    use vidconfer_app::update::{UpdateState, Updater};
    let engine = engine();
    let updater = Updater::with_state(UpdateState::Available { version: "0.2.0".into() });
    let (for_app, app_engine) = (updater.clone(), engine.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 860.0)).build_eframe(move |_cc| {
        let mut app = VidConferApp::with_render_state(app_engine.clone(), None, None);
        app.updater = Some(for_app.clone());
        app
    });
    h.run();
    h.get_by_role_and_label(Role::Status, "Eine neue Version ist verfügbar (0.2.0).");
    h.get_by_label("Herunterladen und neu starten");
    // In a call the notice is gone.
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.name = "Alex".into();
    });
    h.run();
    assert_eq!(h.query_all_by_label("Herunterladen und neu starten").count(), 0);
    // "Später" hides it for this start.
    engine.shared().update(|v| v.stage = Stage::Start);
    h.run();
    h.get_by_label("Später").click();
    h.run();
    assert!(updater.dismissed());
    assert_eq!(h.query_all_by_label("Herunterladen und neu starten").count(), 0);
}

#[test]
fn screen_shares_are_picked_shown_large_and_stopped() {
    let engine = engine();
    let remote = vidconfer_core::VideoSlot::new();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.authenticated = true;
        v.signal_online = true;
        v.name = "Alex".into();
        let mut anna = peer("a", "Anna", PeerRole::Host, PeerStatus::Connected, Some(Route::Direct), true);
        anna.screens = vec![vidconfer_core::view::ScreenView { label: "Folien · Anna".into(), video: remote.clone() }];
        v.peers = vec![anna];
    });
    let mut h = harness(engine.clone());
    h.run();
    // A received share is shown on the stage; there is nothing to stop yet.
    h.get_by_role_and_label(Role::Image, "Bildschirmfreigabe: Folien · Anna");
    assert_eq!(h.query_all_by_label_contains("Freigabe beenden").count(), 0);

    // The picker lists the synthetic test screen (synthetic engine) and shares it.
    h.get_by_label("Bildschirm freigeben").click();
    h.run();
    h.get_by_label("Bildschirme");
    h.get_by_label("Fenster");
    h.get_by_label_contains("Testbildschirm, ").click();
    h.run();
    h.get_by_label("Freigeben").click();
    h.run();
    assert_eq!(engine.media().local_shares().len(), 1);
    h.get_by_role_and_label(Role::Image, "Bildschirmfreigabe: Testbildschirm · Du");
    // Two shares: switching between them, and side by side.
    h.get_by_label("Freigabe groß zeigen: Testbildschirm · Du");
    h.get_by_label("Alle Freigaben nebeneinander zeigen").click();
    h.run();
    h.get_by_role_and_label(Role::Image, "Bildschirmfreigabe: Folien · Anna");
    // The toolbar offers a second window, then stops at two.
    h.get_by_label("Weiteres Fenster freigeben").click();
    h.run();
    h.get_by_label_contains("Testbildschirm, ").click();
    h.run();
    h.get_by_label("Freigeben").click();
    h.run();
    assert_eq!(engine.media().local_shares().len(), 2);
    assert!(h.get_by_label("Weiteres Fenster freigeben").accesskit_node().is_disabled());

    h.get_all_by_label("Freigabe beenden: Testbildschirm").next().unwrap().click();
    h.run();
    assert_eq!(engine.media().local_shares().len(), 1);
    engine.media().stop_all_shares();
    h.run();
    assert_eq!(h.query_all_by_label_contains("Freigabe beenden").count(), 0);
}

fn board_stroke(author: &str, id: &str, color: u8) -> Arc<vidconfer_core::whiteboard::Stroke> {
    Arc::new(vidconfer_core::whiteboard::Stroke {
        key: format!("{author}:{id}"),
        author: author.into(),
        id: id.into(),
        color,
        width: 1,
        points: vec![1000, 1000, 9000, 9000],
        next_part: 1,
    })
}

#[test]
fn the_whiteboard_opens_on_the_stage_with_tools_and_the_hints_of_the_mode() {
    use vidconfer_core::protocol::WhiteboardMode;
    let engine = engine();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.authenticated = true;
        v.signal_online = true;
        v.name = "Alex".into();
        v.peers = vec![peer("a", "Anna", PeerRole::Host, PeerStatus::Connected, Some(Route::Direct), true)];
        v.whiteboard.me = "me".into();
        v.whiteboard.strokes = Arc::new(vec![board_stroke("a", "1", 1), board_stroke("me", "2", 2)]);
        v.whiteboard.own = 1;
        v.whiteboard.may_draw = true;
        v.whiteboard.activity = 1;
    });
    let mut h = harness(engine.clone());
    h.run();
    // New drawings of others are announced on the closed board's button.
    h.get_by_label("Whiteboard, neue Zeichnungen").click();
    h.run();
    h.get_by_role_and_label(Role::Image, "Gemeinsames Whiteboard, 2 Striche, davon 1 von dir");
    // The toolbar toggle and the board's own close button.
    assert_eq!(h.get_all_by_label("Whiteboard schließen").count(), 2);
    h.get_by_label("Zeichne mit Maus, Stift oder Finger. Alle Verbundenen sehen es direkt.");
    for label in ["Stift", "Radierer: entfernt eigene Striche", "Deinen letzten Strich entfernen (Strg+Z)", "Als PNG exportieren"] {
        let node = h.get_by_label(label);
        assert_eq!(node.accesskit_node().role(), Role::Button, "{label}");
        assert!(!node.accesskit_node().is_disabled(), "{label}");
    }
    for label in ["Farbe Schwarz", "Farbe Rot", "Farbe Blau", "Farbe Grün", "Farbe Orange", "Strichstärke Dünn", "Strichstärke Dick"] {
        h.get_by_label(label);
    }
    assert_eq!(h.get_by_label("Farbe Schwarz").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    h.get_by_label("Farbe Blau").click();
    h.run();
    assert_eq!(h.get_by_label("Farbe Blau").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Farbe Schwarz").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    // Guests cannot clear for everybody.
    assert_eq!(h.query_all_by_label("Whiteboard für alle löschen").count(), 0);
    h.get_by_label("Radierer: entfernt eigene Striche").click();
    h.run();
    h.get_by_label("Radierer: Tippe oder fahre über einen deiner Striche, um ihn zu entfernen.");

    // "Nur Gastgeber": the tools are disabled and the hint says why.
    engine.shared().update(|v| {
        v.whiteboard.mode = WhiteboardMode::Host;
        v.whiteboard.may_draw = false;
    });
    h.run();
    h.get_by_label("Nur der Gastgeber kann gerade zeichnen. Du siehst zu.");
    assert!(h.get_by_label("Stift").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Als PNG exportieren").accesskit_node().is_disabled());

    // "Aus": the board closes for guests; the button tells why.
    engine.shared().update(|v| v.whiteboard.mode = WhiteboardMode::Off);
    h.run();
    h.run();
    assert_eq!(h.query_all_by_role_and_label(Role::Image, "Gemeinsames Whiteboard, 2 Striche, davon 1 von dir").count(), 0);
    h.get_by_label("Whiteboard, vom Gastgeber ausgeschaltet");

    // A host clears for everybody after confirming.
    engine.shared().update(|v| {
        v.whiteboard.mode = WhiteboardMode::All;
        v.whiteboard.host = true;
        v.whiteboard.may_draw = true;
    });
    h.run();
    h.get_by_label("Whiteboard öffnen").click();
    h.run();
    h.get_by_label("Whiteboard für alle löschen").click();
    h.run();
    h.get_by_label_contains("Alle Striche verschwinden bei allen verbundenen Teilnehmern.");
    h.get_by_label("Abbrechen").click();
    h.run();
    assert_eq!(h.query_all_by_label("Abbrechen").count(), 0);
}

#[test]
fn waiting_room_and_mute_notice_are_status_regions() {
    let engine = engine();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.in_waiting_room = true;
        v.status = "Du bist im Warteraum. Der Gastgeber lässt dich gleich herein.".into();
        v.mute_notice = "Der Gastgeber hat dein Mikrofon stummgeschaltet.".into();
        v.name = "Alex".into();
    });
    let mut h = harness(engine);
    h.run();
    h.get_by_role_and_label(Role::Status, "Du bist im Warteraum. Der Gastgeber lässt dich gleich herein.");
    h.get_by_role_and_label(Role::Status, "Du bist im Warteraum. Der Gastgeber wurde informiert und lässt dich gleich herein. Bitte dieses Fenster geöffnet lassen.");
    h.get_by_role_and_label(Role::Status, "Der Gastgeber hat dein Mikrofon stummgeschaltet.");
    h.get_by_label("Hinweis zur Stummschaltung schließen");
    h.get_by_label("Zugang wird geprüft – Verbindungsdetails");
}

#[test]
fn host_sees_the_waiting_room_and_its_controls() {
    use vidconfer_core::view::WaitingGuest;
    let engine = engine();
    engine.shared().update(|v| {
        v.stage = Stage::Call;
        v.authenticated = true;
        v.signal_online = true;
        v.name = "Alex".into();
        v.host = true;
        v.waiting_room = true;
        v.waiting = vec![WaitingGuest { id: "w1".into(), name: "Browser-Gast".into(), since: 1_700_000_000_000 }];
        v.peers = vec![peer("a", "Anna", PeerRole::Guest, PeerStatus::Connected, Some(Route::Direct), true)];
        v.chat = vec![message("m1", "Anna", false, "Hallo", false)];
        v.chat_incoming = 1;
    });
    let mut h = harness(engine.clone());
    h.run();
    h.get_by_label("Gastgeber-Einstellungen, 1 im Warteraum").click();
    h.run();
    h.get_by_role_and_label(Role::RadioGroup, "Warteraum");
    h.get_by_role_and_label(Role::RadioGroup, "Chat");
    h.get_by_role_and_label(Role::RadioGroup, "Wer darf zeichnen?");
    h.get_by_label("Raum sperren");
    h.get_by_label("Alle Teilnehmer stummschalten");
    h.get_by_label("Einladungslink erneuern");
    h.get_by_label("Für alle beenden").click();
    h.run();
    h.get_by_label_contains("Alle Verbindungen werden getrennt");
    h.get_by_label("Abbrechen").click();
    h.run();

    h.get_by_label("Teilnehmerliste öffnen").click();
    h.run();
    h.get_by_role_and_label(Role::Group, "Warteraum");
    h.get_by_label("Browser-Gast zulassen");
    h.get_by_label("Browser-Gast ablehnen");
    h.get_by_label("Browser-Gast ablehnen und Einladungslink erneuern");
    h.get_by_label("Anna stummschalten");
    h.get_by_label("Anna entfernen").click();
    h.run();
    h.get_by_label_contains("Anna verlässt die Konferenz sofort");
    h.get_by_label("Abbrechen").click();
    h.run();

    // The host may delete other participants' chat messages.
    h.get_all_by_label("Teilnehmerliste schließen").next().unwrap().click();
    h.run();
    h.get_by_label("Chat, 1 ungelesene Nachricht").click();
    h.run();
    h.get_by_label("Nachricht von Anna löschen");
}

#[test]
fn start_page_offers_to_create_a_room() {
    let mut h = harness(engine());
    h.run();
    h.get_by_label("Konferenz starten").click();
    h.run();
    for label in ["VidConfer-Server", "Benutzername", "Passwort der Anmeldung", "Name der Konferenz", "Passwort (optional)"] {
        h.get_by_label(label);
    }
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Einladung gültig für").accesskit_node().role(), Role::ComboBox);
    h.get_by_label_contains("Warteraum: Gäste erst nach meiner Zulassung");
    assert!(h.get_by_label("Raum erstellen").accesskit_node().is_disabled());
}
