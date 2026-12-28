use std::sync::Arc;
use std::collections::VecDeque;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use anyhow::Result;
use log::{debug, error, info, warn};
use crate::batch_audio_metric;
use super::batch_processor::AudioMetricsBatcher;
use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};

use super::devices::AudioDevice;
use super::recording_state::{AudioChunk, AudioError, RecordingState, DeviceType};
use super::audio_processing::{audio_to_mono, LoudnessNormalizer, NoiseSuppressionProcessor, HighPassFilter};
use super::echo::EchoCanceller;
use super::vad::{ContinuousVadProcessor, LIVE_MAX_SEGMENT_MS};

/// How long a silence must last before the VAD closes a speech segment, and
/// therefore how long the audio clips handed to the ASR engine are.
///
/// Live-path policy: 500ms (the established live policy).
/// The batch paths (`import.rs` / `retranscription.rs`) use 2000ms instead —
/// they have no latency requirement, so they optimize purely for ASR request
/// length. The live path cannot: with continuous audio (e.g. a podcast played
/// as system audio) a 2000ms redemption keeps one VAD segment open
/// indefinitely, withholds live transcript emission, and overruns the
/// accumulated-speech-buffer warning threshold. Speech without such a pause
/// is still handed on in pieces of at most `LIVE_MAX_SEGMENT_MS` (5 s).
const VAD_REDEMPTION_TIME_MS: u32 = 500;

/// Pairs the microphone and the system channel into windows of the same span.
///
/// Both channels come in pieces of their own size at moments of their own,
/// so at any instant one of them is a few milliseconds ahead. A window is
/// taken only when both have it whole: filling the shorter one with silence
/// (as was done before) put a gap into one of the channels in nearly every
/// window and moved the channels against each other by as much. Silence is
/// filled in only for a channel that is absent or has stopped coming, and a
/// channel that comes later is placed where it arrived.
struct AudioMixerRingBuffer {
    mic_buffer: VecDeque<f32>,
    system_buffer: VecDeque<f32>,
    window_size_samples: usize,
    /// How far behind the other a channel may fall before it is taken as
    /// stopped. Until then the other one waits for it
    patience: usize,
    max_buffer_size: usize,  // Safety limit
    /// How far each channel has come on the common timeline: samples that
    /// came plus silence filled in
    mic_position: u64,
    system_position: u64,
    /// Has anything come from the channel yet?
    mic_started: bool,
    system_started: bool,
    /// Silence put in place of a channel that had started and then stopped
    /// coming, in samples; zero while the channel comes
    mic_missed: u64,
    system_missed: u64,
}

impl AudioMixerRingBuffer {
    fn new(sample_rate: u32) -> Self {
        let window_ms = 600.0;
        let window_size_samples = (sample_rate as f32 * window_ms / 1000.0) as usize;
        // A piece that is late by a hiccup of the system must not be taken
        // for the end of its channel
        let patience = window_size_samples * 2;
        // The channels stay within `patience` of each other, so this limit
        // is only a safeguard
        let max_buffer_size = window_size_samples * 8;

        info!("🔊 Ring buffer initialized: window={}ms ({} samples), max={}ms ({} samples)",
              window_ms, window_size_samples,
              window_ms * 8.0, max_buffer_size);

        Self {
            mic_buffer: VecDeque::with_capacity(max_buffer_size),
            system_buffer: VecDeque::with_capacity(max_buffer_size),
            window_size_samples,
            patience,
            max_buffer_size,
            mic_position: 0,
            system_position: 0,
            mic_started: false,
            system_started: false,
            mic_missed: 0,
            system_missed: 0,
        }
    }

    fn add_samples(&mut self, device_type: DeviceType, samples: Vec<f32>) {
        let rate = self.window_size_samples as f32 / 0.6;
        let (buffer, position, started, missed, other) = match device_type {
            DeviceType::Microphone => (&mut self.mic_buffer, &mut self.mic_position, &mut self.mic_started, &mut self.mic_missed, self.system_position),
            DeviceType::System => (&mut self.system_buffer, &mut self.system_position, &mut self.system_started, &mut self.system_missed, self.mic_position),
        };
        // A channel that starts after the other, or comes again after it had
        // stopped, is placed where it arrived: its piece ends where the
        // other channel is now
        if !*started || *missed > 0 {
            let behind = other.saturating_sub(*position + samples.len() as u64).min(self.max_buffer_size as u64);
            buffer.extend(std::iter::repeat(0.0).take(behind as usize));
            *position += behind;
            if *missed > 0 {
                info!("The {} comes again after {:.1} s of silence put in its place",
                      FROM[from(&device_type)], (*missed + behind) as f32 / rate);
            }
            *started = true;
            *missed = 0;
        }
        *position += samples.len() as u64;
        buffer.extend(samples);

        if self.mic_buffer.len() > self.max_buffer_size {
            warn!("⚠️ Microphone buffer overflow: {} > {} samples, dropping oldest {} samples",
                  self.mic_buffer.len(), self.max_buffer_size,
                  self.mic_buffer.len() - self.max_buffer_size);
        }
        if self.system_buffer.len() > self.max_buffer_size {
            error!("🔴 SYSTEM AUDIO BUFFER OVERFLOW: {} > {} samples, dropping {} samples - THIS CAUSES DISTORTION!",
                  self.system_buffer.len(), self.max_buffer_size,
                  self.system_buffer.len() - self.max_buffer_size);
        }
        while self.mic_buffer.len() > self.max_buffer_size {
            self.mic_buffer.pop_front();
        }
        while self.system_buffer.len() > self.max_buffer_size {
            self.system_buffer.pop_front();
        }
    }

    /// Does this channel hold up the other: it has less than a window, it
    /// comes (it is neither absent nor stopped), and it is not yet so far
    /// behind as to be taken for stopped?
    fn waited_for(&self, device_type: DeviceType) -> bool {
        let (own, comes, other) = match device_type {
            DeviceType::Microphone => (self.mic_buffer.len(), self.mic_started && self.mic_missed == 0, self.system_buffer.len()),
            DeviceType::System => (self.system_buffer.len(), self.system_started && self.system_missed == 0, self.mic_buffer.len()),
        };
        own < self.window_size_samples && comes && other < own + self.patience
    }

    fn can_mix(&self) -> bool {
        let window = self.window_size_samples;
        (self.mic_buffer.len() >= window || self.system_buffer.len() >= window)
            && !self.waited_for(DeviceType::Microphone)
            && !self.waited_for(DeviceType::System)
    }

    fn extract_window(&mut self) -> Option<(Vec<f32>, Vec<f32>)> {
        if !self.can_mix() {
            return None;
        }
        // A channel that is absent or has stopped (only such a one has less
        // than a window here) is filled with silence up to where the other
        // one is; a channel that has a window is never touched
        let window = self.window_size_samples;
        let level = self.mic_buffer.len().max(self.system_buffer.len());
        for (buffer, position, started, missed, name) in [
            (&mut self.mic_buffer, &mut self.mic_position, self.mic_started, &mut self.mic_missed, FROM[0]),
            (&mut self.system_buffer, &mut self.system_position, self.system_started, &mut self.system_missed, FROM[1]),
        ] {
            if buffer.len() >= window {
                continue;
            }
            let silence = level - buffer.len();
            buffer.extend(std::iter::repeat(0.0).take(silence));
            *position += silence as u64;
            if started {
                if *missed == 0 {
                    info!("The {name} has stopped coming: silence is put in its place");
                }
                *missed += silence as u64;
            }
        }
        let mic_window = self.mic_buffer.drain(..window).collect();
        let sys_window = self.system_buffer.drain(..window).collect();
        Some((mic_window, sys_window))
    }

    /// Where the timeline has come: the channel that is furthest on
    fn timeline(&self) -> u64 {
        self.mic_position.max(self.system_position)
    }

    /// Nothing came from either channel for a while: both are given silence
    /// up to `upto` on the timeline, at most a window at a time (taken out by
    /// [`Self::extract_window`]). A channel that had come counts as stopped,
    /// so when it comes again it is placed where it arrived
    fn put_silence(&mut self, upto: u64) {
        let step = upto.saturating_sub(self.timeline()).min(self.window_size_samples as u64);
        if step == 0 {
            return;
        }
        let target = self.timeline() + step;
        for (buffer, position, started, missed) in [
            (&mut self.mic_buffer, &mut self.mic_position, self.mic_started, &mut self.mic_missed),
            (&mut self.system_buffer, &mut self.system_position, self.system_started, &mut self.system_missed),
        ] {
            let silence = target.saturating_sub(*position);
            buffer.extend(std::iter::repeat(0.0).take(silence as usize));
            *position += silence;
            if started {
                *missed += silence;
            }
        }
    }

