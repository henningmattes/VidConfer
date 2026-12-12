//! The selfie segmentation model of the web app (`assets/models/selfie-segmentation.onnx`,
//! MediaPipe Selfie Segmentation, Apache-2.0, see `licenses/models`), embedded in the
//! executable and run with tract (pure Rust, CPU).
//!
//! Like `segmentation.worker.ts`, the bytes are checked against the SHA-256 pinned in
//! `assets/models/model-manifest.json` before a session is created, and the input and output
//! layout is verified: `pixel_values` float32 [1, 3, 256, 256] (planar RGB in 0..1) to
//! `alphas` float32 [1, 1, 256, 256] (person probabilities in 0..1, no sigmoid).

use std::sync::Arc;

use sha2::{Digest, Sha256};
use tract_onnx::prelude::*;

use super::matte::MODEL_SIZE;

/// The unchanged model file, embedded at build time.
pub static MODEL_BYTES: &[u8] = include_bytes!("../../../../../../assets/models/selfie-segmentation.onnx");
/// The manifest that pins the model's SHA-256 (also used by the web app).
pub static MANIFEST: &str = include_str!("../../../../../../assets/models/model-manifest.json");

const INPUT_NAME: &str = "pixel_values";
const OUTPUT_NAME: &str = "alphas";

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Checks `bytes` against the manifest: file name, size and SHA-256.
pub fn verify(bytes: &[u8], manifest: &str) -> Result<(), String> {
    let manifest: serde_json::Value = serde_json::from_str(manifest).map_err(|_| "model-manifest")?;
    if manifest["file"] != "selfie-segmentation.onnx" {
        return Err("model-manifest".into());
    }
    let pinned = manifest["sha256"].as_str().ok_or("model-manifest")?;
    if pinned.len() != 64 || manifest["bytes"].as_u64() != Some(bytes.len() as u64) {
        return Err("model-checksum".into());
    }
    if sha256_hex(bytes) != pinned {
        return Err("model-checksum".into());
    }
    Ok(())
}

type Plan = Arc<TypedRunnableModel>;

/// A loaded, verified model. `infer` may be called from several threads.
pub struct Model {
    plan: Plan,
}

impl Model {
    /// Verifies and loads the embedded model.
    pub fn load() -> Result<Model, String> {
        Self::load_from(MODEL_BYTES, MANIFEST)
    }

    pub fn load_from(bytes: &[u8], manifest: &str) -> Result<Model, String> {
        verify(bytes, manifest)?;
        let size = MODEL_SIZE;
        let fail = |e: TractError| format!("model: {e:?}");
        let model = tract_onnx::onnx().model_for_read(&mut std::io::Cursor::new(bytes)).map_err(fail)?;
        let inputs = model.input_outlets().map_err(fail)?;
        let outputs = model.output_outlets().map_err(fail)?;
        // ONNX output names become outlet labels in tract (the node is the last operator).
        let named = |outlet: OutletId, name: &str| model.node(outlet.node).name == name || model.outlet_label(outlet) == Some(name);
        if inputs.len() != 1 || outputs.len() != 1 || !named(inputs[0], INPUT_NAME) || !named(outputs[0], OUTPUT_NAME) {
            return Err("model-layout".into());
        }
        // The graph declares a symbolic batch ("batch_size"); VidConfer always uses 1.
        let typed = model.into_typed().map_err(fail)?;
        let batch = typed.symbols.sym("batch_size");
        let typed = typed.set_symbols(&std::collections::HashMap::from([(batch, TDim::from(1))])).map_err(fail)?;
        let input = typed.input_fact(0).map_err(fail)?.clone();
        if input.datum_type != f32::datum_type() || input.shape.as_concrete() != Some(&[1, 3, size, size][..]) {
            return Err("model-layout".into());
        }
        let plan = typed.into_optimized().and_then(|m| m.into_runnable()).map_err(fail)?;
        Ok(Model { plan })
    }

    /// Runs the model: planar RGB in 0..1 (3 × 256 × 256) to 256 × 256 person probabilities.
    pub fn infer(&self, values: &[f32], probabilities: &mut [f32]) -> Result<(), String> {
        let n = MODEL_SIZE * MODEL_SIZE;
        if values.len() != 3 * n || probabilities.len() != n {
            return Err("mask-layout".into());
        }
        let input = Tensor::from_shape(&[1, 3, MODEL_SIZE, MODEL_SIZE], values).map_err(|e| format!("model: {e}"))?;
        let outputs = self.plan.run(tvec!(input.into())).map_err(|e| format!("model: {e}"))?;
        let output = outputs.first().ok_or("mask-layout")?;
        if output.shape() != [1, 1, MODEL_SIZE, MODEL_SIZE] {
            return Err("mask-layout".into());
        }
        let data = output.to_plain_array_view::<f32>().map_err(|_| "mask-layout")?;
        if data.len() != n {
            return Err("mask-layout".into());
        }
        for (target, value) in probabilities.iter_mut().zip(data.iter()) {
            *target = *value;
        }
        Ok(())
    }
}
