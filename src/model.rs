use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Instant,
};

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use ort::{
    environment::Environment,
    ep,
    session::{NoSelectedOutputs, RunOptions, Session, builder::GraphOptimizationLevel},
    value::{TensorRef, ValueType},
};

use crate::imaging::{logits_to_matte, preprocess_birefnet};

static ORT_ENV: OnceLock<Environment> = OnceLock::new();

/// User-selectable acceleration mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputePreference {
    AutoAccel,
    CpuOnly,
}

impl ComputePreference {
    pub fn label(self) -> &'static str {
        match self {
            Self::AutoAccel => {
                #[cfg(target_os = "windows")]
                {
                    "Auto GPU (DirectML) + CPU fallback"
                }
                #[cfg(target_os = "macos")]
                {
                    "Auto Apple Neural/GPU (CoreML) + CPU fallback"
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    "Auto (Multi-threaded CPU)"
                }
            }
            Self::CpuOnly => "CPU only",
        }
    }
}

/// Active execution provider currently powering the loaded ONNX session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveProvider {
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    DirectMl,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    CoreMl,
    Cpu,
}

impl ActiveProvider {
    pub fn badge(self) -> &'static str {
        match self {
            Self::DirectMl => "GPU (DirectML)",
            Self::CoreMl => "Apple Neural/GPU (CoreML)",
            Self::Cpu => "CPU",
        }
    }
}

/// Loaded offline BiRefNet ONNX runtime session.
pub struct InferenceEngine {
    session: Session,
    active_provider: ActiveProvider,
    fallback_note: Option<String>,
    model_path: PathBuf,
    input_name: String,
    output_name: String,
    input_w: u32,
    input_h: u32,
}

impl InferenceEngine {
    /// Finds a local `.onnx` model in executable, bundle/system resource, or current working directories.
    pub fn discover_default_model() -> Option<PathBuf> {
        let mut search_dirs = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            search_dirs.push(exe_dir.join("models"));
            // macOS .app bundle: Contents/MacOS/<bin> -> Contents/Resources/models
            search_dirs.push(exe_dir.join("../Resources/models"));
            // Linux /usr/bin/<bin> or /usr/lib/<pkg>/<bin> -> share/photo-bg-remover/models
            search_dirs.push(exe_dir.join("../share/photo-bg-remover/models"));
            search_dirs.push(exe_dir.join("../../share/photo-bg-remover/models"));
        }
        #[cfg(target_os = "linux")]
        search_dirs.push(PathBuf::from("/usr/share/photo-bg-remover/models"));
        if let Ok(cwd) = std::env::current_dir() {
            search_dirs.push(cwd.join("models"));
        }

        for dir in &search_dirs {
            let preferred = dir.join("birefnet.onnx");
            if preferred.is_file() {
                return Some(preferred);
            }
        }