    /// What is left of both channels at the end, less than a window
    fn take_rest(&mut self) -> (Vec<f32>, Vec<f32>) {
        let len = self.mic_buffer.len().max(self.system_buffer.len());
        let mut mic: Vec<f32> = self.mic_buffer.drain(..).collect();
        let mut sys: Vec<f32> = self.system_buffer.drain(..).collect();
        mic.resize(len, 0.0);
        sys.resize(len, 0.0);
        (mic, sys)
    }
}

/// Silence goes in for the time nothing came from either channel only after
/// this long a quiet (sound that comes in bursts is never taken for it)
const QUIET_BEFORE_SILENCE_S: f64 = 1.5;
/// ... and only when the timeline is this far behind the clock
const BEHIND_BEFORE_SILENCE_S: f64 = 1.0;
/// The timeline stays this far behind the clock, room for sound that is late
const KEEP_BEHIND_S: f64 = 0.5;
/// When nothing at all has come since the pipeline started (the computer's
/// sound alone, and nothing played), the clock counts from the start once
/// this long has passed: a slow start of a device is not taken for silence
const NOTHING_CAME_S: f64 = 30.0;

/// How far the timeline (`timeline` samples) should be filled with silence
/// now: `None` while something comes or the timeline keeps up with the
/// clock. `clock_s`: seconds of recording (pauses left out) since the
/// timeline began; `quiet_s`: seconds since anything came.
///
/// The computer's sound gives nothing while nothing plays, so a recording of
/// it alone had gaps where the meeting was silent, or no sound at all
/// («No audio checkpoints to merge», a meeting without sound). Silence in
/// place of that keeps the recording as long as the meeting.
fn silence_upto(timeline: u64, clock_s: f64, quiet_s: f64, rate: f64) -> Option<u64> {
    if quiet_s < QUIET_BEFORE_SILENCE_S {
        return None;
    }
    let clock = (clock_s.max(0.0) * rate) as u64;
    if clock < timeline + (BEHIND_BEFORE_SILENCE_S * rate) as u64 {
        return None;
    }
    Some(clock - (KEEP_BEHIND_S * rate) as u64)
}

/// Simple audio mixer without aggressive ducking
/// Combines mic + system audio with basic clipping prevention
struct ProfessionalAudioMixer;

/// Samples that were not numbers since the recording started, by where they
/// came from: the microphone, the system sound
static NOT_NUMBERS: [std::sync::atomic::AtomicUsize; 2] = [std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0)];
const FROM: [&str; 2] = ["microphone", "system sound"];

fn from(device: &DeviceType) -> usize {
    match device {
        DeviceType::Microphone => 0,
        DeviceType::System => 1,
    }
}

/// A device can hand over a sample that is not a number. One such sample
/// stays in a filter for good, and mixed into the recording it cost the
/// recording all its sound (ffmpeg refuses to store it). Such samples are
/// taken as silence, here and once more before the two sounds are mixed.
fn make_whole(samples: &mut [f32], from: usize) {
    let replaced = samples.iter_mut().filter(|s| !s.is_finite()).map(|s| *s = 0.0).count();
    if replaced > 0 && from == 1 {
        // Said on the recording island while it lasts
        super::live_levels::system_not_numbers();
    }
    if replaced > 0 && NOT_NUMBERS[from].fetch_add(replaced, std::sync::atomic::Ordering::SeqCst) == 0 {
        warn!("The {} gave samples that are not numbers: they are recorded as silence", FROM[from]);
    }
}

/// A test build can make the microphone hand over a sample that is not a
/// number in every window
#[cfg(feature = "test-hooks")]
fn with_bad_sample(mut mic_window: Vec<f32>) -> Vec<f32> {
    if std::env::var_os("PROTOKOL_TEST_BAD_SAMPLE").is_some() {
        if let Some(first) = mic_window.first_mut() {
            *first = f32::NAN;
        }
    }
    mic_window
}

/// A test build can record speech from a file in place of both channels, so
/// nothing of the room or the computer is recorded and nothing is played:
/// PROTOKOL_TEST_SPEECH=<mono 32-bit float, little-endian, at the pipeline's
/// rate>. The next recording goes on where the one before ended; after the
/// end of the file comes silence.
#[cfg(feature = "test-hooks")]
fn speech_from_file(mic_window: &mut [f32], sys_window: &mut [f32]) {
    static SPEECH: std::sync::Mutex<Option<std::vec::IntoIter<f32>>> = std::sync::Mutex::new(None);
    let Some(file) = std::env::var_os("PROTOKOL_TEST_SPEECH") else { return };
    let mut speech = SPEECH.lock().unwrap_or_else(|e| e.into_inner());
    let speech = speech.get_or_insert_with(|| {
        let bytes = std::fs::read(&file).unwrap_or_default();
        info!("TEST speech from a file: {} samples", bytes.len() / 4);
        bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect::<Vec<_>>().into_iter()
    });
    mic_window.fill_with(|| speech.next().unwrap_or(0.0));
    sys_window.fill(0.0);
}

/// A test build can keep the two channels as they reach the mixer:
/// PROTOKOL_TEST_DUMP_WINDOWS=<folder> adds each window to mic.f32 and
/// sys.f32 there (mono, 32-bit float, little-endian, at the pipeline's rate).
#[cfg(feature = "test-hooks")]
fn dump_windows(mic: &[f32], sys: &[f32]) {
    let Some(folder) = std::env::var_os("PROTOKOL_TEST_DUMP_WINDOWS") else { return };
    let folder = std::path::PathBuf::from(folder);
    for (name, samples) in [("mic.f32", mic), ("sys.f32", sys)] {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(folder.join(name)) {
            let _ = std::io::Write::write_all(&mut file, &bytes);
        }
    }
}

impl Drop for ProfessionalAudioMixer {
    fn drop(&mut self) {
        let [mic, sys] = [0, 1].map(|i| NOT_NUMBERS[i].load(std::sync::atomic::Ordering::SeqCst));
        if mic + sys > 0 {
            warn!("Samples that were not numbers and were recorded as silence: {} {mic}, {} {sys}", FROM[0], FROM[1]);
        }
    }
}

impl ProfessionalAudioMixer {
    /// One for each recording
    fn new(_sample_rate: u32) -> Self {
        for count in &NOT_NUMBERS {
            count.store(0, std::sync::atomic::Ordering::SeqCst);
        }
        Self
    }

    fn mix_window(&mut self, mic_window: &[f32], sys_window: &[f32]) -> Vec<f32> {
        // Handle different lengths (already padded by extract_window, but defensive)
        let max_len = mic_window.len().max(sys_window.len());
        let mut mixed = Vec::with_capacity(max_len);

        // Professional mixing with soft scaling to prevent distortion
        // Uses proportional scaling instead of hard clamping to avoid artifacts
        for i in 0..max_len {
            let mic = mic_window.get(i).copied().unwrap_or(0.0);
            let sys = sys_window.get(i).copied().unwrap_or(0.0);

            // Pre-scale system audio to 70% to leave headroom
            // This prevents constant soft scaling which can cause pumping artifacts
            // Mic is normalized to -23 LUFS (already optimal), system needs reduction
            let sys_scaled = sys * 1.0;
            let _mic_scaled = mic * 0.8;  // Reserved for future mic scaling

            // Sum without ducking - mic stays at full volume, system slightly reduced
            let sum = mic + sys_scaled;

            // CRITICAL FIX: Soft scaling prevents distortion artifacts
            // If the sum would exceed ±1.0, scale down PROPORTIONALLY
            // This avoids hard clipping distortion that sounds like "radio breaks"
            let sum_abs = sum.abs();
            let mixed_sample = if sum_abs > 1.0 {
                // Scale down to fit within ±1.0
                sum / sum_abs
            } else {
                sum
            };

            mixed.push(mixed_sample);
        }

        mixed
    }
}

/// Simplified audio capture without broadcast channels
#[derive(Clone)]
pub struct AudioCapture {
    device: Arc<AudioDevice>,
    state: Arc<RecordingState>,
    sample_rate: u32,        // Original device sample rate
    channels: u16,
    chunk_counter: Arc<std::sync::atomic::AtomicU64>,
    device_type: DeviceType,
    recording_sender: Option<mpsc::UnboundedSender<AudioChunk>>,
    /// Only the microphone has one: it is let into the recording and out of it
    gate: Option<Arc<super::microphone_keeper::Gate>>,
    needs_resampling: bool,  // Flag if resampling is required
    // CRITICAL FIX: Persistent resampler to preserve energy across chunks
    resampler: Arc<std::sync::Mutex<Option<SincFixedIn<f32>>>>,
    // Buffering for variable-size chunks → fixed-size resampler input
    resampler_input_buffer: Arc<std::sync::Mutex<Vec<f32>>>,
    resampler_chunk_size: usize,  // Fixed chunk size for resampler (512 samples)
    // Audio enhancement processors (microphone only)
    noise_suppressor: Arc<std::sync::Mutex<Option<NoiseSuppressionProcessor>>>,
    high_pass_filter: Arc<std::sync::Mutex<Option<HighPassFilter>>>,
    // The microphone's loudness is evened out in the pipeline, after the
    // loudspeakers' sound has been taken out of it
    // Note: Using global recording timestamp for synchronization
}

