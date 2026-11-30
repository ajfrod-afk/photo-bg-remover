use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Instant,
};

use eframe::egui;
use image::RgbaImage;
use ort::session::{NoSelectedOutputs, RunOptions};

use crate::{
    imaging::{OutputFormat, apply_cutout, load_rgba_oriented, save_cutout, unique_output_path},
    model::{ActiveProvider, ComputePreference, InferenceEngine},
};

/// Commands sent from the UI thread to the background worker.
pub enum WorkerCommand {
    LoadModel {
        path: PathBuf,
        preference: ComputePreference,
    },
    ProcessSingle {
        path: PathBuf,
        decontaminate: bool,
    },
    RunBatch {
        jobs: Vec<PathBuf>,
        output_dir: PathBuf,
        format: OutputFormat,
        decontaminate: bool,
    },
    Shutdown,
}

/// Events sent from the background worker back to the UI thread.
pub enum WorkerEvent {
    ModelLoading {
        path: PathBuf,
    },
    ModelReady {
        path: PathBuf,
        active_provider: ActiveProvider,
        fallback_note: Option<String>,
        input_size: (u32, u32),
    },
    ModelError {
        path: PathBuf,
        message: String,
    },
    SingleStarted {
        path: PathBuf,
    },
    SingleCompleted {
        path: PathBuf,
        original: RgbaImage,
        cutout: RgbaImage,
        matte: Vec<f32>,
        elapsed_secs: f64,
        active_provider: ActiveProvider,
        fallback_note: Option<String>,
    },
    SingleError {
        path: PathBuf,
        message: String,
        canceled: bool,
    },
    BatchStarted {
        total: usize,
    },
    BatchItemStarted {
        index: usize,
    },
    BatchItemDone {
        index: usize,
        output_path: PathBuf,
        elapsed_secs: f64,
        active_provider: ActiveProvider,
        fallback_note: Option<String>,
    },
    BatchItemFailed {
        index: usize,
        message: String,
    },
    BatchFinished {
        succeeded: usize,
        failed: usize,
        canceled: bool,
    },
}

/// Thread handle and communication bridge for background ONNX inference.
pub struct WorkerHandle {
    tx: Sender<WorkerCommand>,
    rx: Receiver<WorkerEvent>,
    cancel_flag: Arc<AtomicBool>,
    active_run: Arc<Mutex<Option<Arc<RunOptions<NoSelectedOutputs>>>>>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl WorkerHandle {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let active_run: Arc<Mutex<Option<Arc<RunOptions<NoSelectedOutputs>>>>> =
            Arc::new(Mutex::new(None));

        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_active_run = Arc::clone(&active_run);

        let join_handle = thread::Builder::new()
            .name("bg-remover-worker".to_string())
            .spawn(move || {
                worker_loop(cmd_rx, evt_tx, ctx, worker_cancel, worker_active_run);
            })
            .expect("failed to spawn worker thread");

        Self {
            tx: cmd_tx,
            rx: evt_rx,
            cancel_flag,
            active_run,
            join_handle: Some(join_handle),
        }
    }

    pub fn send(&self, cmd: WorkerCommand) {
        self.cancel_flag.store(false, Ordering::SeqCst);
        let _ = self.tx.send(cmd);
    }

