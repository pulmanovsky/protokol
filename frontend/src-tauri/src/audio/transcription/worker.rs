// audio/transcription/worker.rs
//
// Parallel transcription worker pool and chunk processing logic.

use super::engine::TranscriptionEngine;
use super::provider::TranscriptionError;
use super::together::{fits, join, TOGETHER_MAX_S};
use crate::audio::AudioChunk;
use log::{error, info, warn};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Runtime};

// Sequence counter for transcript updates
static SEQUENCE_COUNTER: AtomicU64 = AtomicU64::new(0);

// Speech detection flag - reset per recording session
static SPEECH_DETECTED_EMITTED: AtomicBool = AtomicBool::new(false);

/// Reset the speech detected flag for a new recording session
pub fn reset_speech_detected_flag() {
    SPEECH_DETECTED_EMITTED.store(false, Ordering::SeqCst);
    info!("🔍 SPEECH_DETECTED_EMITTED reset to: {}", SPEECH_DETECTED_EMITTED.load(Ordering::SeqCst));
}

/// Returns true if the transcript text is non-trivial and should be emitted.
/// Filters empty/whitespace-only text; no confidence gating is applied.
fn should_emit_transcript(text: &str) -> bool {
    !text.trim().is_empty()
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TranscriptUpdate {
    pub text: String,
    pub timestamp: String, // Wall-clock time for reference (e.g., "14:30:05")
    pub source: String,
    pub sequence_id: u64,
    pub chunk_start_time: f64, // Legacy field, kept for compatibility
    pub is_partial: bool,
    pub confidence: f32,
    // NEW: Recording-relative timestamps for playback sync
    pub audio_start_time: f64, // Seconds from recording start (e.g., 125.3)
    pub audio_end_time: f64,   // Seconds from recording start (e.g., 128.6)
    pub duration: f64,          // Segment duration in seconds (e.g., 3.3)
}

// NOTE: get_transcript_history and get_recording_meeting_name functions
// have been moved to recording_commands.rs where they have access to RECORDING_MANAGER

/// What the end of a recording did not wait for: from where on (seconds of
/// the recording) and how many pieces of speech
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeftOut {
    pub from: f64,
    pub pieces: usize,
}

impl LeftOut {
    fn note(left: &mut Option<LeftOut>, at: f64) {
        match left {
            Some(l) => {
                l.from = l.from.min(at);
                l.pieces += 1;
            }
            None => *left = Some(LeftOut { from: at, pieces: 1 }),
        }
    }
}

/// How the live text keeps pace with the speech, for the day journal: numbers
/// only. A line for every [`PACE_EVERY`] passes and one for the rest.
#[derive(Default)]
struct Pace {
    /// Seconds each pass took
    took: Vec<f64>,
    /// Pieces heard in these passes (waiting ones are heard together)
    pieces: usize,
    speech_s: f64,
    /// The most pieces that waited behind a pass
    waiting: u64,
}

const PACE_EVERY: usize = 25;
/// This module's own lines carry what was said and never reach the journal
/// (`logfile::PRIVATE_TARGETS`); these are numbers, so they get a name of
/// their own
const PACE_TARGET: &str = "app_lib::audio::live_pace";

impl Pace {
    fn note(&mut self, took: f64, pieces: usize, speech: f64, waiting: u64) {
        self.took.push(took);
        self.pieces += pieces;
        self.speech_s += speech;
        self.waiting = self.waiting.max(waiting);
    }

    /// The line for the passes noted since the last one, None when there are none
    fn line(&mut self) -> Option<String> {
        let Pace { mut took, pieces, speech_s, waiting } = std::mem::take(self);
        took.sort_by(f64::total_cmp);
        let (median, longest) = (*took.get(took.len() / 2)?, *took.last()?);
        Some(format!("LIVE-PACE {pieces} piece(s) in {} pass(es), {speech_s:.0} s of speech: {median:.1} s a pass, longest {longest:.1} s, at most {waiting} waiting", took.len()))
    }
}

/// The live text of a running recording. It can be a while behind the
/// speech; the end of the recording need not wait for all of it when the
/// whole recording is heard once more anyway (`speakers`).
pub struct LiveText {
    task: tokio::task::JoinHandle<Option<LeftOut>>,
    /// Set: what still waits is left out, only the pass that is running is finished
    given_up: Arc<AtomicBool>,
    /// The text comes from Whisper, which hears the whole recording again
    by_whisper: Arc<AtomicBool>,
}

impl LiveText {
    /// Can the end of the recording do without what still waits?
    pub fn by_whisper(&self) -> bool {
        self.by_whisper.load(Ordering::SeqCst)
    }

    /// Waits for the text to be finished: all of it, or, with `until`, only
    /// up to that moment and for the pass running then. Gives what was
    /// left out. Never longer than `limit`.
    pub async fn finish(self, until: Option<tokio::time::Instant>, limit: std::time::Duration) -> Option<LeftOut> {
        let LiveText { mut task, given_up, .. } = self;
        let ended = match until {
            Some(until) => match tokio::time::timeout_at(until, &mut task).await {
                Ok(ended) => Some(ended),
                Err(_) => {
                    given_up.store(true, Ordering::SeqCst);
                    None
                }
            },
            None => None,
        };
        let ended = match ended {
            Some(ended) => Ok(ended),
            None => tokio::time::timeout(limit, task).await,
        };
        match ended {
            Ok(Ok(left)) => left,
            Ok(Err(e)) => {
                warn!("The live text ended with an error: {e:?}");
                None
            }
            Err(_) => {
                warn!("The live text was not finished in {} s: the recording is closed without the rest", limit.as_secs());
                None
            }
        }
    }
}

/// Hears a recording's speech while it runs, piece by piece
pub fn start_transcription_task<R: Runtime>(
    app: AppHandle<R>,
    transcription_receiver: tokio::sync::mpsc::UnboundedReceiver<AudioChunk>,
) -> LiveText {
    let (given_up, by_whisper) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let task = live_text_task(app, transcription_receiver, given_up.clone(), by_whisper.clone());
    LiveText { task, given_up, by_whisper }
}

fn live_text_task<R: Runtime>(
    app: AppHandle<R>,
    transcription_receiver: tokio::sync::mpsc::UnboundedReceiver<AudioChunk>,
    given_up: Arc<AtomicBool>,
    by_whisper: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Option<LeftOut>> {
    tokio::spawn(async move {
        info!("🚀 Starting optimized parallel transcription task - guaranteeing zero chunk loss");

        // Initialize transcription engine (Whisper or Parakeet based on config)
        let transcription_engine = match super::engine::get_or_init_transcription_engine(&app).await {
            Ok(engine) => engine,
            Err(e) => {
                error!("Failed to initialize transcription engine: {}", e);
                let _ = app.emit("transcription-error", serde_json::json!({
                    "error": e,
                    "userMessage": "Не вдалося запустити розпізнавання мовлення. Перевірте модель у Налаштуваннях → Розпізнавання.",
                    "actionable": true,
                    "phase": "active"
                }));
                return None;
            }
        };
        by_whisper.store(matches!(transcription_engine, TranscriptionEngine::Whisper(_)), Ordering::SeqCst);
        // What the end of the recording did not wait for
        let left_out = Arc::new(std::sync::Mutex::new(None::<LeftOut>));

        // Create parallel workers for faster processing while preserving ALL chunks
        const NUM_WORKERS: usize = 1; // Serial processing ensures transcripts emit in chronological order
        // A Whisper piece carries its place in the live queue until it is
        // heard: the previous recording's speakers step waits meanwhile
        let (work_sender, work_receiver) = tokio::sync::mpsc::unbounded_channel::<(AudioChunk, Option<crate::whisper_engine::LiveQueued>)>();
        let work_receiver = Arc::new(tokio::sync::Mutex::new(work_receiver));

        // Track completion: AtomicU64 for chunks queued, AtomicU64 for chunks completed
        let chunks_queued = Arc::new(AtomicU64::new(0));
        let chunks_completed = Arc::new(AtomicU64::new(0));
        let input_finished = Arc::new(AtomicBool::new(false));

        info!("📊 Starting {} transcription worker{} (serial mode for ordered emission)", NUM_WORKERS, if NUM_WORKERS == 1 { "" } else { "s" });

        // Spawn worker tasks
        let mut worker_handles = Vec::new();
        for worker_id in 0..NUM_WORKERS {
            let engine_clone = match &transcription_engine {
                TranscriptionEngine::Whisper(e) => TranscriptionEngine::Whisper(e.clone()),
                TranscriptionEngine::Parakeet(e) => TranscriptionEngine::Parakeet(e.clone()),
                TranscriptionEngine::Provider(p) => TranscriptionEngine::Provider(p.clone()),
            };
            let app_clone = app.clone();
            let work_receiver_clone = work_receiver.clone();
            let chunks_completed_clone = chunks_completed.clone();
            let input_finished_clone = input_finished.clone();
            let chunks_queued_clone = chunks_queued.clone();
            let (given_up, left_out) = (given_up.clone(), left_out.clone());

            let worker_handle = tokio::spawn(async move {
                info!("👷 Worker {} started", worker_id);

                // PRE-VALIDATE model state to avoid repeated async calls per chunk
                let initial_model_loaded = engine_clone.is_model_loaded().await;
                let current_model = engine_clone
                    .get_current_model()
                    .await
                    .unwrap_or_else(|| "unknown".to_string());

                let engine_name = engine_clone.provider_name();

                if initial_model_loaded {
                    info!(
                        "✅ Worker {} pre-validation: {} model '{}' is loaded and ready",
                        worker_id, engine_name, current_model
                    );
                } else {
                    warn!("⚠️ Worker {} pre-validation: {} model not loaded - chunks may be skipped", worker_id, engine_name);
                }

                let mut pace = Pace::default();
                // Taken from the queue, but too long for the pass before
                let mut kept_back = None;
                // Parakeet's time follows the length of the sound: nothing to gain there
                let together = matches!(engine_clone, TranscriptionEngine::Whisper(_));
                loop {
                    let pass = next_pass(&mut *work_receiver_clone.lock().await, &mut kept_back, together).await;
                    match pass {
                        Some(pass) => {
                            // `_queued` is dropped when this pass is done
                            let (pieces, _queued): (Vec<AudioChunk>, Vec<_>) = pass.into_iter().unzip();
                            let count = pieces.len() as u64;
                            if given_up.load(Ordering::SeqCst) {
                                let mut left_out = left_out.lock().unwrap_or_else(|e| e.into_inner());
                                for piece in &pieces {
                                    LeftOut::note(&mut left_out, piece.timestamp);
                                }
                                chunks_completed_clone.fetch_add(count, Ordering::SeqCst);
                                continue;
                            }

                            // Check if model is still loaded before processing
                            if !engine_clone.is_model_loaded().await {
                                warn!("⚠️ Worker {}: Model unloaded, {} piece(s) from chunk {} on are not heard", worker_id, count, pieces[0].chunk_id);
                                // Still count as completed even if we can't process
                                chunks_completed_clone.fetch_add(count, Ordering::SeqCst);
                                continue;
                            }

                            let speech: f64 = pieces.iter().map(|p| p.data.len() as f64 / p.sample_rate as f64).sum();
                            let waiting = chunks_queued_clone.load(Ordering::SeqCst).saturating_sub(chunks_completed_clone.load(Ordering::SeqCst) + count);
                            let heard_in = std::time::Instant::now();
                            let heard = hear_pass(&engine_clone, pieces, &app_clone).await;
                            #[cfg(feature = "test-hooks")]
                            as_on_a_slower_mac(heard_in.elapsed()).await;
                            pace.note(heard_in.elapsed().as_secs_f64(), count as usize, speech, waiting);
                            if pace.took.len() >= PACE_EVERY {
                                if let Some(line) = pace.line() {
                                    info!(target: PACE_TARGET, "{line}");
                                }
                            }
                            for HeardLine { at: chunk_timestamp, lasts: chunk_duration, pieces: count, text: heard } in heard {
                                match heard {
                                    Ok((transcript, confidence_opt, is_partial)) => {
                                        let confidence_str = match confidence_opt {
                                            Some(c) => format!("{:.2}", c),
                                            None => "N/A".to_string(),
                                        };

                                        info!("🔍 Worker {} transcription result: text='{}', confidence={}, partial={}",
                    worker_id, transcript, confidence_str, is_partial);

                                        if should_emit_transcript(&transcript) {
                                            // PERFORMANCE: Only log transcription results, not every processing step
                                            info!("✅ Worker {} transcribed: {} (confidence: {}, partial: {})",
                                                  worker_id, transcript, confidence_str, is_partial);

                                            // Emit speech-detected event for frontend UX (only on first detection per session)
                                            // This is lightweight and provides better user feedback
                                            let current_flag = SPEECH_DETECTED_EMITTED.load(Ordering::SeqCst);
                                            info!("🔍 Checking speech-detected flag: current={}, will_emit={}", current_flag, !current_flag);

                                            if !current_flag {
                                                SPEECH_DETECTED_EMITTED.store(true, Ordering::SeqCst);
                                                match app_clone.emit("speech-detected", serde_json::json!({
                                                    "message": "Speech activity detected"
                                                })) {
                                                    Ok(_) => info!("🎤 ✅ First speech detected - successfully emitted speech-detected event"),
                                                    Err(e) => error!("🎤 ❌ Failed to emit speech-detected event: {}", e),
                                                }
                                            } else {
                                                info!("🔍 Speech already detected in this session, not re-emitting");
                                            }

                                            // Generate sequence ID and calculate timestamps FIRST
                                            let sequence_id = SEQUENCE_COUNTER.fetch_add(1, Ordering::SeqCst);
                                            let audio_start_time = chunk_timestamp; // Already in seconds from recording start
                                            let audio_end_time = chunk_timestamp + chunk_duration;

                                            // Save structured transcript segment to recording manager (only final results)
                                            // Save ALL segments (partial and final) to ensure complete JSON
                                            // Create structured segment with full timestamp data
                                            // NOTE: This is now handled via the transcript-update event emission below
                                            // The recording_commands module listens to these events and saves them
                                            // This decouples the transcription worker from direct RECORDING_MANAGER access

                                            // Emit transcript update with NEW recording-relative timestamps

                                            let update = TranscriptUpdate {
                                                text: transcript,
                                                timestamp: format_current_timestamp(), // Wall-clock for reference
                                                source: "Audio".to_string(),
                                                sequence_id,
                                                chunk_start_time: chunk_timestamp, // Legacy compatibility
                                                is_partial,
                                                confidence: confidence_opt.unwrap_or(0.85), // Default for providers without confidence
                                                // NEW: Recording-relative timestamps for sync
                                                audio_start_time,
                                                audio_end_time,
                                                duration: chunk_duration,
                                            };

                                            if let Err(e) = app_clone.emit("transcript-update", &update)
                                            {
                                                error!(
                                                    "Worker {}: Failed to emit transcript update: {}",
                                                    worker_id, e
                                                );
                                            }
                                            // PERFORMANCE: Removed verbose logging of every emission
                                        }
                                    }
                                    Err(e) => {
                                        // Improved error handling with specific cases
                                        match e {
                                            TranscriptionError::AudioTooShort { .. } => {
                                                // Skip silently, this is expected for very short chunks
                                                info!("Worker {}: {}", worker_id, e);
                                                chunks_completed_clone.fetch_add(count, Ordering::SeqCst);
                                                continue;
                                            }
                                            TranscriptionError::ModelNotLoaded => {
                                                warn!("Worker {}: Model unloaded during transcription", worker_id);
                                                chunks_completed_clone.fetch_add(count, Ordering::SeqCst);
                                                continue;
                                            }
                                            _ => {
                                                warn!("Worker {}: Transcription failed: {}", worker_id, e);
                                                let _ = app_clone.emit("transcription-warning", e.to_string());
                                            }
                                        }
                                    }
                                }

                                // Mark chunk as completed
                                let completed =
                                    chunks_completed_clone.fetch_add(count, Ordering::SeqCst) + count;
                                let queued = chunks_queued_clone.load(Ordering::SeqCst);

                                // PERFORMANCE: Only log progress every 5th chunk to reduce I/O overhead
                                if completed % 5 == 0 {
                                    info!(
                                        "Worker {}: Progress {}/{} chunks ({:.1}%)",
                                        worker_id,
                                        completed,
                                        queued,
                                        (completed as f64 / queued.max(1) as f64 * 100.0)
                                    );
                                }

                                // Emit progress event for frontend
                                let progress_percentage = if queued > 0 {
                                    (completed as f64 / queued as f64 * 100.0) as u32
                                } else {
                                    100
                                };

                                let _ = app_clone.emit("transcription-progress", serde_json::json!({
                                    "worker_id": worker_id,
                                    "chunks_completed": completed,
                                    "chunks_queued": queued,
                                    "progress_percentage": progress_percentage,
                                    "message": format!("Worker {} processing... ({}/{})", worker_id, completed, queued)
                                }));
                            }
                        }
                        None => {
                            // No more chunks available
                            if input_finished_clone.load(Ordering::SeqCst) {
                                // Double-check that all queued chunks are actually completed
                                let final_queued = chunks_queued_clone.load(Ordering::SeqCst);
                                let final_completed = chunks_completed_clone.load(Ordering::SeqCst);

                                if final_completed >= final_queued {
                                    info!(
                                        "👷 Worker {} finishing - all {}/{} chunks processed",
                                        worker_id, final_completed, final_queued
                                    );
                                    break;
                                } else {
                                    warn!("👷 Worker {} detected potential chunk loss: {}/{} completed, waiting...", worker_id, final_completed, final_queued);
                                    // AGGRESSIVE POLLING: Reduced from 50ms to 5ms for faster chunk detection during shutdown
                                    tokio::time::sleep(tokio::time::Duration::from_millis(5)).await;
                                }
                            } else {
                                // AGGRESSIVE POLLING: Reduced from 10ms to 1ms for faster response during shutdown
                                tokio::time::sleep(tokio::time::Duration::from_millis(1)).await;
                            }
                        }
                    }
                }

                if let Some(line) = pace.line() {
                    info!(target: PACE_TARGET, "{line}");
                }
                info!("👷 Worker {} completed", worker_id);
            });

            worker_handles.push(worker_handle);
        }

        // Main dispatcher: receive chunks and distribute to workers
        let mut receiver = transcription_receiver;
        while let Some(chunk) = receiver.recv().await {
            let queued = chunks_queued.fetch_add(1, Ordering::SeqCst) + 1;
            info!(
                "📥 Dispatching chunk {} to workers (total queued: {})",
                chunk.chunk_id, queued
            );

            let queued = match &transcription_engine {
                TranscriptionEngine::Whisper(e) => Some(e.queue_live()),
                _ => None,
            };
            if let Err(_) = work_sender.send((chunk, queued)) {
                error!("❌ Failed to send chunk to workers - this should not happen!");
                break;
            }
        }

        // Signal that input is finished
        input_finished.store(true, Ordering::SeqCst);
        drop(work_sender); // Close the channel to signal workers

        let total_chunks_queued = chunks_queued.load(Ordering::SeqCst);
        info!("📭 Input finished with {} total chunks queued. Waiting for all {} workers to complete...",
              total_chunks_queued, NUM_WORKERS);

        // Emit final chunk count to frontend
        let _ = app.emit("transcription-queue-complete", serde_json::json!({
            "total_chunks": total_chunks_queued,
            "message": format!("{} chunks queued for processing - waiting for completion", total_chunks_queued)
        }));

        // Wait for all workers to complete
        for (worker_id, handle) in worker_handles.into_iter().enumerate() {
            if let Err(e) = handle.await {
                error!("❌ Worker {} panicked: {:?}", worker_id, e);
            } else {
                info!("✅ Worker {} completed successfully", worker_id);
            }
        }

        // Final verification with retry logic to catch any stragglers
        let mut verification_attempts = 0;
        const MAX_VERIFICATION_ATTEMPTS: u32 = 10;

        loop {
            let final_queued = chunks_queued.load(Ordering::SeqCst);
            let final_completed = chunks_completed.load(Ordering::SeqCst);

            if final_queued == final_completed {
                info!(
                    "🎉 ALL {} chunks processed successfully - ZERO chunks lost!",
                    final_completed
                );
                break;
            } else if verification_attempts < MAX_VERIFICATION_ATTEMPTS {
                verification_attempts += 1;
                warn!("⚠️ Chunk count mismatch (attempt {}): {} queued, {} completed - waiting for stragglers...",
                     verification_attempts, final_queued, final_completed);

                // Wait a bit for any remaining chunks to be processed
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
            } else {
                error!(
                    "❌ CRITICAL: After {} attempts, chunk loss detected: {} queued, {} completed",
                    MAX_VERIFICATION_ATTEMPTS, final_queued, final_completed
                );

                // Emit critical error event
                let _ = app.emit(
                    "transcript-chunk-loss-detected",
                    serde_json::json!({
                        "chunks_queued": final_queued,
                        "chunks_completed": final_completed,
                        "chunks_lost": final_queued - final_completed,
                        "message": "Some transcript chunks may have been lost during shutdown"
                    }),
                );
                break;
            }
        }

        info!("✅ Parallel transcription task completed - all workers finished, ready for model unload");
        let left = *left_out.lock().unwrap_or_else(|e| e.into_inner());
        left
    })
}

/// A test build can hear as a slower Mac does: PROTOKOL_TEST_SLOWER=<how
/// many times as long a pass takes>
#[cfg(feature = "test-hooks")]
async fn as_on_a_slower_mac(took: std::time::Duration) {
    let times: f64 = std::env::var("PROTOKOL_TEST_SLOWER").ok().and_then(|t| t.parse().ok()).unwrap_or(1.0);
    tokio::time::sleep(took.mul_f64((times - 1.0).max(0.0))).await;
}

/// The next piece, with those that already wait right behind it (`together`):
/// joined, they cost about one pass (`together.rs`). A piece that no longer
/// fits is kept back for the pass after. None when no more pieces come.
async fn next_pass<Q>(
    waiting: &mut tokio::sync::mpsc::UnboundedReceiver<(AudioChunk, Q)>,
    kept_back: &mut Option<(AudioChunk, Q)>,
    together: bool,
) -> Option<Vec<(AudioChunk, Q)>> {
    let (first, queued) = match kept_back.take() {
        Some(piece) => piece,
        None => waiting.recv().await?,
    };
    let (mut pieces, mut places) = (vec![first], vec![queued]);
    while together {
        let Ok((piece, queued)) = waiting.try_recv() else { break };
        if !fits(&pieces, &piece, TOGETHER_MAX_S) {
            *kept_back = Some((piece, queued));
            break;
        }
        pieces.push(piece);
        places.push(queued);
    }
    Some(pieces.into_iter().zip(places).collect())
}

/// One line of the live text: its place in the recording (seconds), how many
/// pieces it holds and what was heard in them
struct HeardLine {
    at: f64,
    lasts: f64,
    pieces: u64,
    text: std::result::Result<(String, Option<f32>, bool), TranscriptionError>,
}

/// Hears the pieces of one pass: as one sound, or, when several give no text
/// that way (a noise in one of them can spoil it), one by one
async fn hear_pass<R: Runtime>(engine: &TranscriptionEngine, pieces: Vec<AudioChunk>, app: &AppHandle<R>) -> Vec<HeardLine> {
    let mut passes = vec![pieces.clone()];
    let mut heard = Vec::new();
    while let Some(pass) = passes.pop() {
        let count = pass.len() as u64;
        let Some((sound, lasts)) = join(pass) else { continue };
        let at = sound.timestamp;
        let text = transcribe_chunk_with_provider(engine, sound, app).await;
        if count > 1 && matches!(&text, Ok((text, ..)) if text.is_empty()) {
            info!("{count} pieces gave no text together: they are heard one by one");
            passes = pieces.iter().rev().map(|p| vec![p.clone()]).collect();
            continue;
        }
        heard.push(HeardLine { at, lasts, pieces: count, text });
    }
    heard
}

/// Transcribe audio chunk using the appropriate provider (Whisper, Parakeet, or trait-based)
/// Returns: (text, confidence Option, is_partial)
async fn transcribe_chunk_with_provider<R: Runtime>(
    engine: &TranscriptionEngine,
    chunk: AudioChunk,
    app: &AppHandle<R>,
) -> std::result::Result<(String, Option<f32>, bool), TranscriptionError> {
    // Convert to 16kHz mono for transcription
    let transcription_data = if chunk.sample_rate != 16000 {
        crate::audio::audio_processing::resample_audio(&chunk.data, chunk.sample_rate, 16000)
    } else {
        chunk.data
    };

    // Skip VAD processing here since the pipeline already extracted speech using VAD
    let speech_samples = transcription_data;

    // Check for empty samples - improved error handling
    if speech_samples.is_empty() {
        warn!(
            "Audio chunk {} is empty, skipping transcription",
            chunk.chunk_id
        );
        return Err(TranscriptionError::AudioTooShort {
            samples: 0,
            minimum: 1600, // 100ms at 16kHz
        });
    }

    // Calculate energy for logging/monitoring only
    let energy: f32 =
        speech_samples.iter().map(|&x| x * x).sum::<f32>() / speech_samples.len() as f32;
    info!(
        "Processing speech audio chunk {} with {} samples (energy: {:.6})",
        chunk.chunk_id,
        speech_samples.len(),
        energy
    );

    // Transcribe using the appropriate engine (with improved error handling)
    match engine {
        TranscriptionEngine::Whisper(whisper_engine) => {
            // Get language preference from global state
            let language = crate::get_language_preference_internal();

            match whisper_engine
                .transcribe_audio_with_confidence(speech_samples, language)
                .await
            {
                Ok((text, confidence, is_partial)) => {
                    let cleaned_text = text.trim().to_string();
                    if cleaned_text.is_empty() {
                        return Ok((String::new(), Some(confidence), is_partial));
                    }

                    info!(
                        "Whisper transcription complete for chunk {}: '{}' (confidence: {:.2}, partial: {})",
                        chunk.chunk_id, cleaned_text, confidence, is_partial
                    );

                    Ok((cleaned_text, Some(confidence), is_partial))
                }
                Err(e) => {
                    error!(
                        "Whisper transcription failed for chunk {}: {}",
                        chunk.chunk_id, e
                    );

                    let transcription_error = TranscriptionError::EngineFailed(e.to_string());
                    let _ = app.emit(
                        "transcription-error",
                        &serde_json::json!({
                            "error": transcription_error.to_string(),
                            "userMessage": format!("Помилка розпізнавання: {}", transcription_error),
                            "actionable": false,
                            "phase": "active"
                        }),
                    );

                    Err(transcription_error)
                }
            }
        }
        TranscriptionEngine::Parakeet(parakeet_engine) => {
            match parakeet_engine.transcribe_audio(speech_samples).await {
                Ok(text) => {
                    let cleaned_text = text.trim().to_string();
                    if cleaned_text.is_empty() {
                        return Ok((String::new(), None, false));
                    }

                    info!(
                        "Parakeet transcription complete for chunk {}: '{}'",
                        chunk.chunk_id, cleaned_text
                    );

                    // Parakeet doesn't provide confidence or partial results
                    Ok((cleaned_text, None, false))
                }
                Err(e) => {
                    error!(
                        "Parakeet transcription failed for chunk {}: {}",
                        chunk.chunk_id, e
                    );

                    let transcription_error = TranscriptionError::EngineFailed(e.to_string());
                    let _ = app.emit(
                        "transcription-error",
                        &serde_json::json!({
                            "error": transcription_error.to_string(),
                            "userMessage": format!("Помилка розпізнавання: {}", transcription_error),
                            "actionable": false,
                            "phase": "active"
                        }),
                    );

                    Err(transcription_error)
                }
            }
        }
        TranscriptionEngine::Provider(provider) => {
            // NEW: Trait-based provider (clean, unified interface)
            let language = crate::get_language_preference_internal();

            match provider.transcribe(speech_samples, language).await {
                Ok(result) => {
                    let cleaned_text = result.text.trim().to_string();
                    if cleaned_text.is_empty() {
                        return Ok((String::new(), result.confidence, result.is_partial));
                    }

                    let confidence_str = match result.confidence {
                        Some(c) => format!("confidence: {:.2}", c),
                        None => "no confidence".to_string(),
                    };

                    info!(
                        "{} transcription complete for chunk {}: '{}' ({}, partial: {})",
                        provider.provider_name(),
                        chunk.chunk_id,
                        cleaned_text,
                        confidence_str,
                        result.is_partial
                    );

                    Ok((cleaned_text, result.confidence, result.is_partial))
                }
                Err(e) => {
                    error!(
                        "{} transcription failed for chunk {}: {}",
                        provider.provider_name(),
                        chunk.chunk_id,
                        e
                    );

                    let _ = app.emit(
                        "transcription-error",
                        &serde_json::json!({
                            "error": e.to_string(),
                            "userMessage": format!("Помилка розпізнавання: {}", e),
                            "actionable": false,
                            "phase": "active"
                        }),
                    );

                    Err(e)
                }
            }
        }
    }
}

/// Format current timestamp (wall-clock time)
fn format_current_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();

    let hours = (now.as_secs() / 3600) % 24;
    let minutes = (now.as_secs() / 60) % 60;
    let seconds = now.as_secs() % 60;

    format!("{:02}:{:02}:{:02}", hours, minutes, seconds)
}

/// Format recording-relative time as [MM:SS]
#[allow(dead_code)]
fn format_recording_time(seconds: f64) -> String {
    let total_seconds = seconds.floor() as u64;
    let minutes = total_seconds / 60;
    let secs = total_seconds % 60;

    format!("[{:02}:{:02}]", minutes, secs)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn keeps_short_acknowledgements() {
            assert!(should_emit_transcript("Yes"));
            assert!(should_emit_transcript("ok"));
        }

        #[test]
        fn drops_empty_and_whitespace_only() {
            assert!(!should_emit_transcript(""));
            assert!(!should_emit_transcript("   "));
        }
    }


#[cfg(test)]
mod live_text_tests {
    use super::*;
    use std::time::Duration;

    /// A stand-in for the task: `pieces` pieces a second apart, each heard in `each`
    fn heard(pieces: usize, each: Duration) -> LiveText {
        let given_up = Arc::new(AtomicBool::new(false));
        let stop = given_up.clone();
        let task = tokio::spawn(async move {
            let mut left = None;
            for i in 0..pieces {
                if stop.load(Ordering::SeqCst) {
                    LeftOut::note(&mut left, i as f64);
                    continue;
                }
                tokio::time::sleep(each).await;
            }
            left
        });
        LiveText { task, given_up, by_whisper: Arc::new(AtomicBool::new(true)) }
    }

    #[test]
    fn the_journal_says_how_the_text_keeps_pace() {
        let mut pace = Pace::default();
        assert_eq!(pace.line(), None);
        for (took, pieces, waiting) in [(3.0, 1, 0), (4.5, 3, 2), (3.2, 1, 1)] {
            pace.note(took, pieces, 5.0 * pieces as f64, waiting);
        }
        assert_eq!(pace.line().unwrap(), "LIVE-PACE 5 piece(s) in 3 pass(es), 25 s of speech: 3.2 s a pass, longest 4.5 s, at most 2 waiting");
        assert_eq!(pace.line(), None);
        assert!(!crate::logfile::private(&format!("[INFO][{PACE_TARGET}] LIVE-PACE")));
        assert!(crate::logfile::private(&format!("[INFO][{}] …", module_path!())));
    }

    fn piece(chunk_id: u64, seconds: f64) -> AudioChunk {
        AudioChunk {
            data: vec![0.0; (seconds * 16_000.0) as usize],
            sample_rate: 16_000,
            timestamp: chunk_id as f64 * seconds,
            chunk_id,
            device_type: crate::audio::recording_state::DeviceType::Microphone,
        }
    }

    /// Which pieces each pass took when all of them were waiting already
    async fn passes(pieces: Vec<AudioChunk>, together: bool) -> Vec<Vec<u64>> {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        for piece in pieces {
            sender.send((piece, ())).unwrap();
        }
        drop(sender);
        let (mut kept_back, mut passes) = (None, Vec::new());
        while let Some(pass) = next_pass(&mut receiver, &mut kept_back, together).await {
            passes.push(pass.iter().map(|(p, _)| p.chunk_id).collect());
        }
        passes
    }

    #[tokio::test]
    async fn waiting_pieces_are_heard_together_and_none_is_lost() {
        let each = TOGETHER_MAX_S / 3.0;
        let waiting = || (0..10).map(|i| piece(i, each)).collect::<Vec<_>>();
        assert_eq!(passes(waiting(), true).await, [vec![0, 1, 2], vec![3, 4, 5], vec![6, 7, 8], vec![9]]);
        assert_eq!(passes(waiting(), false).await.len(), 10);
        // Longer than a pass may be: still heard, alone
        assert_eq!(passes(vec![piece(0, TOGETHER_MAX_S * 2.0), piece(1, 1.0)], true).await, [vec![0], vec![1]]);
    }

    #[tokio::test]
    async fn a_piece_is_heard_at_once_when_no_other_waits() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        sender.send((piece(0, 5.0), ())).unwrap();
        let pass = tokio::time::timeout(Duration::from_secs(1), next_pass(&mut receiver, &mut None, true)).await.unwrap();
        assert_eq!(pass.unwrap().len(), 1);
    }

    const EACH: Duration = Duration::from_millis(100);
    const LIMIT: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn the_end_of_a_recording_waits_only_for_a_while_and_for_the_piece_being_heard() {
        let started = tokio::time::Instant::now();
        // 100 pieces behind, 10 s in all, given up in the middle of the third
        let left = heard(100, EACH).finish(Some(started + Duration::from_millis(250)), LIMIT).await.unwrap();
        assert!(left.pieces >= 90, "{left:?}");
        assert_eq!(left.from as usize + left.pieces, 100, "{left:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn nothing_is_left_out_when_the_text_keeps_pace_or_nobody_hears_it_again() {
        let soon = tokio::time::Instant::now() + Duration::from_secs(10);
        assert_eq!(heard(2, EACH).finish(Some(soon), LIMIT).await, None);
        let started = tokio::time::Instant::now();
        assert_eq!(heard(5, EACH).finish(None, LIMIT).await, None);
        assert!(started.elapsed() >= EACH * 5);
    }
}

/// Writes an event (e.g. the microphone was muted) into the live transcript
/// at the given recording time, through the same channel as speech segments.
pub fn emit_marker<R: Runtime>(app: &AppHandle<R>, text: &str, at_seconds: f64) {
    let update = TranscriptUpdate {
        text: text.to_string(),
        timestamp: format_current_timestamp(),
        source: "Marker".to_string(),
        sequence_id: SEQUENCE_COUNTER.fetch_add(1, Ordering::SeqCst),
        chunk_start_time: at_seconds,
        is_partial: false,
        confidence: 1.0,
        audio_start_time: at_seconds,
        audio_end_time: at_seconds,
        duration: 0.0,
    };
    if let Err(e) = app.emit("transcript-update", &update) {
        error!("Failed to emit transcript marker: {}", e);
    }
}
