//! Command line configuration of the prototype.

use std::path::PathBuf;

/// How decoded video frames reach the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderPath {
    /// (a) Worker threads convert I420/NV12 to RGBA (SIMD), egui uploads the RGBA
    /// image into its own managed texture (`TextureHandle::set_partial`).
    Cpu,
    /// (b) Persistent wgpu textures per stream, Y and U/V planes uploaded each frame,
    /// YUV -> RGB in a WGSL shader inside an `egui_wgpu` paint callback.
    Gpu,
    /// Baseline: synthetic sources keep running, nothing is uploaded or drawn.
    Off,
}

impl RenderPath {
    pub fn key(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Off => "off",
        }
    }

    /// German UI label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU-Konvertierung (RGBA)",
            Self::Gpu => "GPU-Shader (YUV)",
            Self::Off => "Aus (nur Quellen)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Cpu => Self::Gpu,
            Self::Gpu => Self::Off,
            Self::Off => Self::Cpu,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "cpu" | "a" => Some(Self::Cpu),
            "gpu" | "b" => Some(Self::Gpu),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Bench {
    /// Seconds to wait after start before measuring.
    pub warmup_s: f32,
    /// Length of the measurement window.
    pub seconds: f32,
    /// JSON report written at the end, then the app closes itself.
    pub report: PathBuf,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub path: RenderPath,
    /// Number of camera tiles including the self view.
    pub tiles: usize,
    pub tile_size: [u32; 2],
    pub fps: f64,
    /// Remote 1080p screen shares running from the start (0..=2).
    pub shares: usize,
    pub share_size: [u32; 2],
    /// egui zoom factor on top of the native scale factor (1.5 = 150 %).
    pub zoom: f32,
    /// Window inner size in physical pixels.
    pub window_px: Option<[u32; 2]>,
    /// Borderless window at (0, 0), always on top (for measurements).
    pub borderless: bool,
    pub participants_open: bool,
    /// Path A with `TextureHandle::set` (reallocates every frame) for comparison.
    pub naive_cpu_upload: bool,
    /// Path B with one `queue.write_texture` per plane instead of the batched upload.
    pub per_plane_upload: bool,
    pub vsync: bool,
    /// Optional cap of the UI repaint rate (otherwise: repaint on every new frame, vsync-limited).
    pub max_ui_fps: Option<f32>,
    /// Force a wgpu backend: "dx12", "vulkan", "gl".
    pub backend: Option<String>,
    /// Build the AccessKit tree every frame even without a screen reader (worst case).
    pub force_accesskit: bool,
    /// Start synthetic sources (tests switch them off for determinism).
    pub sources: bool,
    pub bench: Option<Bench>,
    /// Save a PNG of the window after `screenshot_after` seconds, then close.
    pub screenshot: Option<PathBuf>,
    pub screenshot_after: f32,
    /// Open the "Für alle beenden" dialog at start (for screenshots).
    pub open_dialog: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            path: RenderPath::Gpu,
            tiles: 30,
            tile_size: [640, 360],
            fps: 15.0,
            shares: 1,
            share_size: [1920, 1080],
            zoom: 1.0,
            window_px: None,
            borderless: false,
            participants_open: false,
            naive_cpu_upload: false,
            per_plane_upload: false,
            vsync: true,
            max_ui_fps: None,
            backend: None,
            force_accesskit: false,
            sources: true,
            bench: None,
            screenshot: None,
            screenshot_after: 4.0,
            open_dialog: false,
        }
    }
}

