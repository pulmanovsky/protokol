// Commit name to recover the serial whisper engine processing for smaller meetings [Slower processing but dooes not fail] - "before parallel processing implementation"

use std::path::{PathBuf};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use whisper_rs::{WhisperContext, WhisperContextParameters, FullParams, SamplingStrategy};
use serde::{Serialize, Deserialize};
use anyhow::{Result, anyhow};
use reqwest::Client;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use crate::config::WHISPER_MODEL_CATALOG;
use super::acceleration::{whisper_context_acceleration_for, WhisperCompiledBackend};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ModelStatus {
    Available,
    Missing,
    Downloading { progress: u8 },
    Error(String),
    Corrupted { file_size: u64, expected_min_size: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub path: PathBuf,
    pub size_mb: u32,
    pub accuracy: String,
    pub speed: String,
    pub status: ModelStatus,
    pub description: String,
    /// The file is this organisation's fine-tuned copy (`config::tuned_model_file`)
    #[serde(default)]
    pub tuned: bool,
}

struct ActiveDownload {
    cancellation: CancellationToken,
    completion: watch::Sender<bool>,
}

#[cfg(test)]
struct DownloadStateTestHook {
    cancellation_first_lock_acquired: tokio::sync::Notify,
    continue_cancellation: tokio::sync::Notify,
    discovery_active_lock_acquired: tokio::sync::Notify,
    continue_discovery: tokio::sync::Notify,
}

#[derive(Debug, thiserror::Error)]
#[error("Download cancelled by user")]
pub(crate) struct DownloadCancelled;

pub(crate) fn is_download_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<DownloadCancelled>().is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CancelDownloadOutcome {
    Cancelled,
    Pending,
}

const CANCEL_DOWNLOAD_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Download progress: percent, bytes downloaded, total bytes (0 if the server sends no Content-Length).
pub type DownloadProgressCallback = Box<dyn Fn(u8, u64, u64) + Send>;

tokio::task_local! {
    /// Dictionary terms to put first in the prompt while a piece is
    /// recognised inside [`PROMPT_TERMS`]`.scope(…)` (the terms this piece
    /// seems to hold); the rest of the dictionary follows as usual
    pub static PROMPT_TERMS: Vec<String>;
}

/// The Ukrainian initial prompt, with as many dictionary terms as fit in
/// Whisper's prompt window, counted in the model's own tokens
pub(super) fn initial_prompt_for(ctx: &WhisperContext, language: Option<&str>) -> Option<String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LOGGED_TOKENS: AtomicUsize = AtomicUsize::new(0);
    let max = crate::ukrainian::MAX_WHISPER_PROMPT_TOKENS;
    let count = |p: &str| ctx.tokenize(p, 2 * max).map(|t| t.len()).ok();
    let mut terms = PROMPT_TERMS.try_with(|t| t.clone()).unwrap_or_default();
    for t in crate::ukrainian::glossary_terms() {
        if !terms.contains(&t) {
            terms.push(t);
        }
    }
    let prompt = crate::ukrainian::whisper_initial_prompt_fitting(
        language,
        &terms,
        |p| count(p).is_some_and(|n| n <= max),
    )?;
    let tokens = count(&prompt).unwrap_or(0);
    if LOGGED_TOKENS.swap(tokens, Ordering::Relaxed) != tokens {
        log::info!("Whisper initial prompt: {} tokens, {} chars", tokens, prompt.chars().count());
    }
    Some(prompt)
}

/// With auto-detection, logs which language Whisper heard
fn log_detected_language(state: &whisper_rs::WhisperState, auto_detect: bool) {
    if !auto_detect {
        return;
    }
    let id = state.full_lang_id_from_state();
    log::info!("Detected language: {}", whisper_rs::get_lang_str(id).unwrap_or("?"));
}

/// How a piece of sound is heard
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Usual,
    /// For speech that gave (next to) no words the usual way: nothing is
    /// skipped as «no speech» and no initial prompt is given (a poor sound
    /// can make Whisper skip a whole piece, or repeat its prompt, which is
    /// then dropped)
    Again,
    /// For a piece Whisper got stuck in, writing one phrase over and over: as
    /// `Again`, and when it gets stuck once more, five different tries are
    /// made at each next step instead of nearly the same one
    Unstuck,
}

/// What was heard in a piece of sound
#[derive(Debug, Clone, Default)]
pub struct Heard {
    pub text: String,
    /// A time for every word of the text, in seconds within the piece
    pub words: Vec<(String, f64)>,
    /// How sure Whisper was of each word (0..1)
    pub probs: Vec<f32>,
    /// Phrases Whisper got stuck on; the text has each of them once
    pub loops: Vec<super::loops::Loop>,
}

pub struct WhisperEngine {
    models_dir: PathBuf,
    current_context: Arc<RwLock<Option<WhisperContext>>>,
    current_model: Arc<RwLock<Option<String>>>,
    /// The underline bars of the model loaded (a fine-tuned one has its own)
    bars: Arc<RwLock<crate::ukrainian::doubt::Thresholds>>,
    available_models: Arc<RwLock<HashMap<String, ModelInfo>>>,
    // State tracking for smart logging
    last_transcription_was_short: Arc<RwLock<bool>>,
    short_audio_warning_logged: Arc<RwLock<bool>>,
    // Performance optimization: reduce logging frequency
    transcription_count: Arc<RwLock<u64>>,
    // A model remains active until its owning worker has completed cleanup.
    active_downloads: Arc<Mutex<HashMap<String, Arc<ActiveDownload>>>>,
    /// One piece of sound at a time: whisper.cpp is not safe with one loaded
    /// model used by two threads at once (whisper.h), and a recording's live
    /// text can run while the speakers of the previous one are recognised.
    /// The live text goes first (`hearing.rs`)
    hearing: Arc<super::hearing::Hearing>,
    /// Work that needs the loaded model for minutes (a meeting's speakers,
    /// recognising a meeting again, an import) holds it: the end of a
    /// recording or of another such job then leaves the model loaded
    /// instead of taking it away in the middle of that work
    holds: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    download_state_test_hook: std::sync::Mutex<Option<Arc<DownloadStateTestHook>>>,
}

/// How a recognition that found no model loaded fails (`is_no_model`)
pub const NO_MODEL: &str = "No model loaded";

/// The error says the model was not loaded when the sound came to it
pub fn is_no_model(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains(NO_MODEL)
}