impl AudioCapture {
    pub fn new(
        device: Arc<AudioDevice>,
        state: Arc<RecordingState>,
        sample_rate: u32,
        channels: u16,
        device_type: DeviceType,
        recording_sender: Option<mpsc::UnboundedSender<AudioChunk>>,
        gate: Option<Arc<super::microphone_keeper::Gate>>,
    ) -> Self {
        // CRITICAL FIX: Detect if resampling is needed
        // Pipeline expects 48kHz, but Bluetooth devices often report 8kHz, 16kHz, or 44.1kHz
        const TARGET_SAMPLE_RATE: u32 = 48000;
        let needs_resampling = sample_rate != TARGET_SAMPLE_RATE;

        // Detect device kind (Bluetooth vs Wired) for adaptive processing
        // Use reasonable defaults for buffer size (512 samples is typical)
        let device_kind = super::device_detection::InputDeviceKind::detect(&device.name, 512, sample_rate);

        if needs_resampling {
            warn!(
                "⚠️ SAMPLE RATE MISMATCH DETECTED ⚠️"
            );
            warn!(
                "🔄 [{:?}] Audio device '{}' ({:?}) reports {} Hz (pipeline expects {} Hz)",
                device_type, device.name, device_kind, sample_rate, TARGET_SAMPLE_RATE
            );
            warn!(
                "🔄 Automatic resampling will be applied: {} Hz → {} Hz",
                sample_rate, TARGET_SAMPLE_RATE
            );

            // Log which resampling strategy will be used
            let ratio = TARGET_SAMPLE_RATE as f64 / sample_rate as f64;
            let strategy = if ratio >= 2.0 {
                "High-quality upsampling (sinc_len=512, Cubic interpolation)"
            } else if ratio >= 1.5 {
                "Moderate upsampling (sinc_len=384, Cubic)"
            } else if ratio > 1.0 {
                "Small upsampling (sinc_len=256, Linear)"
            } else if ratio <= 0.5 {
                "Anti-aliased downsampling (sinc_len=512, Cubic)"
            } else {
                "Moderate downsampling (sinc_len=384, Linear)"
            };
            info!("   Resampling strategy: {}", strategy);
        } else {
            info!(
                "✅ [{:?}] Audio device '{}' ({:?}) uses {} Hz (matches pipeline)",
                device_type, device.name, device_kind, sample_rate
            );
        }

        // Initialize audio enhancement processors for MICROPHONE ONLY
        // System audio doesn't need enhancement (already clean)
        let (noise_suppressor, high_pass_filter) = if matches!(device_type, DeviceType::Microphone) {
            // Initialize noise suppression (RNNoise) at 48kHz - CONDITIONAL based on flag
            let ns = if super::ffmpeg_mixer::RNNOISE_APPLY_ENABLED {
                match NoiseSuppressionProcessor::new(TARGET_SAMPLE_RATE) {
                    Ok(processor) => {
                        info!("✅ RNNoise noise suppression ENABLED for microphone '{}' (10-15 dB reduction)", device.name);
                        Some(processor)
                    }
                    Err(e) => {
                        warn!("⚠️ Failed to create noise suppressor: {}, continuing without noise suppression", e);
                        None
                    }
                }
            } else {
                info!("ℹ️ RNNoise noise suppression DISABLED for microphone '{}' (flag: RNNOISE_APPLY_ENABLED=false)", device.name);
                info!("   Whisper handles noise well internally - RNNoise is optional");
                None
            };

            // Initialize high-pass filter (removes rumble below 80 Hz)
            let hpf = {
                let filter = HighPassFilter::new(TARGET_SAMPLE_RATE, 80.0);
                info!("✅ High-pass filter initialized for microphone '{}' (cutoff: 80 Hz)", device.name);
                Some(filter)
            };

            (ns, hpf)
        } else {
            // System audio: no enhancement needed
            info!("ℹ️ System audio '{}' captured raw (no enhancement)", device.name);
            (None, None)
        };

        // CRITICAL FIX: Initialize persistent resampler to preserve energy across chunks
        // Creating a new resampler per chunk causes energy amplification and incorrect output sizes
        // Use fixed chunk size of 512 samples with buffering for variable-size input
        const RESAMPLER_CHUNK_SIZE: usize = 512;

        let resampler = if needs_resampling {
            let ratio = TARGET_SAMPLE_RATE as f64 / sample_rate as f64;

            // Adaptive parameters based on sample rate ratio (same logic as resample_audio)
            let (sinc_len, interpolation_type, oversampling) = if ratio >= 2.0 {
                (512, SincInterpolationType::Cubic, 512)
            } else if ratio >= 1.5 {
                (384, SincInterpolationType::Cubic, 384)
            } else if ratio > 1.0 {
                (256, SincInterpolationType::Linear, 256)
            } else if ratio <= 0.5 {
                (512, SincInterpolationType::Cubic, 512)
            } else {
                (384, SincInterpolationType::Linear, 384)
            };

            let params = SincInterpolationParameters {
                sinc_len,
                f_cutoff: 0.95,
                interpolation: interpolation_type,
                oversampling_factor: oversampling,
                window: WindowFunction::BlackmanHarris2,
            };

            match SincFixedIn::<f32>::new(
                ratio,
                2.0,  // Maximum relative deviation
                params,
                RESAMPLER_CHUNK_SIZE,
                1,    // Mono
            ) {
                Ok(resampler) => {
                    info!("✅ Persistent resampler initialized for '{}' ({}Hz → {}Hz, chunk_size={})",
                          device.name, sample_rate, TARGET_SAMPLE_RATE, RESAMPLER_CHUNK_SIZE);
                    info!("   Buffering enabled for variable-size chunks (e.g., 320, 512, 1024, etc.)");
                    Some(resampler)
                }
                Err(e) => {
                    warn!("⚠️ Failed to create persistent resampler: {}, will use fallback", e);
                    None
                }
            }
        } else {
            None
        };

        Self {
            device,
            state,
            sample_rate,
            channels,
            chunk_counter: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            device_type,
            recording_sender,
            gate,
            needs_resampling,
            resampler: Arc::new(std::sync::Mutex::new(resampler)),
            resampler_input_buffer: Arc::new(std::sync::Mutex::new(Vec::with_capacity(RESAMPLER_CHUNK_SIZE * 2))),
            resampler_chunk_size: RESAMPLER_CHUNK_SIZE,
            noise_suppressor: Arc::new(std::sync::Mutex::new(noise_suppressor)),
            high_pass_filter: Arc::new(std::sync::Mutex::new(high_pass_filter)),
            // Using global recording time for sync
        }
    }