pub const USAGE: &str = "\
vidconfer-gui-spike [Optionen]
  --path cpu|gpu|off      Darstellungspfad beim Start (Standard: gpu)
  --tiles N               Kamerakacheln inkl. Selbstansicht (Standard: 30, max. 30)
  --shares N              Bildschirmfreigaben 1920x1080 ab Start (0..2, Standard: 1)
  --fps F                 Bildrate der synthetischen Quellen (Standard: 15)
  --scale F               Zusätzlicher Skalierungsfaktor, z. B. 1.5 für 150 %
  --size BxH              Fenster-Innengröße in physischen Pixeln, z. B. 1920x1080
  --borderless            Randloses Fenster bei (0,0), immer im Vordergrund
  --panel                 Teilnehmerliste beim Start öffnen
  --naive-upload          Pfad A mit TextureHandle::set (Neuallokation je Bild)
  --per-plane-upload      Pfad B mit queue.write_texture je Ebene statt gebündeltem Upload
  --no-vsync              Präsentation ohne VSync
  --max-ui-fps F          UI-Neuzeichnen begrenzen (Standard: bei jedem neuen Bild, VSync)
  --backend dx12|vulkan|gl|auto   wgpu-Backend (Standard unter Windows: dx12; auto = Wahl von eframe)
  --accesskit             AccessKit-Baum immer erzeugen (sonst erst, wenn ein Screenreader fragt)
  --bench SEK             Messfenster in Sekunden, danach Bericht schreiben und beenden
  --warmup SEK            Wartezeit vor dem Messfenster (Standard: 8)
  --report DATEI          JSON-Bericht (Standard: bench.json)
  --label TEXT            Bezeichnung des Laufs im Bericht
  --screenshot DATEI.png  Nach --screenshot-after Sekunden (Standard: 4) Bild speichern und beenden
  --dialog                Dialog „Konferenz für alle beenden?“ beim Start öffnen
";

impl Config {
    pub fn from_args() -> Result<Self, String> {
        Self::parse(std::env::args().skip(1))
    }

    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut cfg = Self::default();
        let mut bench_seconds: Option<f32> = None;
        let mut warmup = 8.0;
        let mut report = PathBuf::from("bench.json");
        let mut label = String::new();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} erwartet einen Wert"));
            match arg.as_str() {
                "--path" => {
                    let v = value("--path")?;
                    cfg.path = RenderPath::parse(&v).ok_or_else(|| format!("unbekannter Pfad {v}"))?;
                }
                "--tiles" => cfg.tiles = num(&value("--tiles")?)?,
                "--shares" => cfg.shares = num(&value("--shares")?)?,
                "--fps" => cfg.fps = num(&value("--fps")?)?,
                "--scale" => cfg.zoom = num(&value("--scale")?)?,
                "--size" => {
                    let v = value("--size")?;
                    let (w, h) = v.split_once('x').ok_or("--size erwartet BxH")?;
                    cfg.window_px = Some([num(w)?, num(h)?]);
                }
                "--borderless" => cfg.borderless = true,
                "--panel" => cfg.participants_open = true,
                "--naive-upload" => cfg.naive_cpu_upload = true,
                "--per-plane-upload" => cfg.per_plane_upload = true,
                "--no-vsync" => cfg.vsync = false,
                "--max-ui-fps" => cfg.max_ui_fps = Some(num(&value("--max-ui-fps")?)?),
                "--backend" => cfg.backend = Some(value("--backend")?),
                "--accesskit" => cfg.force_accesskit = true,
                "--no-sources" => cfg.sources = false,
                "--bench" => bench_seconds = Some(num(&value("--bench")?)?),
                "--warmup" => warmup = num(&value("--warmup")?)?,
                "--report" => report = PathBuf::from(value("--report")?),
                "--label" => label = value("--label")?,
                "--screenshot" => cfg.screenshot = Some(PathBuf::from(value("--screenshot")?)),
                "--screenshot-after" => cfg.screenshot_after = num(&value("--screenshot-after")?)?,
                "--dialog" => cfg.open_dialog = true,
                "-h" | "--help" => return Err(USAGE.to_owned()),
                other => return Err(format!("unbekannte Option {other}\n\n{USAGE}")),
            }
        }
        cfg.tiles = cfg.tiles.clamp(1, 30);
        cfg.shares = cfg.shares.min(2);
        cfg.zoom = cfg.zoom.clamp(0.5, 4.0);
        if let Some(seconds) = bench_seconds {
            if label.is_empty() {
                label = format!("{}-{}pct", cfg.path.key(), (cfg.zoom * 100.0).round());
            }
            cfg.bench = Some(Bench { warmup_s: warmup, seconds, report, label });
        }
        Ok(cfg)
    }
}

fn num<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("ungültige Zahl: {s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bench_options() {
        let args = ["--path", "cpu", "--scale", "1.5", "--size", "1920x1080", "--bench", "60"];
        let cfg = Config::parse(args.iter().map(|s| (*s).to_owned())).unwrap();
        assert_eq!(cfg.path, RenderPath::Cpu);
        assert_eq!(cfg.window_px, Some([1920, 1080]));
        let bench = cfg.bench.unwrap();
        assert_eq!(bench.seconds, 60.0);
        assert_eq!(bench.label, "cpu-150pct");
    }
}