/// A hold on the loaded model (`WhisperEngine::hold`); let go when dropped
pub struct ModelHold(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ModelHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl WhisperEngine {
    /// Detect available GPU acceleration capabilities
    fn detect_gpu_acceleration() -> bool {
        match WhisperCompiledBackend::current() {
            WhisperCompiledBackend::Metal => {
                log::info!("macOS detected - attempting to enable Metal GPU acceleration");
                true
            }
            WhisperCompiledBackend::Cuda => {
                log::info!("CUDA feature enabled - attempting GPU acceleration");
                true
            }
            WhisperCompiledBackend::Vulkan => {
                log::info!("Vulkan feature enabled - attempting GPU acceleration");
                true
            }
            WhisperCompiledBackend::HipBlas => {
                log::info!("HIP BLAS feature enabled - attempting GPU acceleration");
                true
            }
            WhisperCompiledBackend::Cpu => {
                log::info!("No GPU acceleration features detected - using CPU processing");
                false
            }
        }
    }

    pub fn new() -> Result<Self> {
        Self::new_with_models_dir(None)
    }

    /// Create a new WhisperEngine with optional custom models directory
    /// If models_dir is None, uses default location (app data dir for production, local for dev)
    pub fn new_with_models_dir(models_dir: Option<PathBuf>) -> Result<Self> {
        // PERFORMANCE: Suppress verbose whisper.cpp and Metal logs
        // These C library logs bypass Rust logging and clutter output
        // Set environment variables to reduce C library verbosity
        std::env::set_var("GGML_METAL_LOG_LEVEL", "1"); // 0=off, 1=error, 2=warn, 3=info
        std::env::set_var("WHISPER_LOG_LEVEL", "1");    // Reduce whisper.cpp verbosity

        let models_dir = if let Some(dir) = models_dir {
            // Use provided directory (for production with app_data_dir)
            dir
        } else {
            // Fallback: determine based on debug/release mode
            let current_dir = std::env::current_dir()
                .map_err(|e| anyhow!("Failed to get current directory: {}", e))?;

            // Development: Use frontend/models or backend directories
            // Production: Use system directories (should be overridden by caller)
            if cfg!(debug_assertions) {
                // Development mode - try frontend and backend directories
                if current_dir.join("models").exists() {
                    current_dir.join("models")
                } else if current_dir.join("../models").exists() {
                    current_dir.join("../models")
                } else if current_dir.join("backend/whisper-server-package/models").exists() {
                    current_dir.join("backend/whisper-server-package/models")
                } else if current_dir.join("../backend/whisper-server-package/models").exists() {
                    current_dir.join("../backend/whisper-server-package/models")
                } else {
                    // Create models directory in current directory for development
                    current_dir.join("models")
                }
            } else {
                // Production mode fallback (shouldn't reach here, caller should provide path)
                log::warn!("WhisperEngine: No models directory provided, using fallback path");
                dirs::data_dir()
                    .or_else(|| dirs::home_dir())
                    .ok_or_else(|| anyhow!("Could not find system data directory"))?
                    .join(crate::identity::IDENTIFIER)
                    .join("models")
            }
        };
        
        log::info!("WhisperEngine using models directory: {}", models_dir.display());
        log::info!("Debug mode: {}", cfg!(debug_assertions));

        // Log acceleration capabilities
        let gpu_support = Self::detect_gpu_acceleration();
        log::info!("Hardware acceleration support: {}", if gpu_support { "enabled" } else { "disabled" });

        #[cfg(feature = "metal")]
        log::info!("Apple Metal GPU support: enabled");

        #[cfg(feature = "openblas")]
        log::info!("OpenBLAS CPU optimization: enabled");

        #[cfg(feature = "coreml")]
        log::info!("Apple CoreML support: enabled");

        #[cfg(feature = "cuda")]
        log::info!("NVIDIA CUDA support: enabled");

        #[cfg(feature = "vulkan")]
        log::info!("Vulkan GPU support: enabled");

        #[cfg(feature = "openmp")]
        log::info!("OpenMP parallel processing: enabled");
        
        let engine = Self {
            models_dir,
            current_context: Arc::new(RwLock::new(None)),
            current_model: Arc::new(RwLock::new(None)),
            bars: Arc::new(RwLock::new(crate::ukrainian::doubt::Thresholds::DEFAULT)),
            available_models: Arc::new(RwLock::new(HashMap::new())),
            // Initialize state tracking
            last_transcription_was_short: Arc::new(RwLock::new(false)),
            short_audio_warning_logged: Arc::new(RwLock::new(false)),
            // Performance optimization: reduce logging frequency
            transcription_count: Arc::new(RwLock::new(0)),
            active_downloads: Arc::new(Mutex::new(HashMap::new())),
            hearing: Arc::new(super::hearing::Hearing::default()),
            holds: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            download_state_test_hook: std::sync::Mutex::new(None),
        };
        
        Ok(engine)
    }

    #[cfg(test)]
    fn test_hook(&self) -> Option<Arc<DownloadStateTestHook>> {
        self.download_state_test_hook
            .lock()
            .expect("download state test hook mutex should not be poisoned")
            .clone()
    }
    
    pub async fn discover_models(&self) -> Result<Vec<ModelInfo>> {
        let models_dir = &self.models_dir;
        let mut models = Vec::new();
        // Use centralized model catalog from config.rs
        let model_configs = WHISPER_MODEL_CATALOG;

        for &(name, filename, size_mb, accuracy, speed, description) in model_configs {
            let tuned_path = crate::config::tuned_model_file(models_dir, filename);
            let tuned = tuned_path.is_some();
            let model_path = tuned_path.unwrap_or_else(|| models_dir.join(filename));
            let status = if model_path.exists() {
                // Check if file size is reasonable (at least 1MB for a valid model)
                match std::fs::metadata(&model_path) {
                    Ok(metadata) => {
                        let file_size_bytes = metadata.len();
                        let file_size_mb = file_size_bytes / (1024 * 1024);
                        let expected_min_size_mb = (size_mb as f64 * 0.9) as u64; // Allow 90% of expected size as minimum for more accurate corruption detection

                        if file_size_mb >= expected_min_size_mb && file_size_mb > 1 {
                            // File size looks good, but let's also check if it's a valid GGML file
                            match self.validate_model_file(&model_path).await {
                                Ok(_) => ModelStatus::Available,
                                Err(_) => {
                                    log::warn!("Model file {} has correct size but appears corrupted (failed validation)",
                                             filename);
                                    ModelStatus::Corrupted {
                                        file_size: file_size_bytes,
                                        expected_min_size: (expected_min_size_mb * 1024 * 1024) as u64
                                    }
                                }
                            }
                        } else if file_size_mb > 0 {
                            log::warn!("Model file {} exists but is corrupted ({} MB, expected ~{} MB)",
                                     filename, file_size_mb, size_mb);
                            ModelStatus::Corrupted {
                                file_size: file_size_bytes,
                                expected_min_size: (expected_min_size_mb * 1024 * 1024) as u64
                            }
                        } else {
                            ModelStatus::Missing
                        }
                    }
                    Err(_) => ModelStatus::Missing
                }
            } else {
                ModelStatus::Missing
            };
            
            let model_info = ModelInfo {
                name: name.to_string(),
                path: model_path,
                size_mb: size_mb as u32,
                accuracy: accuracy.to_string(),
                speed: speed.to_string(),
                status,
                description: description.to_string(),
                tuned,
            };
            
            models.push(model_info);
        }
        
        let active_downloads = self.active_downloads.lock().await;
        #[cfg(test)]
        if let Some(hook) = self.test_hook() {
            hook.discovery_active_lock_acquired.notify_one();
            hook.continue_discovery.notified().await;
        }
        let mut available_models = self.available_models.write().await;
        for model in &mut models {
            if active_downloads.contains_key(&model.name) {
                let progress = available_models
                    .get(&model.name)
                    .and_then(|cached| match cached.status {
                        ModelStatus::Downloading { progress } => Some(progress),
                        _ => None,
                    })
                    .unwrap_or(0);
                model.status = ModelStatus::Downloading { progress };
            }
        }
        available_models.clear();
        for model in &models {
            available_models.insert(model.name.clone(), model.clone());
        }
        
        Ok(models)
    }
    
    pub async fn load_model(&self, model_name: &str) -> Result<()> {
        let models = self.available_models.read().await;
        let model_info = models.get(model_name)
            .ok_or_else(|| anyhow!("Model {} not found", model_name))?;

        match model_info.status {
            ModelStatus::Available => {
                // FIX 5: Check if this model is already loaded
                if let Some(current_model) = self.current_model.read().await.as_ref() {
                    if current_model == model_name {
                        log::info!("Model {} is already loaded, skipping reload", model_name);
                        return Ok(());
                    }

                    // FIX 5: Unload current model before loading new one
                    log::info!("Unloading current model '{}' before loading '{}'", current_model, model_name);
                    self.unload_model().await;
                }

                log::info!("Loading model: {}{}", model_name, if model_info.tuned { " (fine-tuned on this organisation's meetings)" } else { "" });

                // PERFORMANCE OPTIMIZATION: Use comprehensive hardware profile for optimal GPU configuration
                let hardware_profile = crate::audio::HardwareProfile::detect();
                let adaptive_config = hardware_profile.get_whisper_config();
                let acceleration = whisper_context_acceleration_for(
                    WhisperCompiledBackend::current(),
                    hardware_profile.gpu_type,
                    hardware_profile.performance_tier,
                );

                let context_param = WhisperContextParameters {
                    use_gpu: acceleration.use_gpu,
                    gpu_device: acceleration.gpu_device,
                    flash_attn: acceleration.flash_attn,
                    ..Default::default()
                };

                log::info!(
                    "Whisper acceleration decision: compiled_backend={} runtime_detected_gpu={:?} use_gpu={} flash_attn={} gpu_device={}",
                    acceleration.compiled_backend.as_str(),
                    acceleration.runtime_detected_gpu,
                    acceleration.use_gpu,
                    acceleration.flash_attn,
                    acceleration.gpu_device,
                );

                // PERFORMANCE: Suppress verbose C library logs during model loading
                // This hides the excessive Metal/GGML initialization logs in release builds
                let ctx = {
                    // let _suppressor = crate::whisper_engine::StderrSuppressor::new();

                    // Load whisper context with hardware-optimized parameters
                    WhisperContext::new_with_params(&model_info.path, context_param)
                        .map_err(|e| anyhow!("Failed to load model {}: {}", model_name, e))?
                    // Suppressor dropped here, stderr restored
                };

                // Update current context and model
                *self.current_context.write().await = Some(ctx);
                *self.current_model.write().await = Some(model_name.to_string());
                *self.bars.write().await = if model_info.tuned {
                    crate::learning::versions::bars_beside(&model_info.path)
                } else {
                    crate::ukrainian::doubt::Thresholds::DEFAULT
                };

                // Enhanced acceleration status reporting
                let acceleration_status = acceleration.status_label();

                log::info!("Successfully loaded model: {} with {} (Performance Tier: {:?}, Beam Size: {}, Threads: {:?})",
                          model_name, acceleration_status, hardware_profile.performance_tier,
                          adaptive_config.beam_size, adaptive_config.max_threads);
                Ok(())
            },
            ModelStatus::Missing => {
                Err(anyhow!("Model {} is not downloaded", model_name))
            },
            ModelStatus::Downloading { .. } => {
                Err(anyhow!("Model {} is currently downloading", model_name))
            },
            ModelStatus::Error(ref err) => {
                Err(anyhow!("Model {} has error: {}", model_name, err))
            },
            ModelStatus::Corrupted { .. } => {
                Err(anyhow!("Model {} is corrupted and cannot be loaded", model_name))
            }
        }
    }

    pub async fn unload_model(&self) -> bool  {
        let mut ctx_guard = self.current_context.write().await;
        let unloaded = ctx_guard.take().is_some();
        if unloaded {
            log::info!("📉Whisper model unloaded");
        }

        let mut model_name_guard = self.current_model.write().await;
        model_name_guard.take();

        unloaded
    }

    /// Keeps the model loaded for as long as the hold lives (see `holds`)
    pub fn hold(&self) -> ModelHold {
        self.holds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ModelHold(Arc::clone(&self.holds))
    }

    /// Some work holds the model (`hold`)
    pub fn held(&self) -> bool {
        self.holds.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Unloads the model unless some work holds it: what the end of a
    /// recording or of an import uses. False when nothing was unloaded.
    /// Leaving the app and loading another model unload it all the same
    /// (`unload_model`). The caller says in the journal that the model was
    /// kept: this module's lines stay out of it (`logfile.rs`).
    pub async fn unload_unless_held(&self) -> bool {
        if self.held() {
            return false;
        }
        self.unload_model().await
    }

    pub async fn get_current_model(&self) -> Option<String> {
        self.current_model.read().await.clone()
    }

    /// Below what confidence a word the loaded model heard is underlined
    pub async fn bars(&self) -> crate::ukrainian::doubt::Thresholds {
        *self.bars.read().await
    }

    /// Loads the model in use again from disk, after the fine-tuned version
    /// for it changed (`learning`). The old one keeps working until the new
    /// one is loaded, so recognition is never left without a model.
    pub async fn reload_model(&self) -> Result<()> {
        let Some(name) = self.get_current_model().await else {
            self.discover_models().await?;
            return Ok(());
        };
        self.discover_models().await?;
        // `load_model` skips the model that is loaded already
        *self.current_model.write().await = None;
        let result = self.load_model(&name).await;
        if result.is_err() {
            *self.current_model.write().await = Some(name);
        }
        result
    }
    
    pub async fn is_model_loaded(&self) -> bool {
        self.current_context.read().await.is_some()
    }
    
    // Enhanced function to clean repetitive text patterns and meaningless outputs
    fn clean_repetitive_text(text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }

        // Check for obviously meaningless patterns first
        if Self::is_meaningless_output(text) {
            // Performance optimization: reduce meaningless output logging to debug level
            perf_debug!("Detected meaningless output, returning empty: '{}'", text);
            return String::new();
        }

        let words: Vec<&str> = text.split_whitespace().collect();
        if words.len() < 3 {
            return text.to_string();
        }

        // A phrase Whisper got stuck on is written once
        let unlooped = super::loops::cut(text);
        let words: Vec<&str> = unlooped.text.split_whitespace().collect();

        // Enhanced repetition detection with sliding window
        let cleaned_words = Self::remove_word_repetitions(&words);

        // Remove phrase repetitions with more sophisticated detection
        let cleaned_words = Self::remove_phrase_repetitions(&cleaned_words);

        // Check for overall repetition ratio
        let final_text = cleaned_words.join(" ");
        if Self::calculate_repetition_ratio(&final_text) > 0.7 {
            // Performance optimization: reduce repetition ratio logging to debug level
            perf_debug!("High repetition ratio detected, filtering out: '{}'", final_text);
            return String::new();
        }

        final_text
    }

    // Check for obviously meaningless patterns
    fn is_meaningless_output(text: &str) -> bool {
        let text_lower = text.to_lowercase();

        // Check for common meaningless patterns
        let meaningless_patterns = [
            "thank you for watching",
            "thanks for watching",
            "like and subscribe",
            "music playing",
            "applause",
            "laughter",
            "um um um",
            "uh uh uh",
            "ah ah ah",
        ];

        for pattern in &meaningless_patterns {
            if text_lower.contains(pattern) {
                return true;
            }
        }

        // Check if text is mostly the same character or very short repetitive patterns
        let unique_chars: HashSet<char> = text.chars().collect();
        if unique_chars.len() <= 3 && text.len() > 10 {
            return true;
        }

        false
    }

    // Enhanced word repetition removal
    fn remove_word_repetitions<'a>(words: &'a [&'a str]) -> Vec<&'a str> {
        let mut cleaned_words = Vec::new();
        let mut i = 0;

        while i < words.len() {
            let current_word = words[i];
            let mut repeat_count = 1;

            // Count consecutive repetitions of the same word
            while i + repeat_count < words.len() && words[i + repeat_count] == current_word {
                repeat_count += 1;
            }

            // Be more aggressive: if word is repeated 2+ times, only keep one instance
            if repeat_count >= 2 {
                cleaned_words.push(current_word);
                i += repeat_count;
            } else {
                cleaned_words.push(current_word);
                i += 1;
            }
        }

        cleaned_words
    }

    // Enhanced phrase repetition removal with variable length detection
    fn remove_phrase_repetitions<'a>(words: &'a [&'a str]) -> Vec<&'a str> {
        if words.len() < 4 {
            return words.to_vec();
        }

        let mut final_words = Vec::new();
        let mut i = 0;

        while i < words.len() {
            let mut phrase_found = false;

            // Check for 2-word to 5-word phrase repetitions
            for phrase_len in 2..=std::cmp::min(5, (words.len() - i) / 2) {
                if i + phrase_len * 2 <= words.len() {
                    let phrase1 = &words[i..i + phrase_len];
                    let phrase2 = &words[i + phrase_len..i + phrase_len * 2];

                    if phrase1 == phrase2 {
                        // Add the phrase once and skip every copy after it
                        final_words.extend_from_slice(phrase1);
                        i += phrase_len * 2;
                        while words.get(i..i + phrase_len) == Some(phrase1) {
                            i += phrase_len;
                        }
                        phrase_found = true;
                        break;
                    }
                }
            }

            if !phrase_found {
                final_words.push(words[i]);
                i += 1;
            }
        }

        final_words
    }

    // Calculate repetition ratio in text
    fn calculate_repetition_ratio(text: &str) -> f32 {
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.len() < 4 {
            return 0.0;
        }

        let mut word_counts = HashMap::new();
        for word in &words {
            *word_counts.entry(word.to_lowercase()).or_insert(0) += 1;
        }

        let total_words = words.len() as f32;
        let repeated_words: usize = word_counts.values().map(|&count| if count > 1 { count - 1 } else { 0 }).sum();

        repeated_words as f32 / total_words
    }
    
    /// A live piece of the running recording handed to its worker: passes
    /// that can wait stay back until it has been heard (`hearing.rs`)
    pub fn queue_live(&self) -> super::LiveQueued {
        self.hearing.queued()
    }

    /// Transcribe audio with streaming support for partial results and adaptive quality
    pub async fn transcribe_audio_with_confidence(&self, audio_data: Vec<f32>, language: Option<String>) -> Result<(String, f32, bool)> {
        let (heard, confidence, partial) = self.transcribe_audio_inner(audio_data, language, false, None, Way::Usual).await?;
        Ok((heard.text, confidence, partial))
    }

    /// The same transcription (identical decoding) plus a time for every
    /// word of the final text, in seconds within `audio_data`, from
    /// Whisper's token timestamps. Speakers are attached to text by these
    /// times, so the recording is transcribed only once.
    pub async fn transcribe_audio_with_words(&self, audio_data: Vec<f32>, language: Option<String>) -> Result<(String, Vec<(String, f64)>)> {
        let (heard, _, _) = self.transcribe_audio_inner(audio_data, language, true, None, Way::Usual).await?;
        Ok((heard.text, heard.words))
    }

    /// Word times plus how sure Whisper was of each word (the lowest token
    /// probability in it, 0..1), heard one `way` or another. `beam` overrides
    /// the beam size (a second, more careful pass over doubtful pieces).
    pub async fn hear(&self, audio_data: Vec<f32>, language: Option<String>, beam: Option<i32>, way: Way) -> Result<Heard> {
        Ok(self.transcribe_audio_inner(audio_data, language, true, beam, way).await?.0)
    }

    /// The initial prompt the loaded model gets for `language` with the
    /// current glossary, as `transcribe_audio_inner` builds it (for teaching
    /// a fine-tuned model under the same conditions)
    pub async fn initial_prompt(&self, language: Option<&str>) -> Option<String> {
        let ctx_lock = self.current_context.read().await;
        let prompt = initial_prompt_for(ctx_lock.as_ref()?, language);
        prompt
    }

    async fn transcribe_audio_inner(&self, audio_data: Vec<f32>, language: Option<String>, want_words: bool, beam: Option<i32>, way: Way) -> Result<(Heard, f32, bool)> {
        let again = way != Way::Usual;
        let ctx_lock = self.current_context.read().await;
        let ctx = ctx_lock.as_ref()
            .ok_or_else(|| anyhow!("{}. Please load a model first.", NO_MODEL))?;

        // Get adaptive configuration based on hardware
        let hardware_profile = crate::audio::HardwareProfile::detect();
        let adaptive_config = hardware_profile.get_whisper_config();

        // ADAPTIVE parameters - optimized for current hardware
        let mut params = FullParams::new(match (way, beam) {
            (Way::Unstuck, None) => SamplingStrategy::Greedy { best_of: 5 },
            _ => SamplingStrategy::BeamSearch {
                beam_size: beam.unwrap_or(adaptive_config.beam_size as i32),
                patience: 1.0
            },
        });

        // Configure with adaptive settings
        // If language is "auto" or None, use automatic language detection (pass None)
        // If language is "auto-translate", enable translation to English
        // Otherwise, use the specified language code
        // Ukrainian build: "auto" is pinned to Ukrainian (auto-detection
        // mislabels surzhyk as Russian), and a Ukrainian initial prompt plus
        // the user's glossary keeps names and anglicisms spelled consistently.
        let (language_code, should_translate) =
            crate::ukrainian::resolve_transcription_language(language.as_deref());
        let initial_prompt = if again { None } else { initial_prompt_for(ctx, language_code.as_deref()) };
        params.set_language(language_code.as_deref());
        let auto_detect = language_code.is_none();
        params.set_translate(should_translate);
        if let Some(prompt) = initial_prompt.as_deref() {
            params.set_initial_prompt(prompt);
        }

        // CRITICAL: Disable timestamp tokens to prevent whisper.cpp chunking heuristics
        // The "single timestamp ending - skip entire chunk" optimization incorrectly discards
        // complete, valid transcriptions. Disabling timestamps forces whisper to return ALL text.
        params.set_no_timestamps(true);     // Prevent timestamp-based segment skipping
        params.set_token_timestamps(true);  // Keep for any timestamp-aware features

        // PERFORMANCE: Disable ALL whisper.cpp internal printing
        // This reduces C library log spam significantly
        params.set_print_special(false);      // Don't print special tokens
        params.set_print_progress(false);     // Don't print progress
        params.set_print_realtime(false);     // Don't print realtime info
        params.set_print_timestamps(false);   // Don't print timestamps

        // Additional suppression to reduce C library verbosity
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_temperature(if way == Way::Unstuck { 0.0 } else { adaptive_config.temperature });
        // Experiments only (pipeline test): temperature fallback step
        #[cfg(test)]
        if let Some(inc) = std::env::var("PROTOKOL_ASR_TEMP_INC").ok().and_then(|v| v.parse::<f32>().ok()) {
            params.set_temperature_inc(inc);
        }
        params.set_max_initial_ts(1.0);
        params.set_entropy_thold(2.4);
        params.set_logprob_thold(-1.0);
        // BALANCED FIX: Lowered from 0.75 to 0.55 to allow quiet speech detection
        // Previous value was too aggressive and rejected valid quiet speech
        // 0.55 is balanced - prevents hallucinations while preserving quiet speech
        // Heard again: a probability never passes 1.0, so nothing is skipped as «no speech»
        params.set_no_speech_thold(if again { 1.0 } else { 0.55 });
        params.set_max_len(200);
        params.set_split_on_word(true); // never cut a segment inside a word
        params.set_single_segment(false);

        // Set thread count based on hardware (if supported by whisper.cpp)
        if let Some(_max_threads) = adaptive_config.max_threads {
            // Note: whisper.cpp may or may not expose thread control through params
            // Removed debug log to reduce I/O overhead in transcription hot path
        }

        // Measurement only: listed words favoured while decoding (see `boost`).
        // The list is held until `full` returns: whisper.cpp reads it there.
        let boost = super::boost::current();
        if let Some(boost) = &boost {
            let trie = boost.trie(ctx);
            // SAFETY: `trie` lives inside `boost`, which outlives `state.full`
            // below; the callback only reads it and writes the scores it is given
            unsafe {
                params.set_filter_logits_callback(Some(super::boost::filter));
                params.set_filter_logits_callback_user_data(trie as *const super::boost::Trie as *mut std::ffi::c_void);
            }
        }

        let duration_seconds = audio_data.len() as f64 / 16000.0;
        let is_partial = duration_seconds < 15.0; // Consider chunks under 15s as partial

        // PERFORMANCE: Suppress verbose C library logs during transcription
        // This hides whisper_full_with_state debug logs and beam search details
        let (num_segments, state) = {
            // let _suppressor = crate::whisper_engine::StderrSuppressor::new();

            // A live piece (no word times wanted) goes before passes that
            // can wait: the speakers step, a second hearing
            let _one_at_a_time = if want_words || again {
                self.hearing.background().await
            } else {
                self.hearing.live().await
            };
            let mut state = ctx.create_state()?;
            state.full(params, &audio_data)?;
            log_detected_language(&state, auto_detect);
            let num_segments = state.full_n_segments();

            (num_segments, state)
            // Suppressor dropped here, stderr restored
        };
        let mut result = String::new();
        let mut total_confidence = 0.0;
        let mut segment_count = 0;
        // Tokens: (char offset in the raw text, seconds, probability)
        let mut marks: Vec<(usize, f64, f32)> = Vec::new();
        let mut marks_len = 0usize;

        if want_words {
            let eot = ctx.token_eot();
            let mut offset = 0usize;
            for seg in state.as_iter() {
                for j in 0..seg.n_tokens() {
                    let Some(token) = seg.get_token(j) else { continue };
                    if token.token_id() >= eot {
                        continue;
                    }
                    let data = token.token_data();
                    let text = token.to_str_lossy().unwrap_or_default();
                    // The token's start (closer to where the word begins than its middle:
                    // on a test meeting 0.26 s vs 0.33 s mean error against speech onsets)
                    marks.push((offset, data.t0 as f64 / 100.0, data.p));
                    offset += text.chars().count();
                }
            }
            marks_len = offset;
        }
        for i in 0..num_segments {
            let Some(segment) = state.get_segment(i) else { continue };
            let segment_text = match segment.to_str_lossy() {
                Ok(text) => text,
                Err(_) => continue,
            };

            // Calculate confidence based on segment length and duration (simplified approach)
            let segment_length = segment_text.len() as f32;
            let segment_confidence = if segment_length > 0.0 {
                (segment_length / 100.0).min(0.9) + 0.1 // 0.1 to 1.0 confidence based on text length
            } else {
                0.1
            };
            total_confidence += segment_confidence;
            segment_count += 1;

            // Whisper segment text keeps its own leading space at word starts.
            // A segment cut by max_len can end mid-word, so append it as is
            // instead of trimming and joining with a space (that split words).
            result.push_str(&segment_text);
        }

        let final_result = result.split_whitespace().collect::<Vec<_>>().join(" ");
        // A phrase Whisper got stuck on is written once, and its other copies
        // take their times with them
        let unlooped = super::loops::cut(&final_result);
        if want_words && !unlooped.loops.is_empty() {
            marks = unlooped.marks(&marks, result.chars().take_while(|c| c.is_whitespace()).count());
            marks_len = marks_len.saturating_sub(unlooped.dropped_len());
        }
        let mut cleaned_result = Self::clean_repetitive_text(&unlooped.text);
        if let Some(reason) = crate::ukrainian::hallucination::hallucination_reason(&cleaned_result) {
            log::info!("Dropping Whisper output ({reason}): '{cleaned_result}'");
            cleaned_result.clear();
        }
        // Surzhyk and Russian words in the Ukrainian alphabet, anglicisms in Cyrillic
        if crate::ukrainian::orthography::applies_to(language_code.as_deref()) {
            cleaned_result = crate::ukrainian::orthography::ukrainize(&cleaned_result);
        }
        // What the user corrected before («прат» → «ПрАТ», a misheard nickname)
        cleaned_result = crate::ukrainian::corrections::apply_corrections_noting(&cleaned_result);

        let avg_confidence = if segment_count > 0 {
            total_confidence / segment_count as f32
        } else {
            0.0
        };

        let times: Vec<(usize, f64)> = marks.iter().map(|(o, t, _)| (*o, *t)).collect();
        let words = if want_words { words_with_times(marks_len, &times, &cleaned_result) } else { Vec::new() };
        let probs = if want_words { word_probs(marks_len, &marks, &cleaned_result) } else { Vec::new() };
        Ok((Heard { text: cleaned_result, words, probs, loops: unlooped.loops }, avg_confidence, is_partial))
    }

    pub async fn transcribe_audio(&self, audio_data: Vec<f32>, language: Option<String>) -> Result<String> {
        let ctx_lock = self.current_context.read().await;
        let ctx = ctx_lock.as_ref()
            .ok_or_else(|| anyhow!("{}. Please load a model first.", NO_MODEL))?;

        // Get adaptive configuration based on hardware
        let hardware_profile = crate::audio::HardwareProfile::detect();
        let adaptive_config = hardware_profile.get_whisper_config();

        // ADAPTIVE parameters - optimized for current hardware
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: adaptive_config.beam_size as i32,
            patience: 1.0
        });

        // Configure for good quality
        // If language is "auto" or None, use automatic language detection (pass None)
        // If language is "auto-translate", enable translation to English
        // Otherwise, use the specified language code
        // Ukrainian build: "auto" is pinned to Ukrainian (auto-detection
        // mislabels surzhyk as Russian), and a Ukrainian initial prompt plus
        // the user's glossary keeps names and anglicisms spelled consistently.
        let (language_code, should_translate) =
            crate::ukrainian::resolve_transcription_language(language.as_deref());
        let initial_prompt = initial_prompt_for(ctx, language_code.as_deref());
        params.set_language(language_code.as_deref());
        let auto_detect = language_code.is_none();
        params.set_translate(should_translate);
        if let Some(prompt) = initial_prompt.as_deref() {
            params.set_initial_prompt(prompt);
        }

        // CRITICAL: Disable timestamp tokens to prevent whisper.cpp chunking heuristics
        // The "single timestamp ending - skip entire chunk" optimization incorrectly discards
        // complete, valid transcriptions. Disabling timestamps forces whisper to return ALL text.
        params.set_no_timestamps(true);     // Prevent timestamp-based segment skipping
        params.set_token_timestamps(true);  // Keep for any timestamp-aware features

        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        // BALANCED settings - good quality with reasonable speed
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_temperature(0.3);             // Lower than 0.4 for consistency, higher than 0.0 for quality
        params.set_max_initial_ts(1.0);
        params.set_entropy_thold(2.4);
        params.set_logprob_thold(-1.0);
        // BALANCED FIX: Lowered from 0.75 to 0.55 to allow quiet speech detection
        // Previous value was too aggressive and rejected valid quiet speech
        // 0.55 is balanced - prevents hallucinations while preserving quiet speech
        params.set_no_speech_thold(0.55);

        // Reasonable length limits
        params.set_max_len(200);
        params.set_split_on_word(true); // never cut a segment inside a word                 // Reasonable length
        params.set_single_segment(false);        // Allow multiple segments for better accuracy

        // Note: compression_ratio_threshold would be ideal but not available in current whisper-rs
        // This would help detect repetitive outputs: params.set_compression_ratio_threshold(2.4);

        // Duration-based optimization is handled by beam search parameters
        let duration_seconds = audio_data.len() as f64 / 16000.0; // Assuming 16kHz
        let is_short_audio = duration_seconds < 1.0;

        // Smart logging based on audio duration and previous states
        let mut should_log_transcription = true;
        let mut should_log_short_warning = false;

        if is_short_audio {
            let last_was_short = *self.last_transcription_was_short.read().await;
            let warning_logged = *self.short_audio_warning_logged.read().await;

            if !warning_logged {
                should_log_short_warning = true;
                *self.short_audio_warning_logged.write().await = true;
            }

            // Only log transcription start if it's the first short audio or previous wasn't short
            should_log_transcription = !last_was_short;

            *self.last_transcription_was_short.write().await = true;
        } else {
            let last_was_short = *self.last_transcription_was_short.read().await;

            // Always log when transitioning from short to normal audio
            if last_was_short {
                log::info!("Audio duration normalized, resuming transcription");
                *self.short_audio_warning_logged.write().await = false;
            }

            *self.last_transcription_was_short.write().await = false;
        }

        if should_log_short_warning {
            log::warn!("Audio duration is short ({:.1}s < 1.0s). Consider padding the input audio with silence. Further short audio warnings will be suppressed.", duration_seconds);
        }

        // Performance optimization: reduce transcription start logging frequency
        let transcription_count = {
            let mut count = self.transcription_count.write().await;
            *count += 1;
            *count
        };

        // Only log every 10th transcription or significant audio (>10s) to reduce I/O overhead
        if should_log_transcription && (transcription_count % 10 == 0 || duration_seconds > 10.0) {
            log::info!("Starting transcription #{} of {} samples ({:.1}s duration)",
                      transcription_count, audio_data.len(), duration_seconds);
        }
        let _one_at_a_time = self.hearing.background().await;
        let mut state = ctx.create_state()?;
        state.full(params, &audio_data)?;
        log_detected_language(&state, auto_detect);

        // Extract text with improved segment handling
        let num_segments = state.full_n_segments();

        // Performance optimization: reduce segment completion logging
        // Only log for significant transcriptions to avoid I/O overhead
        if (should_log_transcription || num_segments > 0) && (num_segments > 3 || duration_seconds > 5.0) {
            perf_debug!("Transcription #{} completed with {} segments ({:.1}s)", transcription_count, num_segments, duration_seconds);
        }
        let mut result = String::new();

        for i in 0..num_segments {
            let Some(segment) = state.get_segment(i) else { continue };
            let segment_text = match segment.to_str_lossy() {
                Ok(text) => text,
                Err(_) => continue,
            };

            let _start_time = segment.start_timestamp();
            let _end_time = segment.end_timestamp();

            // Performance optimization: remove per-segment debug logging
            // This was causing significant I/O overhead during transcription
            // Only log segments for very long audio (>30s) or when explicitly debugging
            if duration_seconds > 30.0 {
                perf_trace!("Segment {} ({:.2}s-{:.2}s): '{}'",
                           i, _start_time as f64 / 100.0, _end_time as f64 / 100.0, segment_text);
            }

            // Clean and append segment text
            // Whisper segment text keeps its own leading space at word starts.
            // A segment cut by max_len can end mid-word, so append it as is
            // instead of trimming and joining with a space (that split words).
            result.push_str(&segment_text);
        }

        let final_result = result.split_whitespace().collect::<Vec<_>>().join(" ");

        // Check for repetition loops and clean them up
        let mut cleaned_result = Self::clean_repetitive_text(&final_result);
        if let Some(reason) = crate::ukrainian::hallucination::hallucination_reason(&cleaned_result) {
            log::info!("Dropping Whisper output ({reason}): '{cleaned_result}'");
            cleaned_result.clear();
        }
        // Surzhyk and Russian words in the Ukrainian alphabet, anglicisms in Cyrillic
        if crate::ukrainian::orthography::applies_to(language_code.as_deref()) {
            cleaned_result = crate::ukrainian::orthography::ukrainize(&cleaned_result);
        }
        // What the user corrected before («прат» → «ПрАТ», a misheard nickname)
        cleaned_result = crate::ukrainian::corrections::apply_corrections_noting(&cleaned_result);

        // Performance optimization: smart logging for transcription results
        if cleaned_result.is_empty() {
            // Only log empty results occasionally to reduce spam
            if should_log_transcription && transcription_count % 20 == 0 {
                perf_debug!("Transcription #{} result is empty - no speech detected", transcription_count);
            }
        } else {
            if cleaned_result != final_result {
                log::info!("Cleaned repetitive transcription #{}: '{}' -> '{}'", transcription_count, final_result, cleaned_result);
            }
            // Reduce successful transcription logging frequency
            // Only log every 5th result or significant results (>50 chars) to reduce I/O overhead
            if transcription_count % 5 == 0 || cleaned_result.len() > 50 || duration_seconds > 10.0 {
                log::info!("Transcription #{} result: '{}'", transcription_count, cleaned_result);
            } else {
                perf_debug!("Transcription #{} result: '{}'", transcription_count, cleaned_result);
            }
        }

        Ok(cleaned_result)
    }
    
    pub async fn get_models_directory(&self) -> PathBuf {
        self.models_dir.clone()
    }

    /// Validate if a model file is a valid GGML file by checking its header
    async fn validate_model_file(&self, model_path: &PathBuf) -> Result<()> {
        use tokio::io::AsyncReadExt;

        let mut file = fs::File::open(model_path).await
            .map_err(|e| anyhow!("Failed to open model file: {}", e))?;

        // Read the first 8 bytes to check for GGML magic number
        let mut buffer = [0u8; 8];
        file.read_exact(&mut buffer).await
            .map_err(|e| anyhow!("Failed to read model file header: {}", e))?;

        // Check for GGML magic number (various versions and endianness)
        if buffer.starts_with(b"ggml") || buffer.starts_with(b"GGUF") || buffer.starts_with(b"ggmf") ||
           buffer.starts_with(b"lmgg") || buffer.starts_with(b"FUGU") || buffer.starts_with(b"fmgg") {
            Ok(())
        } else {
            Err(anyhow!("Invalid model file: missing GGML/GGUF magic number. Found: {:?}",
                       String::from_utf8_lossy(&buffer[..4])))
        }
    }

    pub async fn delete_model(&self, model_name: &str) -> Result<String> {
        log::info!("Attempting to delete model: {}", model_name);

        // Get model info to find the file path
        let model_info = {
            let models = self.available_models.read().await;
            models.get(model_name).cloned()
        };

        let model_info = model_info.ok_or_else(|| anyhow!("Model '{}' not found", model_name))?;

        // Check if model is corrupted before allowing deletion
        log::info!("Model '{}' has status: {:?}", model_name, model_info.status);
        match &model_info.status {
            ModelStatus::Corrupted { file_size, expected_min_size } => {
                log::info!("Deleting corrupted model '{}' (file size: {} bytes, expected min: {} bytes)",
                          model_name, file_size, expected_min_size);

                // Delete the file
                if model_info.path.exists() {
                    fs::remove_file(&model_info.path).await
                        .map_err(|e| anyhow!("Failed to delete file '{}': {}", model_info.path.display(), e))?;
                    log::info!("Successfully deleted corrupted file: {}", model_info.path.display());
                } else {
                    log::warn!("File '{}' does not exist, nothing to delete", model_info.path.display());
                }

                // Update model status to Missing
                {
                    let mut models = self.available_models.write().await;
                    if let Some(model) = models.get_mut(model_name) {
                        model.status = ModelStatus::Missing;
                    }
                }

                Ok(format!("Successfully deleted corrupted model '{}'", model_name))
            }
            ModelStatus::Available => {
                // Allow deletion of available models for testing/cleanup
                log::info!("Deleting available model '{}' (for cleanup)", model_name);

                if model_info.path.exists() {
                    fs::remove_file(&model_info.path).await
                        .map_err(|e| anyhow!("Failed to delete file '{}': {}", model_info.path.display(), e))?;
                    log::info!("Successfully deleted available model file: {}", model_info.path.display());
                } else {
                    log::warn!("File '{}' does not exist, nothing to delete", model_info.path.display());
                }

                // Update model status to Missing
                {
                    let mut models = self.available_models.write().await;
                    if let Some(model) = models.get_mut(model_name) {
                        model.status = ModelStatus::Missing;
                    }
                }

                Ok(format!("Successfully deleted model '{}'", model_name))
            }
            _ => {
                Err(anyhow!("Can only delete corrupted or available models. Model '{}' has status: {:?}", model_name, model_info.status))
            }
        }
    }
    
    async fn reserve_active_download(&self, model_name: &str) -> Result<Arc<ActiveDownload>> {
        let mut active_downloads = self.active_downloads.lock().await;
        if active_downloads.contains_key(model_name) {
            return Err(anyhow!("Download already in progress for model: {}", model_name));
        }

        let (completion, _) = watch::channel(false);
        let active_download = Arc::new(ActiveDownload {
            cancellation: CancellationToken::new(),
            completion,
        });

        active_downloads.insert(model_name.to_string(), Arc::clone(&active_download));
        Ok(active_download)
    }

    async fn finish_download(
        &self,
        model_name: &str,
        active_download: &Arc<ActiveDownload>,
        file_path: &PathBuf,
        mut result: Result<()>,
    ) -> Result<()> {
        let active_owner_matches = {
            let active_downloads = self.active_downloads.lock().await;
            matches!(
                active_downloads.get(model_name),
                Some(current) if Arc::ptr_eq(current, active_download)
            )
        };
        if !active_owner_matches {
            log::warn!("Download owner for {} was no longer active during finalization", model_name);
            active_download.completion.send_replace(true);
            return result;
        }

        if result.is_ok() && !active_download.cancellation.is_cancelled() {
            result = self.validate_model_file(file_path).await;

            if result.is_ok() {
                let expected_min_size = WHISPER_MODEL_CATALOG
                    .iter()
                    .find(|model| model.0 == model_name)
                    .map(|model| ((model.2 as f64 * 0.9) as u64) * 1024 * 1024);

                result = match expected_min_size {
                    Some(expected_min_size) => match fs::metadata(file_path).await {
                        Ok(metadata) if metadata.len() >= expected_min_size => Ok(()),
                        Ok(metadata) => Err(anyhow!(
                            "Downloaded model file is too small: {} bytes (expected at least {} bytes)",
                            metadata.len(),
                            expected_min_size
                        )),
                        Err(e) => Err(anyhow!(
                            "Failed to read downloaded model file metadata: {}",
                            e
                        )),
                    },
                    None => Err(anyhow!(
                        "Unsupported model for download validation: {}",
                        model_name
                    )),
                };
            }
        }

        if result.is_err() && !active_download.cancellation.is_cancelled() && file_path.exists() {
            if let Err(e) = fs::remove_file(file_path).await {
                log::warn!("Failed to clean up failed download file: {}", e);
            } else {
                log::info!("Cleaned up failed download file: {}", file_path.display());
            }
        }

        let (released_active_owner, cancellation_won) = {
            let mut active_downloads = self.active_downloads.lock().await;
            match active_downloads.get(model_name) {
                Some(current) if Arc::ptr_eq(current, active_download) => {
                    if active_download.cancellation.is_cancelled() {
                        (false, true)
                    } else {
                        active_downloads.remove(model_name);
                        (true, false)
                    }
                }
                _ => {
                    log::warn!("Download owner for {} was no longer active during finalization", model_name);
                    (false, active_download.cancellation.is_cancelled())
                }
            }
        };

        if cancellation_won {
            result = Err(DownloadCancelled.into());
            if file_path.exists() {
                if let Err(e) = fs::remove_file(file_path).await {
                    log::warn!("Failed to clean up cancelled download file: {}", e);
                } else {
                    log::info!("Cleaned up cancelled download file: {}", file_path.display());
                }
            }

            let removed = {
                let mut active_downloads = self.active_downloads.lock().await;
                #[cfg(test)]
                if let Some(hook) = self.test_hook() {
                    hook.cancellation_first_lock_acquired.notify_one();
                    hook.continue_cancellation.notified().await;
                }

                let mut models = self.available_models.write().await;
                match active_downloads.get(model_name) {
                    Some(current) if Arc::ptr_eq(current, active_download) => {
                        if let Some(model_info) = models.get_mut(model_name) {
                            model_info.status = ModelStatus::Missing;
                        }
                        active_downloads.remove(model_name);
                        true
                    }
                    _ => false,
                }
            };
            if !removed {
                log::warn!("Download owner for {} was no longer active during cancellation cleanup", model_name);
            }
        } else if released_active_owner {
            let mut models = self.available_models.write().await;
            if let Some(model_info) = models.get_mut(model_name) {
                if result.is_ok() {
                    model_info.status = ModelStatus::Available;
                    model_info.path = file_path.clone();
                } else {
                    model_info.status = ModelStatus::Missing;
                }
            }
        }

        active_download.completion.send_replace(true);
        result
    }

    pub async fn download_model(&self, model_name: &str, progress_callback: Option<DownloadProgressCallback>) -> Result<()> {
        log::info!("Starting download for model: {}", model_name);

        // Only the models offered in Settings, each pinned to one revision
        // and checked against its known SHA-256 once downloaded
        let source = crate::config::whisper_model_source(model_name)
            .ok_or_else(|| anyhow!("Unsupported model: {}", model_name))?;

        self.download_checked(model_name, &source.url(), Some(source.sha256), progress_callback).await
    }

    #[cfg(test)]
    async fn download_model_from_url(
        &self,
        model_name: &str,
        model_url: &str,
        progress_callback: Option<DownloadProgressCallback>,
    ) -> Result<()> {
        self.download_checked(model_name, model_url, None, progress_callback).await
    }

    /// Downloads `model_url`; with `expected_sha256` a file whose content
    /// differs (damaged or replaced on the way) is deleted and refused
    async fn download_checked(
        &self,
        model_name: &str,
        model_url: &str,
        expected_sha256: Option<&str>,
        progress_callback: Option<DownloadProgressCallback>,
    ) -> Result<()> {
        let active_download = self.reserve_active_download(model_name).await?;
        let file_path = self.models_dir.join(format!("ggml-{}.bin", model_name));

        let result = self
            .download_model_with_owner(
                model_name,
                model_url,
                &file_path,
                &active_download,
                expected_sha256,
                progress_callback,
            )
            .await;

        self.finish_download(model_name, &active_download, &file_path, result)
            .await
    }

    async fn download_model_with_owner(
        &self,
        model_name: &str,
        model_url: &str,
        file_path: &PathBuf,
        active_download: &ActiveDownload,
        expected_sha256: Option<&str>,
        progress_callback: Option<DownloadProgressCallback>,
    ) -> Result<()> {
        if active_download.cancellation.is_cancelled() {
            return Err(DownloadCancelled.into());
        }

        if !self.models_dir.exists() {
            fs::create_dir_all(&self.models_dir)
                .await
                .map_err(|e| anyhow!("Failed to create models directory: {}", e))?;
        }

        {
            let mut models = self.available_models.write().await;
            if let Some(model_info) = models.get_mut(model_name) {
                model_info.status = ModelStatus::Downloading { progress: 0 };
            }
        }

        let client = Client::builder()
            .user_agent(concat!("Protokol/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| anyhow!("Failed to create download client: {}", e))?;
        let response = tokio::select! {
            biased;
            _ = active_download.cancellation.cancelled() => return Err(DownloadCancelled.into()),
            response = client.get(model_url).send() => response
                .map_err(|e| anyhow!("Failed to start download: {}", e))?,
        };

        if !response.status().is_success() {
            return Err(anyhow!("Download failed with status: {}", response.status()));
        }

        let total_size = response.content_length().unwrap_or(0);
        let mut file = fs::File::create(file_path)
            .await
            .map_err(|e| anyhow!("Failed to create file: {}", e))?;

        use futures_util::StreamExt;
        let mut stream = response.bytes_stream();
        let mut hasher = <sha2::Sha256 as sha2::Digest>::new();
        let mut downloaded = 0u64;
        let mut last_progress_report = 0u8;
        let mut last_report_time = std::time::Instant::now();

        if let Some(ref callback) = progress_callback {
            callback(0, 0, total_size);
        }

        loop {
            let chunk_result = tokio::select! {
                biased;
                _ = active_download.cancellation.cancelled() => return Err(DownloadCancelled.into()),
                chunk_result = stream.next() => chunk_result,
            };

            let Some(chunk_result) = chunk_result else {
                break;
            };

            if active_download.cancellation.is_cancelled() {
                return Err(DownloadCancelled.into());
            }

            let chunk = chunk_result.map_err(|e| anyhow!("Failed to read chunk: {}", e))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| anyhow!("Failed to write chunk to file: {}", e))?;
            sha2::Digest::update(&mut hasher, &chunk);

            downloaded += chunk.len() as u64;
            let progress = if total_size > 0 {
                ((downloaded as f64 / total_size as f64) * 100.0) as u8
            } else {
                0
            };

            let time_since_last_report = last_report_time.elapsed().as_secs();
            if progress >= last_progress_report + 1 || progress == 100 || time_since_last_report >= 2 {
                let mut models = self.available_models.write().await;
                if let Some(model_info) = models.get_mut(model_name) {
                    model_info.status = ModelStatus::Downloading { progress };
                }

                if let Some(ref callback) = progress_callback {
                    callback(progress, downloaded, total_size);
                }

                last_progress_report = progress;
                last_report_time = std::time::Instant::now();
            }
        }

        {
            let mut models = self.available_models.write().await;
            if let Some(model_info) = models.get_mut(model_name) {
                model_info.status = ModelStatus::Downloading { progress: 100 };
            }
        }

        if let Some(ref callback) = progress_callback {
            callback(100, downloaded, total_size.max(downloaded));
        }

        file.flush()
            .await
            .map_err(|e| anyhow!("Failed to flush file: {}", e))?;

        if active_download.cancellation.is_cancelled() {
            return Err(DownloadCancelled.into());
        }

        if let Some(expected) = expected_sha256 {
            let actual = format!("{:x}", sha2::Digest::finalize(hasher));
            if !actual.eq_ignore_ascii_case(expected) {
                log::error!("Model {} failed the checksum: got {}, expected {}", model_name, actual, expected);
                return Err(anyhow!(
                    "Файл моделі пошкоджено під час завантаження. Спробуйте завантажити ще раз."
                ));
            }
            log::info!("Model {} checksum verified", model_name);
        }

        Ok(())
    }

    pub async fn cancel_download(&self, model_name: &str) -> Result<CancelDownloadOutcome> {
        self.cancel_download_with_timeout(model_name, CANCEL_DOWNLOAD_CLEANUP_TIMEOUT)
            .await
    }

    async fn cancel_download_with_timeout(
        &self,
        model_name: &str,
        cleanup_timeout: Duration,
    ) -> Result<CancelDownloadOutcome> {
        log::info!("Cancelling download for model: {}", model_name);

        let Some(active_download) = self.active_downloads.lock().await.get(model_name).cloned() else {
            return Ok(CancelDownloadOutcome::Cancelled);
        };

        active_download.cancellation.cancel();

        let mut completion = active_download.completion.subscribe();
        if !*completion.borrow() {
            match tokio::time::timeout(cleanup_timeout, completion.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    return Err(anyhow!("Download worker ended before completing cancellation cleanup"));
                }
                Err(_) => {
                    return Ok(CancelDownloadOutcome::Pending);
                }
            }
        }

        Ok(CancelDownloadOutcome::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::time::{timeout, Duration};

    fn tiny_model(models: &[ModelInfo]) -> &ModelInfo {
        models
            .iter()
            .find(|model| model.name == "large-v3-turbo-q8_0")
            .expect("large-v3-turbo-q8_0 should be present in the Whisper model catalog")
    }

    #[tokio::test]
    async fn a_held_model_stays_loaded_when_other_work_ends() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        *engine.current_model.write().await = Some("large-v3".to_string());

        let speakers = engine.hold();
        let import = engine.hold();
        assert!(engine.held());
        // A recording ends while a meeting's speakers are still recognised
        assert!(!engine.unload_unless_held().await);
        assert_eq!(engine.get_current_model().await.as_deref(), Some("large-v3"));

        drop(speakers);
        assert!(engine.held());
        drop(import);
        assert!(!engine.held());
        engine.unload_unless_held().await;
        assert_eq!(engine.get_current_model().await, None);
    }

    #[test]
    fn a_repeated_phrase_stays_once_however_often_it_stands() {
        let clean = |t: &str| WhisperEngine::clean_repetitive_text(t);
        for times in [2, 3, 4, 13, 26] {
            let looped = vec!["дякую за увагу"; times].join(" ");
            assert_eq!(clean(&format!("Отже почнемо з плану на тиждень {looped} і далі про терміни")), "Отже почнемо з плану на тиждень дякую за увагу і далі про терміни", "{times} times");
        }
        // Nothing but the phrase (over noise): no text, as before
        assert_eq!(clean(&vec!["дякую за увагу"; 30].join(" ")), "");
    }

    #[test]
    fn a_recognition_without_the_model_is_told_apart() {
        let gone = anyhow!("{}. Please load a model first.", NO_MODEL).context("A piece of the call");
        assert!(is_no_model(&gone));
        assert!(!is_no_model(&anyhow!("Failed to decode the sound")));
    }

    #[tokio::test]
    async fn discover_models_keeps_active_downloads_downloading_before_a_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();

        let _active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        engine.available_models.write().await.insert(
            "large-v3-turbo-q8_0".to_string(),
            ModelInfo {
                name: "large-v3-turbo-q8_0".to_string(),
                path: dir.path().join("ggml-large-v3-turbo-q8_0.bin"),
                size_mb: 75,
                accuracy: "Basic".to_string(),
                speed: "Fast".to_string(),
                status: ModelStatus::Downloading { progress: 42 },
                description: "test model".to_string(),
                tuned: false,
            },
        );

        let absent = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&absent).status,
            ModelStatus::Downloading { progress: 42 }
        ));

        std::fs::write(dir.path().join("ggml-large-v3-turbo-q8_0.bin"), b"").unwrap();
        let zero_byte = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&zero_byte).status,
            ModelStatus::Downloading { progress: 42 }
        ));

        std::fs::write(dir.path().join("ggml-large-v3-turbo-q8_0.bin"), [0_u8; 32]).unwrap();
        let partial = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&partial).status,
            ModelStatus::Downloading { progress: 42 }
        ));
    }

    #[tokio::test]
    async fn discover_models_uses_disk_state_after_a_download_is_no_longer_active() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();

        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        std::fs::write(&model_path, b"").unwrap();
        let missing_models = engine.discover_models().await.unwrap();
        assert!(matches!(tiny_model(&missing_models).status, ModelStatus::Missing));

        std::fs::write(&model_path, vec![0_u8; 2 * 1024 * 1024]).unwrap();
        let corrupted_models = engine.discover_models().await.unwrap();

        assert!(matches!(
            tiny_model(&corrupted_models).status,
            ModelStatus::Corrupted { .. }
        ));
    }

    #[tokio::test]
    async fn finish_download_publishes_available_after_releasing_active_owner() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");

        std::fs::write(&model_path, b"ggml\0\0\0\0").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&model_path)
            .unwrap()
            .set_len(834 * 1024 * 1024) // sparse file at the catalog size
            .unwrap();

        engine.discover_models().await.unwrap();
        let active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        let active_models = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&active_models).status,
            ModelStatus::Downloading { progress: 0 }
        ));

        engine
            .finish_download("large-v3-turbo-q8_0", &active_download, &model_path, Ok(()))
            .await
            .unwrap();

        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(matches!(
            engine
                .available_models
                .read()
                .await
                .get("large-v3-turbo-q8_0")
                .expect("tiny should remain cached")
                .status,
            ModelStatus::Available
        ));

        let rediscovered_models = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&rediscovered_models).status,
            ModelStatus::Available
        ));
    }

    #[tokio::test]
    async fn finish_download_rejects_invalid_header_and_cleans_file() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        std::fs::write(&model_path, b"not-a-model").unwrap();

        engine.discover_models().await.unwrap();
        let active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        let error = engine
            .finish_download("large-v3-turbo-q8_0", &active_download, &model_path, Ok(()))
            .await
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("Invalid model file: missing GGML/GGUF magic number"));
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(!model_path.exists());
        assert!(matches!(
            engine
                .available_models
                .read()
                .await
                .get("large-v3-turbo-q8_0")
                .expect("tiny should remain cached")
                .status,
            ModelStatus::Missing
        ));
    }

    #[tokio::test]
    async fn unsupported_download_does_not_leave_an_active_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();

        assert!(engine.download_model("not-a-model", None).await.is_err());
        assert!(!engine.active_downloads.lock().await.contains_key("not-a-model"));
    }

    #[tokio::test]
    async fn duplicate_download_reservation_is_rejected_while_the_first_owner_is_active() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();

        let _first_owner = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        assert!(engine.reserve_active_download("large-v3-turbo-q8_0").await.is_err());
    }

    #[tokio::test]
    async fn cancelled_finalization_holds_active_ownership_before_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap());
        engine.discover_models().await.unwrap();

        let active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        active_download.cancellation.cancel();

        let hook = Arc::new(DownloadStateTestHook {
            cancellation_first_lock_acquired: tokio::sync::Notify::new(),
            continue_cancellation: tokio::sync::Notify::new(),
            discovery_active_lock_acquired: tokio::sync::Notify::new(),
            continue_discovery: tokio::sync::Notify::new(),
        });
        *engine.download_state_test_hook.lock().unwrap() = Some(Arc::clone(&hook));

        let finalization_engine = Arc::clone(&engine);
        let finalization_owner = Arc::clone(&active_download);
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        let finalization = tokio::spawn(async move {
            finalization_engine
                .finish_download(
                    "large-v3-turbo-q8_0",
                    &finalization_owner,
                    &model_path,
                    Err(DownloadCancelled.into()),
                )
                .await
        });

        timeout(
            Duration::from_secs(1),
            hook.cancellation_first_lock_acquired.notified(),
        )
        .await
        .expect("cancellation finalization should reach its first lock");

        let discovery_engine = Arc::clone(&engine);
        let discovery = tokio::spawn(async move { discovery_engine.discover_models().await });

        assert!(
            timeout(
                Duration::from_millis(100),
                hook.discovery_active_lock_acquired.notified(),
            )
            .await
            .is_err(),
            "discovery must wait for cancellation to release active ownership"
        );

        hook.continue_cancellation.notify_one();
        let finalization_result = timeout(Duration::from_secs(1), finalization)
            .await
            .expect("cancelled finalization should complete")
            .unwrap()
            .unwrap_err();
        assert!(is_download_cancelled(&finalization_result));

        timeout(
            Duration::from_secs(1),
            hook.discovery_active_lock_acquired.notified(),
        )
        .await
        .expect("discovery should acquire active ownership after cancellation finalizes");
        hook.continue_discovery.notify_one();

        let models = timeout(Duration::from_secs(1), discovery)
            .await
            .expect("discovery should complete")
            .unwrap()
            .unwrap();
        assert!(matches!(tiny_model(&models).status, ModelStatus::Missing));
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
    }

    #[tokio::test]
    async fn cancelling_an_unresponsive_download_keeps_ownership_reserved() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();

        let outcome = engine
            .cancel_download_with_timeout("large-v3-turbo-q8_0", Duration::from_millis(1))
            .await
            .expect("an unresponsive download should report cancellation pending");

        assert_eq!(outcome, CancelDownloadOutcome::Pending);
        assert!(active_download.cancellation.is_cancelled());
        assert!(matches!(
            engine.active_downloads.lock().await.get("large-v3-turbo-q8_0"),
            Some(current) if Arc::ptr_eq(current, &active_download)
        ));
        assert!(engine.reserve_active_download("large-v3-turbo-q8_0").await.is_err());
    }

    #[tokio::test]
    async fn late_cancellation_preserves_a_completed_model_state() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");

        std::fs::write(&model_path, b"ggml\0\0\0\0").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&model_path)
            .unwrap()
            .set_len(834 * 1024 * 1024) // sparse file at the catalog size
            .unwrap();

        engine.discover_models().await.unwrap();
        let active_download = engine.reserve_active_download("large-v3-turbo-q8_0").await.unwrap();
        engine
            .finish_download("large-v3-turbo-q8_0", &active_download, &model_path, Ok(()))
            .await
            .unwrap();

        assert_eq!(
            engine
                .cancel_download_with_timeout("large-v3-turbo-q8_0", Duration::from_millis(1))
                .await
                .unwrap(),
            CancelDownloadOutcome::Cancelled
        );
        assert!(matches!(
            tiny_model(&engine.discover_models().await.unwrap()).status,
            ModelStatus::Available
        ));
    }

    async fn stalled_http_server(
    ) -> (
        String,
        oneshot::Receiver<()>,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (headers_sent, headers_ready) = oneshot::channel();
        let (release_body, body_released) = oneshot::channel();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            socket.flush().await.unwrap();
            headers_sent.send(()).unwrap();
            let _ = body_released.await;
            let _ = socket.write_all(b"test").await;
        });

        (format!("http://{address}/model.bin"), headers_ready, release_body, server)
    }

    async fn response_http_server(
        content_length: usize,
        body: &'static [u8],
    ) -> (
        String,
        oneshot::Receiver<Vec<u8>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (request_sent, request_received) = oneshot::channel();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let bytes_read = socket.read(&mut buffer).await.unwrap();
                if bytes_read == 0 {
                    break;
                }

                request.extend_from_slice(&buffer[..bytes_read]);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            request_sent.send(request).unwrap();

            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
            socket.flush().await.unwrap();
        });

        (format!("http://{address}/model.bin"), request_received, server)
    }

    #[tokio::test]
    async fn downloaded_model_sends_user_agent_and_rejects_undersized_valid_header() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        engine.discover_models().await.unwrap();
        let (url, request, server) = response_http_server(8, b"ggml\0\0\0\0").await;

        let error = engine.download_model_from_url("large-v3-turbo-q8_0", &url, None).await.unwrap_err();
        let request = String::from_utf8(request.await.unwrap()).unwrap();
        server.await.unwrap();

        assert!(error.to_string().contains("too small"));
        assert!(request.to_ascii_lowercase().contains(&format!(
            "user-agent: protokol/{}",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(!dir.path().join("ggml-large-v3-turbo-q8_0.bin").exists());
        assert!(matches!(
            engine
                .available_models
                .read()
                .await
                .get("large-v3-turbo-q8_0")
                .expect("tiny should remain cached")
                .status,
            ModelStatus::Missing
        ));
    }


    #[tokio::test]
    async fn cancelling_a_stalled_download_waits_for_cleanup_before_retry_can_start() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Arc::new(WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap());
        let (url_a, headers_a, release_a, server_a) = stalled_http_server().await;

        let download_a_engine = Arc::clone(&engine);
        let download_a = tokio::spawn(async move {
            download_a_engine
                .download_model_from_url("large-v3-turbo-q8_0", &url_a, None)
                .await
        });

        timeout(Duration::from_secs(1), headers_a)
            .await
            .expect("first request should receive response headers")
            .unwrap();

        assert!(engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        let status_while_active = engine.discover_models().await.unwrap();
        assert!(matches!(
            tiny_model(&status_while_active).status,
            ModelStatus::Downloading { progress: 0 }
        ));

        timeout(Duration::from_secs(1), engine.cancel_download("large-v3-turbo-q8_0"))
            .await
            .expect("cancellation should not wait for a stalled response body")
            .unwrap();

        let download_a_result = timeout(Duration::from_secs(1), download_a)
            .await
            .expect("cancelled worker should finish promptly")
            .unwrap();
        assert!(is_download_cancelled(&download_a_result.unwrap_err()));
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(!dir.path().join("ggml-large-v3-turbo-q8_0.bin").exists());

        let (url_b, headers_b, release_b, server_b) = stalled_http_server().await;
        let download_b_engine = Arc::clone(&engine);
        let download_b = tokio::spawn(async move {
            download_b_engine
                .download_model_from_url("large-v3-turbo-q8_0", &url_b, None)
                .await
        });
        timeout(Duration::from_secs(1), headers_b)
            .await
            .expect("retry should reserve the released model slot")
            .unwrap();
        assert!(engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));

        timeout(Duration::from_secs(1), engine.cancel_download("large-v3-turbo-q8_0"))
            .await
            .expect("retry cancellation should also complete promptly")
            .unwrap();
        assert!(is_download_cancelled(
            &timeout(Duration::from_secs(1), download_b)
                .await
                .expect("retry worker should finish promptly")
                .unwrap()
                .unwrap_err()
        ));

        let _ = release_a.send(());
        let _ = release_b.send(());
        let _ = server_a.await;
        let _ = server_b.await;
    }

    #[tokio::test]
    async fn incomplete_response_cleans_partial_file_and_cache() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        engine.discover_models().await.unwrap();
        let (url, _request, server) = response_http_server(8, b"ggml").await;

        let error = engine
            .download_model_from_url("large-v3-turbo-q8_0", &url, None)
            .await
            .unwrap_err();
        server.await.unwrap();

        assert!(error.to_string().contains("Failed to read chunk"));
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(!model_path.exists());
        assert!(matches!(
            engine
                .available_models
                .read()
                .await
                .get("large-v3-turbo-q8_0")
                .expect("tiny should remain cached")
                .status,
            ModelStatus::Missing
        ));

        let models = engine.discover_models().await.unwrap();
        assert!(matches!(tiny_model(&models).status, ModelStatus::Missing));
    }

    #[tokio::test]
    async fn terminal_download_error_releases_the_active_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        std::fs::write(&model_path, vec![0_u8; 2 * 1024 * 1024]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            socket.read(&mut request).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });

        assert!(engine
            .download_model_from_url("large-v3-turbo-q8_0", &format!("http://{address}/model.bin"), None)
            .await
            .is_err());
        server.await.unwrap();

        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
        assert!(!model_path.exists());
        let models = engine.discover_models().await.unwrap();
        assert!(matches!(tiny_model(&models).status, ModelStatus::Missing));
    }

    #[tokio::test]
    async fn a_file_with_another_checksum_is_refused_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let engine = WhisperEngine::new_with_models_dir(Some(dir.path().to_path_buf())).unwrap();
        let model_path = dir.path().join("ggml-large-v3-turbo-q8_0.bin");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            socket.read(&mut request).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nggml\0\0\0\0")
                .await
                .unwrap();
        });

        let expected = crate::config::whisper_model_source("large-v3-turbo-q8_0").unwrap().sha256;
        let error = engine
            .download_checked("large-v3-turbo-q8_0", &format!("http://{address}/model.bin"), Some(expected), None)
            .await
            .unwrap_err();
        server.await.unwrap();

        assert!(error.to_string().contains("пошкоджено"), "{error}");
        assert!(!model_path.exists());
        assert!(!engine.active_downloads.lock().await.contains_key("large-v3-turbo-q8_0"));
    }
}

