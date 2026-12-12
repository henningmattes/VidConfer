//! Rendering path A: the workers already converted the frame to RGBA (SIMD); here it becomes
//! an egui-managed texture. The texture is allocated once per stream; later frames overwrite
//! it with `TextureHandle::set_partial([0, 0], ..)`, which egui_wgpu turns into a
//! `queue.write_texture` on the existing texture. (`TextureHandle::set` would create a new
//! wgpu texture and bind group for every frame; `--naive-upload` measures that variant.)

use std::sync::Arc;

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};

#[derive(Default)]
pub struct CpuVideo {
    textures: Vec<Option<TextureHandle>>,
    pub naive: bool,
}

impl CpuVideo {
    pub fn new(naive: bool) -> Self {
        Self { textures: Vec::new(), naive }
    }

    /// Hands the image to egui. Returns the number of bytes egui will upload.
    pub fn update(&mut self, ctx: &egui::Context, index: usize, image: Arc<ColorImage>) -> usize {
        if self.textures.len() <= index {
            self.textures.resize_with(index + 1, || None);
        }
        let bytes = image.width() * image.height() * 4;
        match &mut self.textures[index] {
            Some(tex) if !self.naive && tex.resolution() == image.resolution() => {
                tex.set_partial([0, 0], image, TextureOptions::LINEAR);
            }
            Some(tex) => tex.set(image, TextureOptions::LINEAR),
            slot @ None => {
                *slot = Some(ctx.load_texture(format!("video-{index}"), image, TextureOptions::LINEAR));
            }
        }
        bytes
    }

    pub fn texture(&self, index: usize) -> Option<TextureId> {
        self.textures.get(index)?.as_ref().map(TextureHandle::id)
    }

    /// Frees all textures (when switching to another rendering path).
    pub fn clear(&mut self) {
        self.textures.clear();
    }
}
