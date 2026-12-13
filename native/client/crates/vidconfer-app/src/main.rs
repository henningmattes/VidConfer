// No console window for the installed app.
#![windows_subsystem = "windows"]

//! VidConfer für Windows.
//!
//!   vidconfer.exe [EINLADUNGSLINK] [--backend dx12|vulkan|gl|auto]
//!
//! The invitation link may also be pasted into the start page.

use std::sync::Arc;

use vidconfer_app::{VidConferApp, native_options, update};
use vidconfer_core::{Engine, EngineOptions, background};

fn main() -> eframe::Result {
    // Velopack runs the app with hook arguments during install, update and uninstall and
    // expects it to exit quickly; this handles them before anything else starts.
    velopack::VelopackApp::build().run();

    let mut link = None;
    let mut backend = "dx12".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--backend" => backend = args.next().unwrap_or_default(),
            other if other.starts_with("http://") || other.starts_with("https://") => link = Some(other.to_owned()),
            _ => {}
        }
    }
    // Diagnostics for automated checks of the interface; not needed for normal use:
    // VIDCONFER_SYNTHETIC=1 (test pattern and tone instead of devices), VIDCONFER_JOIN_AS=Name
    // (join right after the link check), VIDCONFER_SCREENSHOT=datei.png and
    // VIDCONFER_SCREENSHOT_AFTER=Sekunden (write a screenshot, then close), VIDCONFER_PANEL=chat|participants
    // (or VIDCONFER_PANEL=share: open the screen share picker), VIDCONFER_SHARE=monitor:N|window:TITLE|synthetic
    // (once admitted, share this monitor, 0 = primary; the window titled TITLE, else the first whose title contains it;
    // or a moving test screen), VIDCONFER_PANEL=whiteboard (open the whiteboard),
    // VIDCONFER_PANEL=devices|leave|host (open the device, the leave or the host dialog),
    // VIDCONFER_PANEL=create (open "Deine Konferenz starten" on the start page) and
    // VIDCONFER_DRAW=X1;Y1;X2;Y2[;COLOR;WIDTH]|… (draw these whiteboard strokes in board units
    // 0..10000 once a participant is connected).
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    // At most one update check per start, in the background and only for an installed app
    // (update.rs). VIDCONFER_UPDATE_URL=https://…|off chooses the source; for automated checks
    // VIDCONFER_UPDATE_REPORT=datei.json writes the result and VIDCONFER_UPDATE_AUTO=1 downloads
    // a found update and restarts right away (outside a call).
    let update_url = vidconfer_app::settings::Settings::load().update_url;
    let updater = match update::select_source(env(update::ENV_URL).as_deref(), update_url.as_deref()) {
        Ok(source) => update::Updater::start(source, env(update::ENV_REPORT).map(Into::into)),
        Err(_) => update::Updater::start(update::Source::Off, env(update::ENV_REPORT).map(Into::into)),
    };
    let auto_update = env("VIDCONFER_UPDATE_AUTO").is_some();
    let synthetic = env("VIDCONFER_SYNTHETIC").is_some();
    let join_as = env("VIDCONFER_JOIN_AS");
    let open_panel = env("VIDCONFER_PANEL");
    let auto_share = env("VIDCONFER_SHARE");
    let auto_draw = env("VIDCONFER_DRAW");
    let screenshot = env("VIDCONFER_SCREENSHOT").map(|path| {
        let after = env("VIDCONFER_SCREENSHOT_AFTER").and_then(|s| s.parse().ok()).unwrap_or(5.0);
        (std::path::PathBuf::from(path), std::time::Instant::now() + std::time::Duration::from_secs_f64(after))
    });
    let run = |backend: &str, link: Option<String>| {
        let (join_as, screenshot, open_panel, auto_share, auto_draw) =
            (join_as.clone(), screenshot.clone(), open_panel.clone(), auto_share.clone(), auto_draw.clone());
        let updater = updater.clone();
        eframe::run_native(
            "VidConfer",
            native_options(backend),
            Box::new(move |cc| {
                let ctx = cc.egui_ctx.clone();
                let mut options = EngineOptions::default();
                options.media.synthetic = synthetic;
                // Background replacement like the web app: the stored replacement (default
                // "Salbei"); VIDCONFER_BACKGROUND=none|blur|color:#rrggbb|image:PATH overrides it
                // for automated checks.
                let choice = env("VIDCONFER_BACKGROUND")
                    .and_then(|spec| background::BackgroundChoice::parse(&spec).ok())
                    .unwrap_or_else(|| vidconfer_app::settings::Settings::load().background_choice());
                options.background = Some(background::Background::new(choice));
                let repaint = ctx.clone();
                updater.set_repaint(Arc::new(move || repaint.request_repaint()));
                let engine = Engine::new(options, Arc::new(move || ctx.request_repaint()));
                let mut app = VidConferApp::new(cc, engine, link);
                app.updater = Some(updater.clone());
                app.auto_update = auto_update;
                app.auto_join = join_as;
                app.open_panel = open_panel;
                app.screenshot = screenshot;
                app.auto_share = auto_share;
                app.auto_draw = auto_draw;
                Ok(Box::new(app))
            }),
        )
    };
    match run(&backend, link.clone()) {
        // Without a Direct3D 12 adapter (old drivers, some virtual machines) wgpu picks
        // whatever works: Vulkan or OpenGL.
        Err(_) if backend == "dx12" => run("auto", link),
        result => result,
    }
}
