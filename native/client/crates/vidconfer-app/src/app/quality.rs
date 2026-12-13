//! The sending resolution in the device dialog, like the web app's "Kameraauflösung"
//! (App.vue): Auto or a fixed level, stored on this device, applied at once.

use super::*;
use vidconfer_core::quality::{ResolutionChoice, resolution_hint};

impl VidConferApp {
    /// The stored choice, applied when the app starts.
    pub(super) fn apply_stored_resolution(&self) {
        self.engine.media().set_resolution(self.settings.resolution_choice());
    }

    /// Selector and the hint with the current sending profile.
    pub(super) fn resolution_section(&mut self, ui: &mut Ui) {
        let media = self.engine.media().clone();
        let current = media.resolution();
        let mut choice = current;
        let label = "Kameraauflösung";
        ui.label(RichText::new(label).size(12.0).color(DIALOG_TITLE));
        let response = egui::ComboBox::from_id_salt("device-resolution")
            .selected_text(current.label())
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for option in ResolutionChoice::ALL {
                    ui.selectable_value(&mut choice, option, option.label());
                }
            })
            .response;
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
        if choice != current {
            media.set_resolution(choice);
            self.settings.resolution = Some(choice.as_str().to_owned());
            self.settings.save();
        }
        let hint = resolution_hint(choice, media.profile(), media.quality_room().participants);
        ui.label(RichText::new(hint).size(11.0).color(DIALOG_TEXT));
        ui.add_space(8.0);
    }
}