        for dir in &search_dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                let mut candidates: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|entry| entry.path()))
                    .filter(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case("onnx"))
                    })
                    .collect();
                candidates.sort();
                if let Some(first) = candidates.into_iter().next() {
                    return Some(first);
                }
            }
        }

        None
    }

    /// Initializes the ONNX session from a local `.onnx` file without any network calls.
    pub fn load(model_path: &Path, preference: ComputePreference) -> Result<Self> {
        if !model_path.is_file() {
            bail!("Model file not found at '{}'", model_path.display());
        }

        let env = shared_ort_environment()?;
        let (session, active_provider, fallback_note) = match preference {
            ComputePreference::AutoAccel => build_accelerated_session(env, model_path)?,
            ComputePreference::CpuOnly => {
                let cpu_sess = build_cpu_session(env, model_path)?;
                (cpu_sess, ActiveProvider::Cpu, None)
            }
        };

        let (input_name, input_w, input_h) = inspect_input(&session)?;
        let output_name = inspect_output(&session)?;

        Ok(Self {
            session,
            active_provider,
            fallback_note,
            model_path: model_path.to_path_buf(),
            input_name,
            output_name,
            input_w,
            input_h,
        })
    }

    pub fn active_provider(&self) -> ActiveProvider {
        self.active_provider
    }

    pub fn fallback_note(&self) -> Option<&str> {
        self.fallback_note.as_deref()
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn input_size(&self) -> (u32, u32) {
        (self.input_w, self.input_h)
    }

    /// Runs BiRefNet segmentation and returns a `[0.0..=1.0]` alpha matte at `rgba`'s original dimensions.
    /// If DirectML fails during inference (and was not canceled), falls back cleanly to CPU and retries once.
    pub fn infer_matte(
        &mut self,
        rgba: &RgbaImage,
        run_options: Option<&RunOptions<NoSelectedOutputs>>,
        is_canceled: &dyn Fn() -> bool,
    ) -> Result<(Vec<f32>, f64)> {
        let t0 = Instant::now();
        let input_array = preprocess_birefnet(rgba, self.input_w, self.input_h)?;

        let raw_logits = match self.run_raw(&input_array, run_options) {
            Ok(logits) => logits,
            Err(err) => {
                if is_canceled() || self.active_provider == ActiveProvider::Cpu {
                    return Err(err);
                }
                // DirectML runtime failure fallback to CPU
                let env = shared_ort_environment()?;
                let cpu_sess = build_cpu_session(env, &self.model_path).with_context(|| {
                    format!("DirectML inference failed ({err:#}) and CPU fallback failed")
                })?;
                self.session = cpu_sess;
                self.active_provider = ActiveProvider::Cpu;
                let detail = format!("{err:#}");
                let note = if detail.contains("887A0020") || detail.contains("887A0005") {
                    "GPU timed out or ran out of VRAM under DirectML; switched automatically to CPU".to_string()
                } else {
                    format!("Switched to CPU fallback after GPU inference error: {detail}")
                };
                self.fallback_note = Some(note);
                self.run_raw(&input_array, run_options)?
            }
        };

        let (orig_w, orig_h) = rgba.dimensions();
        let matte = logits_to_matte(&raw_logits, self.input_w, self.input_h, orig_w, orig_h)?;
        Ok((matte, t0.elapsed().as_secs_f64()))
    }

    fn run_raw(
        &mut self,
        input_array: &ndarray::Array4<f32>,
        run_options: Option<&RunOptions<NoSelectedOutputs>>,
    ) -> Result<Vec<f32>> {
        let tensor_ref = TensorRef::from_array_view(input_array.view())
            .context("Failed to create ONNX input tensor view")?;
        let inputs = ort::inputs![self.input_name.as_str() => tensor_ref];
        let outputs = match run_options {
            Some(opts) => self.session.run_with_options(inputs, opts),
            None => self.session.run(inputs),
        }
        .context("ONNX inference failed")?;

        let logits: Vec<f32> = if let Some(v) = outputs.get(self.output_name.as_str()) {
            v.try_extract_array::<f32>()
                .context("Failed to extract float32 mask tensor from model output")?
                .iter()
                .copied()
                .collect()
        } else if let Some((_, v)) = outputs.iter().next() {
            v.try_extract_array::<f32>()
                .context("Failed to extract float32 mask tensor from model output")?
                .iter()
                .copied()
                .collect()
        } else {
            bail!("Model produced no output tensors");
        };

        Ok(logits)
    }
}

fn ort_builder_err<T>(res: std::result::Result<T, ort::Error<ort::session::builder::SessionBuilder>>) -> Result<T> {
    res.map_err(|e| anyhow::anyhow!("{e}"))
}

fn shared_ort_environment() -> Result<&'static Environment> {
    if let Some(env) = ORT_ENV.get() {
        return Ok(env);
    }
    let env = ort::init()
        .with_name("photo-bg-remover")
        .with_telemetry(false)
        .build()
        .context("Failed to initialize ONNX Runtime environment")?;
    let _ = ORT_ENV.set(env);
    ORT_ENV
        .get()
        .context("ONNX Runtime environment initialization race")
}

#[cfg(target_os = "windows")]
fn build_accelerated_session(
    env: &Environment,
    model_path: &Path,
) -> Result<(Session, ActiveProvider, Option<String>)> {
    match build_directml_session(env, model_path) {
        Ok(sess) => Ok((sess, ActiveProvider::DirectMl, None)),
        Err(dml_err) => {
            let cpu_sess = build_cpu_session(env, model_path).with_context(|| {
                format!("DirectML init failed ({dml_err:#}) and CPU fallback also failed")
            })?;
            Ok((
                cpu_sess,
                ActiveProvider::Cpu,
                Some(format!("DirectML unavailable ({dml_err:#}); running on CPU")),
            ))
        }
    }
}