    pub fn request_cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.active_run.lock()
            && let Some(ref opts) = *guard
        {
            let _ = opts.terminate();
        }
    }

    pub fn poll_events(&self) -> Vec<WorkerEvent> {
        let mut events = Vec::new();
        while let Ok(evt) = self.rx.try_recv() {
            events.push(evt);
        }
        events
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.request_cancel();
        let _ = self.tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(
    cmd_rx: Receiver<WorkerCommand>,
    evt_tx: Sender<WorkerEvent>,
    ctx: egui::Context,
    cancel_flag: Arc<AtomicBool>,
    active_run: Arc<Mutex<Option<Arc<RunOptions<NoSelectedOutputs>>>>>,
) {
    let mut engine: Option<InferenceEngine> = None;

    let emit = |evt: WorkerEvent| {
        let _ = evt_tx.send(evt);
        ctx.request_repaint();
    };

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCommand::Shutdown => break,
            WorkerCommand::LoadModel { path, preference } => {
                emit(WorkerEvent::ModelLoading { path: path.clone() });
                match InferenceEngine::load(&path, preference) {
                    Ok(loaded) => {
                        emit(WorkerEvent::ModelReady {
                            path: loaded.model_path().to_path_buf(),
                            active_provider: loaded.active_provider(),
                            fallback_note: loaded.fallback_note().map(str::to_string),
                            input_size: loaded.input_size(),
                        });
                        engine = Some(loaded);
                    }
                    Err(err) => {
                        engine = None;
                        emit(WorkerEvent::ModelError {
                            path,
                            message: format!("{err:#}"),
                        });
                    }
                }
            }
            WorkerCommand::ProcessSingle {
                path,
                decontaminate,
            } => {
                emit(WorkerEvent::SingleStarted { path: path.clone() });

                let Some(eng) = engine.as_mut() else {
                    emit(WorkerEvent::SingleError {
                        path,
                        message: "No ONNX model is loaded yet.".to_string(),
                        canceled: false,
                    });
                    continue;
                };

                let rgba = match load_rgba_oriented(&path) {
                    Ok(img) => img,
                    Err(err) => {
                        emit(WorkerEvent::SingleError {
                            path,
                            message: format!("{err:#}"),
                            canceled: false,
                        });
                        continue;
                    }
                };

                if cancel_flag.load(Ordering::SeqCst) {
                    emit(WorkerEvent::SingleError {
                        path,
                        message: "Processing canceled.".to_string(),
                        canceled: true,
                    });
                    continue;
                }

                let run_opts = RunOptions::new().ok().map(Arc::new);
                if let Ok(mut guard) = active_run.lock() {
                    *guard = run_opts.clone();
                }

                let res = eng.infer_matte(&rgba, run_opts.as_deref(), &|| {
                    cancel_flag.load(Ordering::SeqCst)
                });

                if let Ok(mut guard) = active_run.lock() {
                    *guard = None;
                }

                match res {
                    Ok((matte, elapsed_secs)) => {
                        if cancel_flag.load(Ordering::SeqCst) {
                            emit(WorkerEvent::SingleError {
                                path,
                                message: "Processing canceled.".to_string(),
                                canceled: true,
                            });
                            continue;
                        }
                        let cutout = apply_cutout(&rgba, &matte, decontaminate);
                        emit(WorkerEvent::SingleCompleted {
                            path,
                            original: rgba,
                            cutout,
                            matte,
                            elapsed_secs,
                            active_provider: eng.active_provider(),
                            fallback_note: eng.fallback_note().map(str::to_string),
                        });
                    }
                    Err(err) => {
                        let canceled = cancel_flag.load(Ordering::SeqCst);
                        emit(WorkerEvent::SingleError {
                            path,
                            message: if canceled {
                                "Processing canceled.".to_string()
                            } else {
                                format!("{err:#}")
                            },
                            canceled,
                        });
                    }
                }
            }
            WorkerCommand::RunBatch {
                jobs,
                output_dir,
                format,
                decontaminate,
            } => {
                let total = jobs.len();
                emit(WorkerEvent::BatchStarted { total });

                if engine.is_none() {
                    for idx in 0..total {
                        emit(WorkerEvent::BatchItemFailed {
                            index: idx,
                            message: "No ONNX model is loaded.".to_string(),
                        });
                    }
                    emit(WorkerEvent::BatchFinished {
                        succeeded: 0,
                        failed: total,
                        canceled: false,
                    });
                    continue;
                }

                let mut succeeded = 0_usize;
                let mut failed = 0_usize;
                let mut canceled = false;

                for (index, input_path) in jobs.iter().enumerate() {
                    if cancel_flag.load(Ordering::SeqCst) {
                        canceled = true;
                        break;
                    }

                    emit(WorkerEvent::BatchItemStarted { index });
                    let item_t0 = Instant::now();

                    let rgba = match load_rgba_oriented(input_path) {
                        Ok(img) => img,
                        Err(err) => {
                            failed += 1;
                            emit(WorkerEvent::BatchItemFailed {
                                index,
                                message: format!("{err:#}"),
                            });
                            continue;
                        }
                    };

                    let run_opts = RunOptions::new().ok().map(Arc::new);
                    if let Ok(mut guard) = active_run.lock() {
                        *guard = run_opts.clone();
                    }

                    let eng = engine.as_mut().expect("checked engine.is_some()");
                    let infer_res = eng.infer_matte(&rgba, run_opts.as_deref(), &|| {
                        cancel_flag.load(Ordering::SeqCst)
                    });

                    if let Ok(mut guard) = active_run.lock() {
                        *guard = None;
                    }

                    if cancel_flag.load(Ordering::SeqCst) {
                        canceled = true;
                        emit(WorkerEvent::BatchItemFailed {
                            index,
                            message: "Canceled".to_string(),
                        });
                        break;
                    }

                    match infer_res {
                        Ok((matte, _)) => {
                            let cutout = apply_cutout(&rgba, &matte, decontaminate);
                            let stem = input_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("photo");
                            let out_path = unique_output_path(&output_dir, stem, format);
                            match save_cutout(&cutout, &out_path, format) {
                                Ok(()) => {
                                    succeeded += 1;
                                    emit(WorkerEvent::BatchItemDone {
                                        index,
                                        output_path: out_path,
                                        elapsed_secs: item_t0.elapsed().as_secs_f64(),
                                        active_provider: eng.active_provider(),
                                        fallback_note: eng.fallback_note().map(str::to_string),
                                    });
                                }
                                Err(err) => {
                                    failed += 1;
                                    emit(WorkerEvent::BatchItemFailed {
                                        index,
                                        message: format!("{err:#}"),
                                    });
                                }
                            }
                        }
                        Err(err) => {
                            failed += 1;
                            emit(WorkerEvent::BatchItemFailed {
                                index,
                                message: format!("{err:#}"),
                            });
                        }
                    }
                }

                emit(WorkerEvent::BatchFinished {
                    succeeded,
                    failed,
                    canceled,
                });
            }
        }
    }
}
