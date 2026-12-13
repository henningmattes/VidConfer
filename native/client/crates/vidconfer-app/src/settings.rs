//! Harmless preferences kept on this device: display name and chosen devices. Invitation
//! links, passwords and keys are never stored.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use vidconfer_core::background::BackgroundChoice;
use vidconfer_core::quality::ResolutionChoice;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub name: String,
    pub camera: Option<String>,
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    /// The last background replacement: "blur", "color:#rrggbb" or "image" (with
    /// `background_image`). "Nicht ersetzen" is never stored: like in the web app it lasts
    /// until the conference is left.
    pub background: Option<String>,
    /// Path of the own background picture (a local file; the picture itself is not copied).
    pub background_image: Option<String>,
    /// Sending resolution: "auto", "360p", "540p" or "720p" (the web app's
    /// `vidconfer-resolution`); missing or unknown means "auto".
    pub resolution: Option<String>,
    /// Where updates come from instead of the built-in source (update.rs): an `https://`
    /// address of a Velopack release folder or a GitHub repository, or "off".
    /// `VIDCONFER_UPDATE_URL` overrides it.
    pub update_url: Option<String>,
    /// The server a host last created a room on (address only), and the login name for it.
    /// The login password is never stored.
    pub server: Option<String>,
    pub server_user: Option<String>,
}

impl Settings {
    pub fn resolution_choice(&self) -> ResolutionChoice {
        self.resolution.as_deref().and_then(ResolutionChoice::parse).unwrap_or_default()
    }
}

impl Settings {
    /// The stored replacement, or the web app's default ("Salbei").
    pub fn background_choice(&self) -> BackgroundChoice {
        match (self.background.as_deref(), &self.background_image) {
            (Some("image"), Some(path)) if !path.is_empty() => BackgroundChoice::Image(path.into()),
            (Some(spec), _) if spec != "image" => {
                BackgroundChoice::parse(spec).ok().filter(|c| c.replaces()).unwrap_or_default()
            }
            _ => BackgroundChoice::default(),
        }
    }

    /// Stores a replacement; "Nicht ersetzen" is ignored.
    pub fn set_background(&mut self, choice: &BackgroundChoice) {
        match choice {
            BackgroundChoice::None => {}
            BackgroundChoice::Image(path) => {
                self.background = Some("image".into());
                self.background_image = Some(path.to_string_lossy().into_owned());
            }
            other => self.background = Some(other.spec()),
        }
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("VidConfer").join("einstellungen.json"))
}

impl Settings {
    pub fn load() -> Settings {
        path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_background_replacement_is_stored_but_never_none() {
        let mut settings: Settings = serde_json::from_str(r#"{"name":"Alex"}"#).unwrap();
        assert_eq!(settings.background_choice(), BackgroundChoice::default());
        settings.set_background(&BackgroundChoice::Blur);
        settings.set_background(&BackgroundChoice::None);
        assert_eq!(settings.background_choice(), BackgroundChoice::Blur);
        settings.set_background(&BackgroundChoice::Image("C:\\Bilder\\Strand.jpg".into()));
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""background":"image""#) && text.contains("Strand.jpg"), "{text}");
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.background_choice(), BackgroundChoice::Image("C:\\Bilder\\Strand.jpg".into()));
        settings.set_background(&BackgroundChoice::Color([0x26, 0x3e, 0x47]));
        assert_eq!(settings.background.as_deref(), Some("color:#263e47"));
        // Hand-edited nonsense falls back to the default.
        settings.background = Some("none".into());
        assert_eq!(settings.background_choice(), BackgroundChoice::default());
    }

    #[test]
    fn the_resolution_is_stored_with_the_web_values() {
        let mut settings: Settings = serde_json::from_str(r#"{"name":"Alex"}"#).unwrap();
        assert_eq!(settings.resolution_choice(), ResolutionChoice::Auto);
        settings.resolution = Some(ResolutionChoice::P720.as_str().into());
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains(r#""resolution":"720p""#), "{text}");
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.resolution_choice(), ResolutionChoice::P720);
        settings.resolution = Some("1080p".into());
        assert_eq!(settings.resolution_choice(), ResolutionChoice::Auto);
    }
}
