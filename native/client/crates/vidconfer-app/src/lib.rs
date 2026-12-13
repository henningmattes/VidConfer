//! VidConfer für Windows: the egui interface on top of `vidconfer-core`.

pub mod app;
mod file_dialog;
pub mod gpu_video;
pub mod icons;
mod png;
pub mod settings;
pub mod theme;
pub mod update;

pub use app::VidConferApp;

/// Window options: Direct3D 12 by default (gui-spike: factor 2-4 less CPU than Vulkan on the
/// test machine), `backend` "auto" leaves the choice to eframe/wgpu.
pub fn native_options(backend: &str) -> eframe::NativeOptions {
    use eframe::egui;
    use eframe::egui_wgpu::{WgpuSetup, wgpu};

    let viewport = egui::ViewportBuilder::default()
        .with_title("VidConfer")
        .with_app_id("vidconfer")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([900.0, 600.0]);
    let mut options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Wgpu, centered: true, ..Default::default() };
    options.wgpu_options.surface.present_mode = wgpu::PresentMode::AutoVsync;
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