    /// Process audio data directly from callback
    pub fn process_audio_data(&self, data: &[f32]) {
        #[cfg(feature = "test-hooks")]
        let zeros;
        #[cfg(feature = "test-hooks")]
        let data = if super::devices::lookup::pretend::is(&self.device.name) {
            use super::devices::lookup::pretend::{now, Now};
            match now() {
                Now::On => data,
                Now::Moved => {
                    zeros = data.repeat(2);
                    &zeros
                }
                Now::Silent => {
                    zeros = vec![0.0; data.len()];
                    &zeros
                }
                _ => return,
            }
        } else {
            data
        };
        if self.gate.as_ref().is_some_and(|gate| !gate.pass(data, self.channels, self.sample_rate)) {
            return;
        }

        // Check if still recording
        if !self.state.is_recording() {
            return;
        }

        // Convert to mono if needed
        let mut mono_data = if self.channels > 1 {
            audio_to_mono(data, self.channels)
        } else {
            data.to_vec()
        };
        // Before any filter sees it: a sample that is not a number stays in a filter for good
        make_whole(&mut mono_data, from(&self.device_type));

        // CRITICAL FIX: Resample to 48kHz if device uses different sample rate
        // This fixes Bluetooth devices (like Sony WH-1000XM4) that report 16kHz or 44.1kHz
        // Without this, audio is sped up 3x and VAD fails
        //
        // IMPORTANT: Uses PERSISTENT resampler with BUFFERING to preserve energy across chunks
        // Creating a new resampler per chunk causes energy amplification (173.5% RMS)
        // Buffering handles variable chunk sizes (320, 512, 1024, etc.) by accumulating to fixed 512-sample chunks
        const TARGET_SAMPLE_RATE: u32 = 48000;
        if self.needs_resampling {
            let before_len = mono_data.len();
            let before_rms = if !mono_data.is_empty() {
                (mono_data.iter().map(|&x| x * x).sum::<f32>() / mono_data.len() as f32).sqrt()
            } else {
                0.0
            };

            // Use persistent resampler with buffering to handle variable chunk sizes
            let mut resampled_output = Vec::new();
            let mut used_persistent_resampler = false;

            if let Ok(mut buffer_lock) = self.resampler_input_buffer.lock() {
                // Add new samples to buffer
                buffer_lock.extend_from_slice(&mono_data);

                // Process complete chunks through the resampler
                if let Ok(mut resampler_lock) = self.resampler.lock() {
                    if let Some(ref mut resampler) = *resampler_lock {
                        used_persistent_resampler = true;

                        // Process as many complete chunks as we have
                        while buffer_lock.len() >= self.resampler_chunk_size {
                            // Extract exactly chunk_size samples
                            let chunk: Vec<f32> = buffer_lock.drain(0..self.resampler_chunk_size).collect();

                            // Rubato expects input as Vec<Vec<f32>> (one Vec per channel)
                            let waves_in = vec![chunk];

                            match resampler.process(&waves_in, None) {
                                Ok(mut waves_out) => {
                                    if let Some(output) = waves_out.pop() {
                                        resampled_output.extend_from_slice(&output);
                                    }
                                }
                                Err(e) => {
                                    warn!("⚠️ Persistent resampler processing failed: {}", e);
                                    used_persistent_resampler = false;
                                    break;
                                }
                            }
                        }
                        // Remaining samples in buffer will be processed in next iteration
                    }
                }
            }

            // CRITICAL: Only update mono_data if we got output from persistent resampler
            // If buffer is accumulating (< 512 samples), skip this chunk - data is safely buffered
            // and will be processed in next iteration with proper resampling
            let has_resampled_output = !resampled_output.is_empty();

            if has_resampled_output {
                mono_data = resampled_output;
            } else if !used_persistent_resampler {
                // Only fallback if persistent resampler is not available at all
                mono_data = super::audio_processing::resample_audio(
                    &mono_data,
                    self.sample_rate,
                    TARGET_SAMPLE_RATE,
                );
            } else {
                // Buffering: samples are accumulating in buffer, waiting for 512-sample chunk
                // Don't send partial/unprocessed data - return early
                // Audio is NOT lost - it's in the buffer and will be processed next iteration
                return;
            }

            // Log resampling only occasionally to avoid spam
            let chunk_id = self.chunk_counter.load(std::sync::atomic::Ordering::SeqCst);
            if chunk_id % 100 == 0 && has_resampled_output {
                let after_len = mono_data.len();
                let after_rms = if !mono_data.is_empty() {
                    (mono_data.iter().map(|&x| x * x).sum::<f32>() / mono_data.len() as f32).sqrt()
                } else {
                    0.0
                };
                let ratio = TARGET_SAMPLE_RATE as f64 / self.sample_rate as f64;
                let rms_preservation = if before_rms > 0.0 { (after_rms / before_rms) * 100.0 } else { 100.0 };

                let buffer_size = if let Ok(buf) = self.resampler_input_buffer.lock() {
                    buf.len()
                } else {
                    0
                };

                info!(
                    "🔄 [{:?}] Persistent buffered resampler: {}Hz → {}Hz (ratio: {:.2}x)",
                    self.device_type,
                    self.sample_rate,
                    TARGET_SAMPLE_RATE,
                    ratio
                );
                info!(
                    "   Chunk {}: {} → {} samples, RMS preservation: {:.1}%, buffer: {}",
                    chunk_id,
                    before_len,
                    after_len,
                    rms_preservation,
                    buffer_size
                );
            }
        }

        // Live levels for the UI come from the real samples; then the in-app mic mute
        super::live_levels::record(&self.device_type, &mono_data);
        super::live_levels::apply_mute(&self.device_type, &mut mono_data);

        // AUDIO ENHANCEMENT PIPELINE (Microphone Only)
        // Processing order is critical: high-pass → noise suppression here,
        // then echo cancelling → normalization in the pipeline
        if matches!(self.device_type, DeviceType::Microphone) {
            // STEP 1: Apply high-pass filter to remove low-frequency rumble (< 80 Hz)
            if let Ok(mut hpf_lock) = self.high_pass_filter.lock() {
                if let Some(ref mut filter) = *hpf_lock {
                    mono_data = filter.process(&mono_data);
                }
            }

            // STEP 2: Apply RNNoise noise suppression (10-15 dB reduction) - CONDITIONAL
            if super::ffmpeg_mixer::RNNOISE_APPLY_ENABLED {
                if let Ok(mut ns_lock) = self.noise_suppressor.lock() {
                    if let Some(ref mut suppressor) = *ns_lock {
                        let before_len = mono_data.len();
                        mono_data = suppressor.process(&mono_data);
                        let after_len = mono_data.len();

                        // CRITICAL MONITORING: Track buffer health
                        let chunk_id = self.chunk_counter.load(std::sync::atomic::Ordering::SeqCst);
                        if chunk_id % 100 == 0 {
                            let buffered = suppressor.buffered_samples();
                            let length_delta = (before_len as i32 - after_len as i32).abs();

                            debug!("🔇 Noise suppression health: in={}, out={}, delta={}, buffered={}, RMS={:.4}",
                                   before_len, after_len, length_delta, buffered,
                                   if !mono_data.is_empty() {
                                       (mono_data.iter().map(|&x| x * x).sum::<f32>() / mono_data.len() as f32).sqrt()
                                   } else { 0.0 });

                            // WARN if accumulating samples (potential latency buildup)
                            if buffered > 1000 {
                                warn!("⚠️ RNNoise accumulating samples: {} buffered (potential latency issue!)",
                                      buffered);
                            }

                            // WARN if significant length mismatch
                            if length_delta > 50 {
                                warn!("⚠️ RNNoise length mismatch: input={} output={} (delta={})",
                                      before_len, after_len, length_delta);
                            }
                        }
                    }
                }
            }

            // The loudness is evened out later, in the pipeline: there the
            // loudspeakers' sound is taken out of the microphone first, so
            // that the user's voice alone is measured
        }

        // Create audio chunk with stream-specific timestamp (get ID first for logging)
        let chunk_id = self.chunk_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        // RAW AUDIO: No gain applied here - will be applied AFTER mixing
        // This prevents amplifying system audio bleed-through in the microphone

        // DIAGNOSTIC: Log audio levels for debugging (especially mic issues)
        // if chunk_id % 100 == 0 && !mono_data.is_empty() {
        //     let raw_rms = (mono_data.iter().map(|&x| x * x).sum::<f32>() / mono_data.len() as f32).sqrt();
        //     let raw_peak = mono_data.iter().map(|&x| x.abs()).fold(0.0f32, f32::max);

        //         info!("🎙️ [{:?}] Chunk {} - Raw: RMS={:.6}, Peak={:.6}",
        //               self.device_type, chunk_id, raw_rms, raw_peak);

        //     // Warn if microphone is completely silent
        //     if matches!(self.device_type, DeviceType::Microphone) && raw_rms == 0.0 && raw_peak == 0.0 {
        //         warn!("⚠️ Microphone producing ZERO audio - check permissions or hardware!");
        //     }
        // }
        // else if chunk_id % 100 == 0 && matches!(self.device_type, DeviceType::System) {
        //     let raw_rms = (mono_data.iter().map(|&x| x * x).sum::<f32>() / mono_data.len() as f32).sqrt();
        //     let raw_peak = mono_data.iter().map(|&x| x.abs()).fold(0.0f32, f32::max);
        //     info!("🔊 [{:?}] Chunk {} - Raw: RMS={:.6}, Peak={:.6}",
        //       self.device_type, chunk_id, raw_rms, raw_peak);
            
        //     // Warn if system audio is completely silent
        //     if raw_rms == 0.0 && raw_peak == 0.0 {
        //         warn!("⚠️ System audio producing ZERO audio - check permissions or hardware!");
        //     }
        // }

        // Use global recording timestamp for proper synchronization
        let timestamp = self.state.get_recording_duration().unwrap_or(0.0);

        // RAW AUDIO CHUNK: No gain applied - will be mixed and gained downstream
        // Use 48kHz if we resampled, otherwise use original rate
        let audio_chunk = AudioChunk {
            data: mono_data,  // Raw audio (resampled if needed), no gain yet
            sample_rate: if self.needs_resampling { 48000 } else { self.sample_rate },
            timestamp,
            chunk_id,
            device_type: self.device_type.clone(),
        };

        // NOTE: Raw audio is NOT sent to recording saver to prevent echo
        // Only the mixed audio (from AudioPipeline) is saved to file (see pipeline.rs:726-736)
        // This ensures we only record once: mic + system properly mixed
        // Individual raw streams go only to the transcription pipeline below

        // Send to processing pipeline for transcription
        if let Err(e) = self.state.send_audio_chunk(audio_chunk) {
            // Check if this is the "pipeline not ready" error
            if e.to_string().contains("Audio pipeline not ready") {
                // This is expected during initialization, just log it as debug
                debug!("Audio pipeline not ready yet, skipping chunk {}", chunk_id);
                return;
            }

            warn!("Failed to send audio chunk: {}", e);
            // More specific error handling based on failure reason
            let error = if e.to_string().contains("channel closed") {
                AudioError::ChannelClosed
            } else if e.to_string().contains("full") {
                AudioError::BufferOverflow
            } else {
                AudioError::ProcessingFailed
            };
            self.state.report_error(error);
        } else {
            debug!("Sent audio chunk {} ({} samples)", chunk_id, data.len());
        }
    }