/// How sure Whisper was of each word of the final text: the lowest
/// probability of the tokens under the word's span (mapped like the times)
pub(crate) fn word_probs(raw_len: usize, marks: &[(usize, f64, f32)], final_text: &str) -> Vec<f32> {
    let n_words = final_text.split(' ').filter(|w| !w.is_empty()).count();
    if marks.is_empty() {
        return vec![1.0; n_words];
    }
    let raw_len = raw_len.max(1) as f64;
    let final_len = final_text.chars().count().max(1) as f64;
    let mut out = Vec::new();
    let mut pos = 0usize;
    for (k, word) in final_text.split(' ').enumerate() {
        if k > 0 {
            pos += 1;
        }
        let len = word.chars().count();
        if !word.is_empty() {
            let a = (pos as f64 / final_len * raw_len) as usize;
            let b = (((pos + len) as f64 / final_len * raw_len) as usize).max(a + 1);
            let first = marks.partition_point(|(o, _, _)| *o <= a).saturating_sub(1);
            let p = marks[first..].iter().take_while(|(o, _, _)| *o < b).map(|(_, _, p)| *p).fold(1.0f32, f32::min);
            out.push(p);
        }
        pos += len;
    }
    out
}

/// A time for each word of the final text: its relative position in the
/// raw Whisper text (clean-up changes it only slightly) mapped to the time
/// of the token at that position.
pub(crate) fn words_with_times(raw_len: usize, marks: &[(usize, f64)], final_text: &str) -> Vec<(String, f64)> {
    if marks.is_empty() {
        return Vec::new();
    }
    let raw_len = raw_len.max(1) as f64;
    let final_len = final_text.chars().count().max(1) as f64;
    let mut out = Vec::new();
    let mut pos = 0usize;
    for (k, word) in final_text.split(' ').enumerate() {
        if k > 0 {
            pos += 1;
        }
        let len = word.chars().count();
        if !word.is_empty() {
            let at = ((pos as f64 + len as f64 / 2.0) / final_len * raw_len) as usize;
            let i = marks.partition_point(|(o, _)| *o <= at).saturating_sub(1);
            out.push((word.to_string(), marks[i].1));
        }
        pos += len;
    }
    // Times never go back
    for i in 1..out.len() {
        if out[i].1 < out[i - 1].1 {
            out[i].1 = out[i - 1].1;
        }
    }
    out
}

