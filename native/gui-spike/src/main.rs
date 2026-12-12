// Console subsystem on purpose: the prototype prints adapter info and bench reports to stderr.

use vidconfer_gui_spike::{Config, SpikeApp, native_options};

fn main() -> eframe::Result {
    let cfg = match Config::from_args() {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    let options = native_options(&cfg);
    eframe::run_native(
        "VidConfer",
        options,
        Box::new(move |cc| Ok(Box::new(SpikeApp::new(cc, cfg)))),
    )
}