    /// Handle stream errors with enhanced disconnect detection
    pub fn handle_stream_error(&self, error: cpal::StreamError) {
        error!("Audio stream error for device: {}, {}", self.device.name, error);

        // A microphone's trouble is not the recording's: it is replaced, and
        // is not counted among the errors that end a recording
        if let Some(gate) = &self.gate {
            gate.fail();
            return;
        }

        let error_str = error.to_string().to_lowercase();

        // Enhanced error detection for device disconnection
        let audio_error = if error_str.contains("device is no longer available")
            || error_str.contains("device not found")
            || error_str.contains("device disconnected")
            || error_str.contains("no such device")
            || error_str.contains("device unavailable")
            || error_str.contains("device removed")
        {
            warn!("🔌 Device disconnect detected for: {}", self.device.name);
            AudioError::DeviceDisconnected
        } else if error_str.contains("permission") || error_str.contains("access denied") {
            AudioError::PermissionDenied
        } else if error_str.contains("channel closed") {
            AudioError::ChannelClosed
        } else if error_str.contains("stream") && error_str.contains("failed") {
            AudioError::StreamFailed
        } else {
            warn!("Unknown audio error: {}", error);
            AudioError::StreamFailed
        };

        self.state.report_error(audio_error);
    }
}

/// VAD-driven audio processing pipeline
/// Uses Voice Activity Detection to segment speech in real-time and send only speech to Whisper
pub struct AudioPipeline {
    receiver: mpsc::UnboundedReceiver<AudioChunk>,
    transcription_sender: mpsc::UnboundedSender<AudioChunk>,
    state: Arc<RecordingState>,
    vad_processor: ContinuousVadProcessor,
    sample_rate: u32,
    chunk_id_counter: u64,
    // Performance optimization: reduce logging frequency
    last_summary_time: std::time::Instant,
    processed_chunks: u64,
    // Smart batching for audio metrics
    metrics_batcher: Option<AudioMetricsBatcher>,
    // PROFESSIONAL AUDIO MIXING: Ring buffer + RMS-based mixer
    ring_buffer: AudioMixerRingBuffer,
    mixer: ProfessionalAudioMixer,
    // Recording sender for pre-mixed audio
    recording_sender_for_mixed: Option<mpsc::UnboundedSender<AudioChunk>>,
    /// Takes the loudspeakers' sound out of the microphone channel
    echo: EchoCanceller,
    /// Evens out the loudness of the microphone, once the echo is out of it
    voice_level: Option<LoudnessNormalizer>,
    /// The time of the newest sound that came, for what is handed on at the end
    last_timestamp: f64,
    /// The end of both channels has been handed on
    ended: bool,
    /// When the pipeline started, when anything last came, and the recording
    /// time (pauses left out) at which the timeline began: for silence in
    /// place of what did not come (see [`silence_upto`])
    started_at: std::time::Instant,
    last_came: Option<std::time::Instant>,
    clock_from: Option<f64>,
}

impl AudioPipeline {
    pub fn new(
        receiver: mpsc::UnboundedReceiver<AudioChunk>,
        transcription_sender: mpsc::UnboundedSender<AudioChunk>,
        state: Arc<RecordingState>,
        target_chunk_duration_ms: u32,
        sample_rate: u32,
        mic_device_name: String,
        mic_device_kind: super::device_detection::InputDeviceKind,
        system_device_name: String,
        system_device_kind: super::device_detection::InputDeviceKind,
    ) -> Result<Self> {
        // Log device characteristics for adaptive buffering
        info!("🎛️ AudioPipeline initializing with device characteristics:");
        info!("   Mic: '{}' ({:?}) - Buffer: {:?}",
              mic_device_name, mic_device_kind, mic_device_kind.buffer_timeout());
        info!("   System: '{}' ({:?}) - Buffer: {:?}",
              system_device_name, system_device_kind, system_device_kind.buffer_timeout());

        // Device kind information can be used for adaptive buffering in the future
        // For now, we log it for monitoring and potential optimization
        let _ = (mic_device_name, mic_device_kind, system_device_name, system_device_kind);

        // Create VAD processor. The VAD processor handles 48kHz->16kHz resampling
        // internally.
        //
        // Redemption time is how long a silence must last before the VAD closes a
        // speech segment, so it decides how long the audio clips handed to the ASR
        // engine are. Conversational speech pauses constantly for breath and
        // mid-sentence thought, and every pause longer than this becomes a segment
        // boundary and therefore a separate transcription request.
        //
        // This was 400ms, which fragmented a 26-minute meeting into 322 requests with
        // a median length of 3.5s. Whisper is a fixed 30-second-window model: below
        // that it zero-pads the window and leans on its language-model prior, which
        // was trained on web subtitles, so short clips come back as memorised
        // boilerplate ("subscribe to the channel", "thank you") instead of speech.
        // Measured on a real recording, 47% of segment boundaries sat in the
        // 0.42-0.75s range that a longer redemption bridges.
        //
        // 500ms is the live-path policy (see the constant's doc comment). The
        // batch value (2000ms, `import.rs`/`retranscription.rs`) was tried here
        // first, but under continuous system audio it kept a VAD segment open
        // indefinitely and withheld live transcript emission, so live and batch
        // deliberately diverge. Speech with no such pause is cut into pieces of
        // at most 5 s at its quietest moment, so the live text keeps up with
        // someone who talks for minutes on end (it is a draft: speaker
        // recognition hears the recording again and replaces it).
        let vad_processor = ContinuousVadProcessor::new(sample_rate, VAD_REDEMPTION_TIME_MS)?
            .with_max_segment_ms(LIVE_MAX_SEGMENT_MS);
        info!(
            "VAD-driven pipeline: segments dispatched per speech burst (redemption_time={}ms, longest piece {}ms)",
            VAD_REDEMPTION_TIME_MS, LIVE_MAX_SEGMENT_MS
        );

        // Initialize professional audio mixing components
        let ring_buffer = AudioMixerRingBuffer::new(sample_rate);
        let mixer = ProfessionalAudioMixer::new(sample_rate);
        // Per-channel levels and the system channel, on the transcript's timeline
        super::channel_track::start(sample_rate);

        // Note: target_chunk_duration_ms is ignored - VAD controls segmentation now
        let _ = target_chunk_duration_ms;

        // EBU R128 loudness for the microphone (target: -23 LUFS)
        let voice_level = match LoudnessNormalizer::new(1, sample_rate) {
            Ok(normalizer) => Some(normalizer),
            Err(e) => {
                warn!("⚠️ Failed to create normalizer for microphone: {}, normalization disabled", e);
                None
            }
        };

        Ok(Self {
            receiver,
            transcription_sender,
            state,
            vad_processor,
            sample_rate,
            chunk_id_counter: 0,
            // Performance optimization: reduce logging frequency
            last_summary_time: std::time::Instant::now(),
            processed_chunks: 0,
            // Initialize metrics batcher for smart batching
            metrics_batcher: Some(AudioMetricsBatcher::new()),
            // Initialize professional audio mixing
            ring_buffer,
            mixer,
            recording_sender_for_mixed: None,  // Will be set by manager
            echo: EchoCanceller::new(sample_rate),
            voice_level,
            last_timestamp: 0.0,
            ended: false,
            started_at: std::time::Instant::now(),
            last_came: None,
            clock_from: None,
        })
    }

