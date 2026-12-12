//! VidConfer native GUI spike: egui/eframe gallery with 30 synthetic live video tiles and
//! 1080p screen shares, two switchable rendering paths (CPU RGBA vs. wgpu YUV shader).

pub mod app;
pub mod config;
pub mod convert;
pub mod cpu_video;
pub mod gpu_video;
pub mod icons;
pub mod png;
pub mod stats;
pub mod synth;
pub mod theme;

pub use app::SpikeApp;
pub use config::{Config, RenderPath};

/// Native window options for `eframe::run_native`.
pub fn native_options(cfg: &Config) -> eframe::NativeOptions {
    use eframe::egui;
    use eframe::egui_wgpu::{WgpuSetup, wgpu};

    let [w, h] = cfg.window_px.unwrap_or([1600, 900]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VidConfer – egui-Prototyp")
        .with_app_id("vidconfer-gui-spike")
        // Logical size; corrected after the first frames if the monitor is scaled.
        .with_inner_size([w as f32, h as f32])
        .with_min_inner_size([800.0, 500.0]);
    if cfg.borderless {
        viewport = viewport
            .with_decorations(false)
            .with_position([0.0, 0.0])
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
    }
    let mut options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        centered: !cfg.borderless,
        ..Default::default()
    };
    options.wgpu_options.surface.present_mode =
        if cfg.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
    // Default on Windows: Direct3D 12. eframe/wgpu would pick Vulkan on the NVIDIA test machine,
    // where `Queue::write_texture` was ~7x slower (see measurements.md). "auto" keeps
    // eframe's choice (env var WGPU_BACKEND still applies).
    let backend = cfg.backend.as_deref().unwrap_or(if cfg!(windows) { "dx12" } else { "auto" });
    if let WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup {
        create.instance_descriptor.backends = match backend {
            "dx12" => wgpu::Backends::DX12,
            "vulkan" => wgpu::Backends::VULKAN,
            "gl" => wgpu::Backends::GL,
            _ => create.instance_descriptor.backends,
        };
    }
    options
}