#[cfg(test)]
mod word_prob_tests {
    #[test]
    fn a_word_is_as_sure_as_its_least_sure_token() {
        // « Добрий» (0.9), « де» (0.4) «нь» (0.95), «.» (0.99)
        let marks = vec![(0, 0.1, 0.9), (7, 0.5, 0.4), (10, 0.6, 0.95), (12, 0.7, 0.99)];
        let p = super::word_probs(13, &marks, "Добрий день.");
        assert_eq!(p.len(), 2);
        assert!((p[0] - 0.9).abs() < 1e-6);
        assert!((p[1] - 0.4).abs() < 1e-6);
        assert_eq!(super::word_probs(5, &[], "раз два"), vec![1.0, 1.0]);
    }
}

#[cfg(test)]
mod word_time_tests {
    #[test]
    fn words_get_the_time_of_their_tokens() {
        // Tokens « Добрий», « день», «.», « Почнемо» (21 chars in all)
        let marks = vec![(0, 0.1), (7, 0.5), (12, 0.9), (13, 1.4)];
        let w = super::words_with_times(21, &marks, "Добрий день. Почнемо");
        assert_eq!(w.iter().map(|(_, t)| *t).collect::<Vec<_>>(), vec![0.1, 0.5, 1.4]);
    }
}