    /// Run the VAD-driven audio processing pipeline
    pub async fn run(mut self) -> Result<()> {
        info!("VAD-driven audio pipeline started - segments sent in real-time based on speech detection");

        // CRITICAL FIX: Continue processing until channel is closed, not based on recording state
        // This ensures ALL chunks are processed during shutdown, fixing premature meeting completion
        // Previous bug: Loop checked `while self.state.is_recording()` which caused early exit when
        // stop_recording() was called, losing flush signals and remaining chunks in the pipeline
        loop {
            // Receive audio chunks with timeout
            match tokio::time::timeout(
                std::time::Duration::from_millis(50), // Shorter timeout for responsiveness
                self.receiver.recv()
            ).await {
                Ok(Some(chunk)) => {
                    // PERFORMANCE: Check for flush signal (special chunk with ID >= u64::MAX - 10)
                    // Multiple flush signals may be sent to ensure processing
                    if chunk.chunk_id >= u64::MAX - 10 {
                        info!("📥 Received FLUSH signal #{} - flushing VAD processor", u64::MAX - chunk.chunk_id);
                        self.flush_remaining_audio()?;
                        // Continue processing to handle any remaining chunks
                        continue;
                    }

                    // PERFORMANCE OPTIMIZATION: Eliminate per-chunk logging overhead
                    // Logging in hot paths causes severe performance degradation
                    self.processed_chunks += 1;

                    // Smart batching: collect metrics instead of logging every chunk
                    if let Some(ref batcher) = self.metrics_batcher {
                        let avg_level = chunk.data.iter().map(|&x| x.abs()).sum::<f32>() / chunk.data.len() as f32;
                        let duration_ms = chunk.data.len() as f64 / chunk.sample_rate as f64 * 1000.0;

                        batch_audio_metric!(
                            Some(batcher),
                            chunk.chunk_id,
                            chunk.data.len(),
                            duration_ms,
                            avg_level
                        );
                    }

                    // CRITICAL: Log summary only every 200 chunks OR every 60 seconds (99.5% reduction)
                    // This eliminates I/O overhead in the audio processing hot path
                    // Use performance-optimized debug macro that compiles to nothing in release builds
                    if self.processed_chunks % 200 == 0 || self.last_summary_time.elapsed().as_secs() >= 60 {
                        perf_debug!("Pipeline processed {} chunks, current chunk: {} ({} samples)",
                                   self.processed_chunks, chunk.chunk_id, chunk.data.len());
                        self.last_summary_time = std::time::Instant::now();
                    }

                    // STEP 1: Add raw audio to ring buffer for mixing
                    self.note_came(chunk.data.len() as f64 / chunk.sample_rate.max(1) as f64);
                    self.last_timestamp = chunk.timestamp;
                    self.ring_buffer.add_samples(chunk.device_type.clone(), chunk.data);

                    // STEP 2: Mix audio in fixed windows when both streams have sufficient data
                    while self.ring_buffer.can_mix() {
                        if let Some((mic_window, sys_window)) = self.ring_buffer.extract_window() {
                            #[cfg(feature = "test-hooks")]
                            let mic_window = with_bad_sample(mic_window);
                            self.take_window(mic_window, sys_window);
                        }
                    }
                }
                Ok(None) => {
                    info!("Audio pipeline: sender closed after processing {} chunks", self.processed_chunks);
                    break;
                }
                Err(_) => {
                    // Nothing came: silence in its place once it lasts
                    self.keep_time();
                    continue;
                }
            }
        }

        // Flush any remaining VAD segments
        self.flush_remaining_audio()?;

        info!("VAD-driven audio pipeline ended");
        Ok(())
    }

    /// Something came (`seconds` long): the timeline begins with the first
    /// piece, where the recording time was when it started
    fn note_came(&mut self, seconds: f64) {
        self.last_came = Some(std::time::Instant::now());
        if self.clock_from.is_none() {
            let now = self.state.get_active_recording_duration().unwrap_or(0.0);
            self.clock_from = Some((now - seconds).max(0.0));
        }
    }

    /// Nothing came for a while: silence for that time, so the recording
    /// keeps the meeting's length (see [`silence_upto`])
    fn keep_time(&mut self) {
        if self.ended || !self.state.is_recording() || self.state.is_paused() {
            return;
        }
        let Some(now) = self.state.get_active_recording_duration() else { return };
        let quiet_s = match self.last_came {
            Some(at) => at.elapsed().as_secs_f64(),
            None => {
                let since_start = self.started_at.elapsed().as_secs_f64();
                if since_start < NOTHING_CAME_S {
                    return;
                }
                if self.clock_from.is_none() {
                    // The timeline begins where the pipeline did
                    self.clock_from = Some((now - since_start).max(0.0));
                    info!("Nothing came from either channel for {:.0} s: silence is put in its place", since_start);
                }
                since_start
            }
        };
        let Some(from) = self.clock_from else { return };
        let rate = self.sample_rate as f64;
        let Some(upto) = silence_upto(self.ring_buffer.timeline(), now - from, quiet_s, rate) else { return };
        let before = self.ring_buffer.timeline();
        while self.ring_buffer.timeline() < upto {
            self.ring_buffer.put_silence(upto);
            while let Some((mic_window, sys_window)) = self.ring_buffer.extract_window() {
                self.take_window(mic_window, sys_window);
            }
        }
        debug!("{:.1} s of silence put in where nothing came", (self.ring_buffer.timeline() - before) as f64 / rate);
    }

    /// One window of both channels: the loudspeakers' sound out of the
    /// microphone, then on to the timeline, the transcription and the recording
    fn take_window(&mut self, mut mic_window: Vec<f32>, mut sys_window: Vec<f32>) {
        make_whole(&mut mic_window, 0);
        make_whole(&mut sys_window, 1);
        #[cfg(feature = "test-hooks")]
        speech_from_file(&mut mic_window, &mut sys_window);
        #[cfg(feature = "test-hooks")]
        dump_windows(&mic_window, &sys_window);
        // Both channels come back later by the same span; nothing of them is lost
        let (mic_window, sys_window) = self.echo.process(&mic_window, &sys_window);
        self.hand_on(mic_window, sys_window);
    }

    /// The end of both channels: what had not filled a window, and what the
    /// echo canceller still held
    fn end_channels(&mut self) {
        if self.ended {
            return;
        }
        // Nothing came during the whole (short) recording: its length in
        // silence, so it is kept as a silent recording, not as a failed one
        if self.last_came.is_none() {
            let seconds = self.started_at.elapsed().as_secs_f64()
                .min(self.state.get_active_recording_duration().unwrap_or(0.0));
            if seconds >= 1.0 {
                info!("Nothing came from either channel: {:.1} s of silence is kept as the recording", seconds);
                let upto = self.ring_buffer.timeline().max((seconds * self.sample_rate as f64) as u64);
                while self.ring_buffer.timeline() < upto {
                    self.ring_buffer.put_silence(upto);
                    while let Some((mic_window, sys_window)) = self.ring_buffer.extract_window() {
                        self.take_window(mic_window, sys_window);
                    }
                }
            }
        }
        self.ended = true;
        let (mic_rest, sys_rest) = self.ring_buffer.take_rest();
        if !mic_rest.is_empty() {
            self.take_window(mic_rest, sys_rest);
        }
        let (mic_end, sys_end) = self.echo.finish();
        self.hand_on(mic_end, sys_end);
    }

    /// Cleaned microphone and system sound of the same span go to the
    /// timeline, the transcription (VAD + Whisper) and the recording
    fn hand_on(&mut self, mut mic_window: Vec<f32>, sys_window: Vec<f32>) {
        if mic_window.is_empty() {
            return;
        }
        // The loudness is measured on the microphone without the echo, so the
        // loudspeakers' sound does not pass for the user's voice
        if let Some(level) = self.voice_level.as_mut() {
            mic_window = level.normalize_loudness(&mic_window);
        }
        super::channel_track::push(&mic_window, &sys_window);
        // Simple mixing without aggressive ducking
        let mixed = self.mixer.mix_window(&mic_window, &sys_window);

        match self.vad_processor.process_audio(&mixed) {
            Ok(speech_segments) => {
                for segment in speech_segments {
                    let duration_ms = segment.end_timestamp_ms - segment.start_timestamp_ms;

                    if segment.samples.len() >= 800 {  // Minimum 50ms at 16kHz
                        info!("📤 Sending VAD segment: {:.1}ms, {} samples",
                              duration_ms, segment.samples.len());

                        let transcription_chunk = AudioChunk {
                            data: segment.samples,
                            sample_rate: 16000,
                            timestamp: segment.start_timestamp_ms / 1000.0,
                            chunk_id: self.chunk_id_counter,
                            device_type: DeviceType::Microphone,  // Mixed audio
                        };

                        if let Err(e) = self.transcription_sender.send(transcription_chunk) {
                            warn!("Failed to send VAD segment: {}", e);
                        } else {
                            self.chunk_id_counter += 1;
                        }
                    } else {
                        debug!("⏭️ Dropping short VAD segment: {:.1}ms ({} samples < 800)",
                               duration_ms, segment.samples.len());
                    }
                }
            }
            Err(e) => {
                warn!("⚠️ VAD error: {}", e);
            }
        }

        // The mixed audio for the recording
        if let Some(ref sender) = self.recording_sender_for_mixed {
            let recording_chunk = AudioChunk {
                data: mixed,
                sample_rate: self.sample_rate,
                timestamp: self.last_timestamp,
                chunk_id: self.chunk_id_counter,
                device_type: DeviceType::Microphone,  // Mixed audio
            };
            let _ = sender.send(recording_chunk);
        }
    }