#[cfg(target_os = "macos")]
fn build_accelerated_session(
    env: &Environment,
    model_path: &Path,
) -> Result<(Session, ActiveProvider, Option<String>)> {
    match build_coreml_session(env, model_path) {
        Ok(sess) => Ok((sess, ActiveProvider::CoreMl, None)),
        Err(cml_err) => {
            let cpu_sess = build_cpu_session(env, model_path).with_context(|| {
                format!("CoreML init failed ({cml_err:#}) and CPU fallback also failed")
            })?;
            Ok((
                cpu_sess,
                ActiveProvider::Cpu,
                Some(format!("CoreML unavailable ({cml_err:#}); running on CPU")),
            ))
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn build_accelerated_session(
    env: &Environment,
    model_path: &Path,
) -> Result<(Session, ActiveProvider, Option<String>)> {
    let cpu_sess = build_cpu_session(env, model_path)?;
    Ok((cpu_sess, ActiveProvider::Cpu, None))
}

#[cfg(target_os = "windows")]
fn build_directml_session(env: &Environment, model_path: &Path) -> Result<Session> {
    // ONNX Runtime DirectML requires memory pattern disabled and sequential execution.
    let builder = Session::builder(env)?;
    let builder = ort_builder_err(builder.with_optimization_level(GraphOptimizationLevel::Level3))?;
    let builder = ort_builder_err(builder.with_parallel_execution(false))?;
    let builder = ort_builder_err(builder.with_memory_pattern(false))?;
    let mut builder = ort_builder_err(builder.with_execution_providers([
        ep::DirectML::default()
            .with_performance_preference(ep::directml::PerformancePreference::HighPerformance)
            .build(),
    ]))?;
    builder
        .commit_from_file(model_path)
        .context("Failed to build DirectML ONNX session")
}

#[cfg(target_os = "macos")]
fn build_coreml_session(env: &Environment, model_path: &Path) -> Result<Session> {
    let builder = Session::builder(env)?;
    let builder = ort_builder_err(builder.with_optimization_level(GraphOptimizationLevel::Level3))?;
    let builder = ort_builder_err(builder.with_parallel_execution(false))?;
    let mut builder = ort_builder_err(builder.with_execution_providers([
        ep::CoreML::default().build(),
    ]))?;
    builder
        .commit_from_file(model_path)
        .context("Failed to build CoreML ONNX session")
}

fn build_cpu_session(env: &Environment, model_path: &Path) -> Result<Session> {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(16))
        .unwrap_or(4);
    let builder = Session::builder(env)?;
    let builder = ort_builder_err(builder.with_optimization_level(GraphOptimizationLevel::Level3))?;
    let builder = ort_builder_err(builder.with_intra_threads(threads))?;
    let builder = ort_builder_err(builder.with_parallel_execution(false))?;
    let mut builder = ort_builder_err(builder.with_memory_pattern(true))?;
    builder
        .commit_from_file(model_path)
        .context("Failed to build CPU ONNX session")
}

fn inspect_input(session: &Session) -> Result<(String, u32, u32)> {
    let input = session
        .inputs()
        .first()
        .context("ONNX model has no inputs")?;
    let name = input.name().to_string();
    let (mut w, mut h) = (1024_u32, 1024_u32);
    if let ValueType::Tensor { shape, .. } = input.dtype()
        && shape.len() == 4
    {
        if shape[2] > 0 {
            h = shape[2] as u32;
        }
        if shape[3] > 0 {
            w = shape[3] as u32;
        }
    }
    Ok((name, w, h))
}

fn inspect_output(session: &Session) -> Result<String> {
    let output = session
        .outputs()
        .first()
        .context("ONNX model has no outputs")?;
    Ok(output.name().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imaging::apply_cutout;
    use image::Rgba;

    #[test]
    #[ignore = "requires offline models/birefnet.onnx"]
    fn birefnet_end_to_end_smoke_test() {
        let model_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/birefnet.onnx");
        let mut engine = InferenceEngine::load(&model_path, ComputePreference::AutoAccel)
            .expect("BiRefNet model should load");
        println!(
            "Loaded model with provider={} input={:?} fallback={:?}",
            engine.active_provider().badge(),
            engine.input_size(),
            engine.fallback_note()
        );

        let (w, h) = (512_u32, 512_u32);
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 - 256.0;
                let dy = y as f32 - 256.0;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 130.0 {
                    // Warm textured subject
                    let shade = (180.0 + 40.0 * (dx / 130.0)) as u8;
                    img.put_pixel(x, y, Rgba([shade, 85, 50, 255]));
                } else {
                    // Soft sky backdrop gradient
                    let b = (210.0 - 40.0 * (y as f32 / h as f32)) as u8;
                    img.put_pixel(x, y, Rgba([135, 175, b, 255]));
                }
            }
        }

        let (matte, elapsed) = engine
            .infer_matte(&img, None, &|| false)
            .expect("inference should succeed");
        println!(
            "Inference finished in {:.2}s via {} (fallback={:?})",
            elapsed,
            engine.active_provider().badge(),
            engine.fallback_note()
        );

        let cutout = apply_cutout(&img, &matte, true);
        let center_alpha = cutout.get_pixel(256, 256)[3];
        let corner_alpha = cutout.get_pixel(12, 12)[3];
        println!("center_alpha={center_alpha}, corner_alpha={corner_alpha}");
        assert!(center_alpha > 200, "center should be opaque foreground");
        assert!(corner_alpha < 50, "corner should be transparent background");
    }
}
