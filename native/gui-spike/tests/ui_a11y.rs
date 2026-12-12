//! UI tests through the AccessKit tree: every element is found by its accessible (German)
//! label, like a screen reader would. `egui_kittest` additionally fails a test whenever an
//! input widget without an accessible name is on screen.

use eframe::egui::{self, Key, Modifiers, accesskit::Role};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use egui_kittest::Harness;
use vidconfer_gui_spike::{Config, RenderPath, SpikeApp};

fn harness() -> Harness<'static, SpikeApp> {
    Harness::builder()
        .with_size(egui::vec2(1600.0, 900.0))
        .build_eframe(|cc| SpikeApp::new(cc, Config { sources: false, ..Config::default() }))
}

#[test]
fn toolbar_and_gallery_are_reachable_by_label() {
    let mut h = harness();
    h.run();

    // Without wgpu (headless test) the app falls back to the CPU path.
    assert_eq!(h.state().render_path(), RenderPath::Cpu);

    for label in ["Kamera ausschalten", "Bildschirm teilen", "Teilnehmerliste öffnen", "Einladen", "Einstellungen", "Verlassen"] {
        let node = h.get_by_label(label);
        assert_eq!(node.accesskit_node().role(), Role::Button, "{label}");
    }
    // 30 tiles, each a button that names the person and the microphone state.
    let tiles: Vec<_> = h.get_all_by_label_contains("Großansicht öffnen").collect();
    assert_eq!(tiles.len(), 30);
    h.get_by_label("Alex Hoffmann (Du), Mikrofon aus. Großansicht öffnen");
    h.get_by_label("Clara Wagner, Mikrofon an. Großansicht öffnen");
    h.get_by_role_and_label(Role::Group, "Teilnehmergalerie");
    h.get_by_role_and_label(Role::Image, "Bildschirmfreigabe: Bildschirm 1 · Anna Becker");

    h.get_by_label("Mikrofon einschalten").click();
    h.run();
    assert!(h.state().microphone_on());
    h.get_by_label("Mikrofon ausschalten");
    h.get_by_label("Alex Hoffmann (Du), Mikrofon an. Großansicht öffnen");
}

#[test]
fn participant_panel_lists_everyone_and_closes() {
    let mut h = harness();
    h.get_by_label("Teilnehmerliste öffnen").click();
    h.run();

    let list = h.get_by_role_and_label(Role::List, "Teilnehmerliste");
    let rows = list
        .children_recursive()
        .filter(|n| n.accesskit_node().role() == Role::ListItem)
        .count();
    assert_eq!(rows, 30);
    h.get_by_role_and_label(Role::ListItem, "Alex Hoffmann (Du), Gastgeber, Mikrofon aus");
    h.get_by_role_and_label(Role::ListItem, "Nele Jäger, Sicher verbunden, Mikrofon aus");
    h.get_by_label("Nele Jäger entfernen");

    // Two controls close the panel: the toolbar toggle and the panel's own close button.
    let closers = h.get_all_by_label("Teilnehmerliste schließen").count();
    assert_eq!(closers, 2);
    h.get_all_by_label("Teilnehmerliste schließen").last().unwrap().click();
    h.run();
    assert!(h.query_by_role_and_label(Role::List, "Teilnehmerliste").is_none());
}

#[test]
fn end_dialog_has_safe_focus_traps_tab_and_closes_with_escape() {
    let mut h = harness();
    h.get_by_label("Für alle beenden").click();
    h.run();

    let dialog = h.get_by_role_and_label(Role::Dialog, "Konferenz für alle beenden?");
    let cancel = dialog
        .children_recursive()
        .find(|n| n.accesskit_node().label().as_deref() == Some("Abbrechen"))
        .expect("Abbrechen im Dialog");
    assert!(cancel.is_focused(), "Abbrechen hat den Startfokus");

    // Tab must not leave the modal dialog.
    for _ in 0..5 {
        h.key_press(Key::Tab);
        h.run();
        let dialog = h.get_by_role_and_label(Role::Dialog, "Konferenz für alle beenden?");
        assert!(
            dialog.children_recursive().any(|n| n.is_focused()),
            "Fokus blieb im Dialog"
        );
    }

    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_role(Role::Dialog).is_none());
    // Focus returns to the control that opened the dialog.
    assert!(h.get_by_label("Für alle beenden").is_focused());
}

#[test]
fn remove_dialog_names_the_participant() {
    let mut h = harness();
    h.get_by_label("Teilnehmerliste öffnen").click();
    h.run();
    h.get_by_label("Ben Schulz entfernen").click();
    h.run();
    h.get_by_role_and_label(Role::Dialog, "Teilnahme beenden?");
    h.get_by_label_contains("Ben Schulz wird aus der Konferenz entfernt.");
    h.get_by_label("Teilnehmer entfernen").click();
    h.run();
    assert!(h.query_by_role(Role::Dialog).is_none());
    h.get_by_label_contains("Ben Schulz wurde entfernt");
}

#[test]
fn toast_is_a_polite_status_region() {
    let mut h = harness();
    h.get_by_label("Einladen").click();
    h.run();

    let toast = h.get_by_role_and_label(Role::Status, "Hinweis");
    assert_eq!(toast.accesskit_node().live(), egui::accesskit::Live::Polite);
    // The message is a text node inside the live region.
    assert!(
        toast.children_recursive().any(|n| n.accesskit_node().role() == Role::Label
            && n.accesskit_node().value().is_some_and(|t| t.starts_with("Einladungslink kopiert"))),
        "Hinweistext im Status"
    );
    h.get_by_label("Hinweis schließen").click();
    h.run();
    assert!(h.query_by_role_and_label(Role::Status, "Hinweis").is_none());
}

#[test]
fn keyboard_shortcuts_and_gallery_navigation() {
    let mut h = harness();
    h.run();

    // Alt+M / Alt+V as in the web client.
    h.key_press_modifiers(Modifiers::ALT, Key::M);
    h.run();
    h.get_by_label("Mikrofon ausschalten");
    h.key_press_modifiers(Modifiers::ALT, Key::V);
    h.run();
    h.get_by_label("Kamera einschalten");

    // Tab reaches interactive elements.
    h.key_press(Key::Tab);
    h.run();
    assert!(h.root().children_recursive().any(|n| n.is_focused()), "Tab setzt Fokus");

    // Arrow keys move between tiles, Enter opens the large view, Escape closes it.
    h.get_by_label("Ben Schulz, Mikrofon aus. Großansicht öffnen").focus();
    h.run();
    h.key_press(Key::ArrowRight);
    h.run();
    assert!(h.get_by_label("Clara Wagner, Mikrofon an. Großansicht öffnen").is_focused());
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Clara Wagner, Mikrofon an. Großansicht schließen");
    h.get_by_label("Großansicht: Clara Wagner, Mikrofon an. Schließen");
    h.get_by_label("1 Freigabe");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label_contains("Großansicht: Clara Wagner").is_none());
}

#[test]
fn render_path_switch_is_a_labelled_control() {
    let mut h = harness();
    h.run();
    h.get_by_role_and_label(Role::Toolbar, "Prototyp-Steuerung");
    h.get_by_label("Aus (nur Quellen)").click();
    h.run();
    assert_eq!(h.state().render_path(), RenderPath::Off);
    h.key_press(Key::F2);
    h.run();
    // Off -> Cpu (Gpu is skipped without wgpu).
    assert_eq!(h.state().render_path(), RenderPath::Cpu);
}