    fn flush_remaining_audio(&mut self) -> Result<()> {
        info!("Flushing remaining audio from pipeline (processed {} chunks)", self.processed_chunks);

        // The recording is stopping: the end of both channels goes on first
        self.end_channels();

        // Flush any remaining audio from VAD processor and send segments to transcription
        match self.vad_processor.flush() {
            Ok(final_segments) => {
                for segment in final_segments {
                    let duration_ms = segment.end_timestamp_ms - segment.start_timestamp_ms;

                    // Send segments >= 50ms (800 samples at 16kHz) - matches main pipeline filter
                    if segment.samples.len() >= 800 {
                        info!("📤 Sending final VAD segment to Whisper: {:.1}ms duration, {} samples",
                              duration_ms, segment.samples.len());

                        let transcription_chunk = AudioChunk {
                            data: segment.samples,
                            sample_rate: 16000,
                            timestamp: segment.start_timestamp_ms / 1000.0,
                            chunk_id: self.chunk_id_counter,
                            device_type: DeviceType::Microphone,
                        };

                        if let Err(e) = self.transcription_sender.send(transcription_chunk) {
                            warn!("Failed to send final VAD segment: {}", e);
                        } else {
                            self.chunk_id_counter += 1;
                        }
                    } else {
                        info!("⏭️ Skipping short final segment: {:.1}ms ({} samples < 800)",
                              duration_ms, segment.samples.len());
                    }
                }
            }
            Err(e) => {
                warn!("Failed to flush VAD processor: {}", e);
            }
        }

        Ok(())
    }

}

/// Simple audio pipeline manager
pub struct AudioPipelineManager {
    pipeline_handle: Option<JoinHandle<Result<()>>>,
    audio_sender: Option<mpsc::UnboundedSender<AudioChunk>>,
}

impl AudioPipelineManager {
    pub fn new() -> Self {
        Self {
            pipeline_handle: None,
            audio_sender: None,
        }
    }

    /// Start the audio pipeline with device information for adaptive buffering
    pub fn start(
        &mut self,
        state: Arc<RecordingState>,
        transcription_sender: mpsc::UnboundedSender<AudioChunk>,
        target_chunk_duration_ms: u32,
        sample_rate: u32,
        recording_sender: Option<mpsc::UnboundedSender<AudioChunk>>,
        mic_device_name: String,
        mic_device_kind: super::device_detection::InputDeviceKind,
        system_device_name: String,
        system_device_kind: super::device_detection::InputDeviceKind,
    ) -> Result<()> {
        // Log device information for adaptive buffering
        info!("🎙️ Starting pipeline with device info:");
        info!("   Microphone: '{}' ({:?})", mic_device_name, mic_device_kind);
        info!("   System Audio: '{}' ({:?})", system_device_name, system_device_kind);

        // Create audio processing channel
        let (audio_sender, audio_receiver) = mpsc::unbounded_channel::<AudioChunk>();


        // Create and start pipeline with device information for adaptive mixing
        let mut pipeline = AudioPipeline::new(
            audio_receiver,
            transcription_sender,
            state.clone(),
            target_chunk_duration_ms,
            sample_rate,
            mic_device_name,
            mic_device_kind,
            system_device_name,
            system_device_kind,
        )?;
        state.set_audio_sender(audio_sender.clone());

        // CRITICAL FIX: Connect recording sender to receive pre-mixed audio
        // This ensures both mic AND system audio are captured in recordings
        pipeline.recording_sender_for_mixed = recording_sender;

        let handle = tokio::spawn(async move {
            pipeline.run().await
        });

        self.pipeline_handle = Some(handle);
        self.audio_sender = Some(audio_sender);

        info!("Audio pipeline manager started with mixed audio recording");
        Ok(())
    }

    /// Stop the audio pipeline
    pub async fn stop(&mut self) -> Result<()> {
        // Drop the sender to close the pipeline
        self.audio_sender = None;

        // Wait for pipeline to finish
        if let Some(handle) = self.pipeline_handle.take() {
            match handle.await {
                Ok(result) => result,
                Err(e) => {
                    error!("Pipeline task failed: {}", e);
                    Ok(())
                }
            }
        } else {
            Ok(())
        }
    }

    /// Force immediate flush of accumulated audio and stop pipeline
    /// PERFORMANCE CRITICAL: Eliminates 30+ second shutdown delays
    pub async fn force_flush_and_stop(&mut self) -> Result<()> {
        info!("🚀 Force flushing pipeline - processing ALL accumulated audio immediately");

        // If we have a sender, send a special flush signal first
        if let Some(sender) = &self.audio_sender {
            // Create a special flush chunk to trigger immediate processing
            let flush_chunk = AudioChunk {
                data: vec![], // Empty data signals flush
                sample_rate: 16000,
                timestamp: 0.0,
                chunk_id: u64::MAX, // Special ID to indicate flush
                device_type: super::recording_state::DeviceType::Microphone,
            };

            if let Err(e) = sender.send(flush_chunk) {
                warn!("Failed to send flush signal: {}", e);
            } else {
                info!("📤 Sent flush signal to pipeline");

                // PERFORMANCE OPTIMIZATION: Reduced wait time from 50ms to 20ms
                // Pipeline should process flush signal very quickly
                tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;

                // Send multiple flush signals to ensure the pipeline catches it
                // This aggressive approach eliminates shutdown delay issues
                for i in 0..3 {
                    let additional_flush = AudioChunk {
                        data: vec![],
                        sample_rate: 16000,
                        timestamp: 0.0,
                        chunk_id: u64::MAX - (i as u64),
                        device_type: super::recording_state::DeviceType::Microphone,
                    };
                    let _ = sender.send(additional_flush);
                }

                info!("📤 Sent additional flush signals for reliability");
                tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
            }
        }

        // Now stop normally
        self.stop().await
    }
}

impl Default for AudioPipelineManager {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_live_vad_redemption_matches_pro_policy() {
        // Live uses the established 500ms pause policy and cuts uninterrupted
        // speech at 5 s. Batch import/retranscription use 2000ms. See #679.
        assert_eq!(VAD_REDEMPTION_TIME_MS, 500);
        assert_eq!(LIVE_MAX_SEGMENT_MS, 5_000);
    }

    /// Pieces of both channels as they come: the microphone in pieces of
    /// `mic_piece` samples, the system channel in pieces of `sys_piece` that
    /// start `sys_late` samples later; sample `i` of a channel has the value `i + 1`
    fn windows_of(mic_piece: usize, sys_piece: usize, sys_late: usize, seconds: usize) -> Vec<(Vec<f32>, Vec<f32>)> {
        let mut ring = AudioMixerRingBuffer::new(48_000);
        let (mut mic_at, mut sys_at, mut windows) = (0usize, 0usize, Vec::new());
        for now in 1..=seconds * 48_000 {
            if now % mic_piece == 0 {
                ring.add_samples(DeviceType::Microphone, (mic_at..mic_at + mic_piece).map(|i| (i + 1) as f32).collect());
                mic_at += mic_piece;
            }
            if now > sys_late && (now - sys_late) % sys_piece == 0 {
                ring.add_samples(DeviceType::System, (sys_at..sys_at + sys_piece).map(|i| (i + 1) as f32).collect());
                sys_at += sys_piece;
            }
            while let Some(window) = ring.extract_window() {
                windows.push(window);
            }
        }
        windows
    }

    #[test]
    fn two_live_channels_are_paired_without_silence_put_into_either() {
        // Pieces of different sizes: at any instant one channel is a little ahead
        for (mic_piece, sys_piece) in [(512, 1024), (480, 1024), (1024, 441), (512, 512)] {
            let windows = windows_of(mic_piece, sys_piece, 7, 30);
            assert!(windows.len() >= 48, "{} windows", windows.len());
            let mic: Vec<f32> = windows.iter().flat_map(|w| w.0.iter().copied()).collect();
            let sys: Vec<f32> = windows.iter().flat_map(|w| w.1.iter().copied()).collect();
            assert!(mic.iter().enumerate().all(|(i, &x)| x == (i + 1) as f32), "the microphone is whole");
            assert!(sys.iter().enumerate().all(|(i, &x)| x == (i + 1) as f32), "the system channel is whole");
        }
    }

    #[test]
    fn a_channel_that_starts_late_is_placed_where_it_arrived() {
        // The system channel starts a second after the microphone
        let windows = windows_of(512, 1024, 48_000, 5);
        let sys: Vec<f32> = windows.iter().flat_map(|w| w.1.iter().copied()).collect();
        let first = sys.iter().position(|&x| x != 0.0).unwrap();
        assert!((46_900..=48_100).contains(&first), "its first sample is at {first}");
        // From there on it is whole
        assert!(sys[first..].iter().enumerate().all(|(i, &x)| x == (i + 1) as f32));
        let mic: Vec<f32> = windows.iter().flat_map(|w| w.0.iter().copied()).collect();
        assert!(mic.iter().enumerate().all(|(i, &x)| x == (i + 1) as f32));
    }

    #[test]
    fn a_channel_that_is_absent_or_stops_is_silence() {
        let mut ring = AudioMixerRingBuffer::new(48_000);
        // Only the microphone: no waiting for a channel that never came
        ring.add_samples(DeviceType::Microphone, vec![0.5; 28_800]);
        assert_eq!(ring.extract_window(), Some((vec![0.5; 28_800], vec![0.0; 28_800])));
        // The system channel comes, then stops: it is waited for until it
        // is two windows behind
        ring.add_samples(DeviceType::System, vec![0.25; 1_000]);
        ring.add_samples(DeviceType::Microphone, vec![0.5; 28_800]);
        assert_eq!(ring.extract_window(), None);
        ring.add_samples(DeviceType::Microphone, vec![0.5; 28_800]);
        assert_eq!(ring.extract_window(), None);
        ring.add_samples(DeviceType::Microphone, vec![0.5; 1_000]);
        let (mic, sys) = ring.extract_window().unwrap();
        assert_eq!(mic, vec![0.5; 28_800]);
        assert_eq!(sys[..1_000], [0.25; 1_000]);
        assert_eq!(sys[1_000..], [0.0; 27_800]);
        assert_eq!(ring.extract_window(), Some((vec![0.5; 28_800], vec![0.0; 28_800])));
        assert_eq!(ring.extract_window(), None);
        // Stopped, it is not waited for any more
        ring.add_samples(DeviceType::Microphone, vec![0.5; 27_800]);
        assert_eq!(ring.extract_window(), Some((vec![0.5; 28_800], vec![0.0; 28_800])));
        // When it comes again, it is placed where it arrived
        ring.add_samples(DeviceType::Microphone, vec![0.75; 2_000]);
        ring.add_samples(DeviceType::System, vec![0.25; 500]);
        ring.add_samples(DeviceType::Microphone, vec![0.75; 26_800]);
        ring.add_samples(DeviceType::System, vec![0.25; 26_800]);
        let (mic, sys) = ring.extract_window().unwrap();
        assert_eq!(mic, vec![0.75; 28_800]);
        assert_eq!(sys[..1_500], [0.0; 1_500]);
        assert_eq!(sys[1_500..], [0.25; 27_300]);
    }

    #[test]
    fn silence_goes_in_only_after_a_quiet_and_when_the_timeline_is_behind() {
        let rate = 48_000.0;
        // Something comes, or came a moment ago: nothing
        assert_eq!(silence_upto(0, 10.0, 0.2, rate), None);
        assert_eq!(silence_upto(0, 10.0, 1.4, rate), None);
        // Quiet, but the timeline keeps up with the clock
        assert_eq!(silence_upto(9_600_000 / 20 * 19, 10.0, 2.0, rate), None);
        // Quiet and 4 s behind: up to half a second behind the clock
        assert_eq!(silence_upto(288_000, 10.0, 2.0, rate), Some(456_000));
        // A clock before the timeline began counts as nothing
        assert_eq!(silence_upto(0, -1.0, 5.0, rate), None);
    }

    #[test]
    fn silence_put_in_fills_both_channels_and_a_channel_that_comes_again_follows_it() {
        let mut ring = AudioMixerRingBuffer::new(48_000);
        // Only the computer's sound, then nothing
        ring.add_samples(DeviceType::System, vec![0.25; 28_800]);
        assert_eq!(ring.extract_window(), Some((vec![0.0; 28_800], vec![0.25; 28_800])));
        ring.add_samples(DeviceType::System, vec![0.25; 1_000]);
        // Two and a half windows of silence, one window at a time
        let upto = ring.timeline() + 72_000;
        let mut windows = Vec::new();
        while ring.timeline() < upto {
            ring.put_silence(upto);
            while let Some(w) = ring.extract_window() {
                windows.push(w);
            }
        }
        assert_eq!(ring.timeline(), upto);
        assert_eq!(windows.len(), 2);
        let (mic, sys) = &windows[0];
        assert_eq!(mic, &vec![0.0; 28_800]);
        assert_eq!(sys[..1_000], [0.25; 1_000]);
        assert!(sys[1_000..].iter().all(|&x| x == 0.0));
        // The sound comes again: it follows the silence, nothing is lost
        ring.add_samples(DeviceType::System, vec![0.5; 28_800]);
        let mut sys: Vec<f32> = Vec::new();
        while let Some((_, s)) = ring.extract_window() {
            sys.extend(s);
        }
        let (_, rest) = ring.take_rest();
        sys.extend(rest);
        assert_eq!(sys.iter().filter(|&&x| x == 0.5).count(), 28_800);
        assert!(sys[..sys.len() - 28_800].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_microphone_is_heard_in_the_recording_only_while_its_gate_is_open() {
        use crate::audio::devices::{AudioDevice, DeviceType as Direction};
        use crate::audio::microphone_keeper::Gate;
        let state = RecordingState::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        state.set_audio_sender(tx);
        state.start_recording().unwrap();
        let gate = Arc::new(Gate::default());
        let device = Arc::new(AudioDevice::new("Desk".into(), Direction::Input));
        let capture = AudioCapture::new(device, state.clone(), 48000, 1, DeviceType::Microphone, None, Some(gate.clone()));
        capture.process_audio_data(&[0.1; 480]);
        assert!(rx.try_recv().is_err());
        gate.open();
        capture.process_audio_data(&[0.1; 480]);
        assert!(rx.try_recv().is_ok());
        gate.shut();
        capture.process_audio_data(&[0.1; 480]);
        assert!(rx.try_recv().is_err());
        // However often its stream fails, the recording goes on
        for _ in 0..20 {
            capture.handle_stream_error(cpal::StreamError::DeviceNotAvailable);
        }
        assert!(state.is_recording());
        assert_eq!(state.get_error_count(), 0);
    }

    #[test]
    fn a_piece_that_is_late_does_not_break_its_channel() {
        // The system channel hangs for 0.9 s, then gives all it held at once
        let mut ring = AudioMixerRingBuffer::new(48_000);
        let (mut mic, mut sys) = (Vec::new(), Vec::new());
        let (mut mic_at, mut sys_at) = (0usize, 0usize);
        for now in (480..=10 * 48_000).step_by(480) {
            ring.add_samples(DeviceType::Microphone, (mic_at..now).map(|i| (i + 1) as f32).collect());
            mic_at = now;
            if !(96_000..139_200).contains(&now) {
                ring.add_samples(DeviceType::System, (sys_at..now).map(|i| (i + 1) as f32).collect());
                sys_at = now;
            }
            while let Some((mic_window, sys_window)) = ring.extract_window() {
                mic.extend(mic_window);
                sys.extend(sys_window);
            }
        }
        assert!(mic.len() >= 9 * 48_000);
        assert!(mic.iter().enumerate().all(|(i, &x)| x == (i + 1) as f32));
        assert!(sys.iter().enumerate().all(|(i, &x)| x == (i + 1) as f32));
    }

    #[test]
    fn what_is_left_at_the_end_is_given_whole_with_the_shorter_channel_filled() {
        let mut ring = AudioMixerRingBuffer::new(48_000);
        ring.add_samples(DeviceType::System, vec![0.25; 200]);
        ring.add_samples(DeviceType::Microphone, vec![0.5; 300]);
        assert!(!ring.can_mix());
        let (mic, sys) = ring.take_rest();
        assert_eq!(mic, vec![0.5; 300]);
        assert_eq!(sys[..200], [0.25; 200]);
        assert_eq!(sys[200..], [0.0; 100]);
        assert_eq!(ring.take_rest(), (Vec::new(), Vec::new()));
    }

    #[test]
    fn samples_that_are_not_numbers_go_into_the_mix_as_silence() {
        let mut mixer = ProfessionalAudioMixer::new(48_000);
        let mut mic = vec![0.25, f32::NAN, 0.5, f32::INFINITY];
        let mut sys = vec![0.25, 0.25, f32::NEG_INFINITY, 0.25];
        make_whole(&mut mic, from(&DeviceType::Microphone));
        make_whole(&mut sys, from(&DeviceType::System));
        assert_eq!(mixer.mix_window(&mic, &sys), [0.5, 0.25, 0.5, 0.25]);
        // Sound that is whole is left as it is
        let mut whole = vec![0.9, -0.9, 0.0];
        make_whole(&mut whole, 0);
        assert_eq!(whole, [0.9, -0.9, 0.0]);
    }

    #[test]
    fn a_sample_that_is_not_a_number_does_not_stay_in_the_filter() {
        // What happened before: the filter gave nothing but such samples from there on
        let mut filter = HighPassFilter::new(48_000, 80.0);
        let spoiled = filter.process(&[0.1, f32::NAN, 0.1, 0.1]);
        assert!(spoiled[3].is_nan());
        // Made whole first, the sound goes on
        let mut filter = HighPassFilter::new(48_000, 80.0);
        let mut sound = vec![0.1, f32::NAN, 0.1, 0.1];
        make_whole(&mut sound, 0);
        assert!(filter.process(&sound).iter().all(|s| s.is_finite()));
    }
}
