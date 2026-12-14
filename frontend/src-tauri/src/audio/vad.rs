use anyhow::{anyhow, Result};
use silero_rs::{VadConfig, VadSession, VadTransition};
use log::{debug, info, warn};
use std::collections::VecDeque;
use std::time::Duration;

/// Silero VAD only operates at 16kHz; input is resampled to this rate, and every
/// sample count and timestamp inside this module is expressed in it.
const VAD_SAMPLE_RATE: u32 = 16000;

/// Represents a complete speech segment detected by VAD
#[derive(Debug, Clone)]
pub struct SpeechSegment {
    pub samples: Vec<f32>,
    pub start_timestamp_ms: f64,
    pub end_timestamp_ms: f64,
    pub confidence: f32,
}

/// Processes audio in 30ms chunks but returns complete speech segments
pub struct ContinuousVadProcessor {
    session: VadSession,
    chunk_size: usize,
    sample_rate: u32,
    buffer: Vec<f32>,
    speech_segments: VecDeque<SpeechSegment>,
    current_speech: Vec<f32>,
    in_speech: bool,
    processed_samples: usize,
    speech_start_sample: usize,
    // State tracking for smart logging
    last_logged_state: bool,
    /// Size of the speech buffer at which «buffer is large» is said next: once
    /// past ~62 s of speech and then once a minute, not for every chunk (a
    /// long stretch used to write it thousands of times a minute)
    next_large_warning: usize,
    /// Longest piece handed on while a person is still talking (samples at
    /// 16 kHz); None = only at a pause, as the batch paths want it
    max_segment_samples: Option<usize>,
    /// Samples at the start of the current utterance already handed on as
    /// pieces of a long stretch (see `cut_long_speech`)
    delivered_in_speech: usize,
}

/// Samples of accumulated speech (16 kHz) past which the buffer counts as large: ~62 s
const LARGE_SPEECH: usize = 1_000_000;
/// After that, the warning again every further minute of speech
const LARGE_SPEECH_STEP: usize = 60 * VAD_SAMPLE_RATE as usize;

/// While recording, the longest piece of speech handed on before the person
/// pauses. The live path cuts at a 500 ms pause; someone who talks for a
/// minute or two without one used to leave the live text standing still all
/// that time and then arrive as one block. The live text is a draft: after
/// the recording, speaker recognition hears the whole recording again and
/// replaces every line (`speakers::commands`), so short pieces cost nothing
/// in the transcript. Measured on a recorded meeting: the longest wait for
/// text 6 s at 5 s (28 s at 25 s); the draft's own mistakes +5 points and
/// 1.7 times the recognition work on such stretches.
pub const LIVE_MAX_SEGMENT_MS: u32 = 5_000;
/// A long stretch is cut no earlier than 3/5 of the longest piece into it
/// (3 s of 5), so the quietest moment is looked for in its last 2/5 and the
/// pieces do not get much shorter than the longest one
const CUT_SEARCH_FROM: (usize, usize) = (3, 5);
/// Loudness is compared over windows of 100 ms, moved 10 ms at a time
const CUT_WINDOW: usize = VAD_SAMPLE_RATE as usize / 10;
const CUT_STEP: usize = VAD_SAMPLE_RATE as usize / 100;

/// Where to end a piece of `piece.len()` samples of continuous speech: in the
/// middle of its quietest 100 ms window (the gap between two words) at or
/// after `from`. The earliest of equally quiet windows wins.
fn quietest_cut(piece: &[f32], from: usize) -> usize {
    if piece.len() < CUT_WINDOW || from + CUT_WINDOW > piece.len() {
        return piece.len();
    }
    let mut best = (f32::MAX, piece.len());
    let mut at = from;
    while at + CUT_WINDOW <= piece.len() {
        let energy: f32 = piece[at..at + CUT_WINDOW].iter().map(|s| s * s).sum();
        if energy < best.0 {
            best = (energy, at + CUT_WINDOW / 2);
        }
        at += CUT_STEP;
    }
    best.1
}

impl ContinuousVadProcessor {
    pub fn new(input_sample_rate: u32, redemption_time_ms: u32) -> Result<Self> {
        crate::ensure_onnx_runtime_available()?;

        // Use STRICT settings to prevent silence from reaching Whisper
        let mut config = VadConfig::default();
        config.sample_rate = VAD_SAMPLE_RATE as usize;

        // CONTINUOUS SPEECH FIX: Tuned for capturing complete 5+ second utterances
        // Previous: 0.55/0.40 with 400ms redemption was fragmenting speech into 40ms segments
        // New: More lenient thresholds + longer redemption for continuous speech
        config.positive_speech_threshold = 0.50;  // Silero default - good for continuous speech
        config.negative_speech_threshold = 0.35;  // Silero default - allows natural pauses

        // Use the caller's redemption time without additional capping. The batch
        // paths (`import.rs`, `retranscription.rs`) pass 2000ms to bridge natural
        // pauses; the live path (`pipeline.rs`) passes 500ms to reduce pause-induced
        // latency. A qualifying silence still ends an utterance; the live path
        // also cuts uninterrupted speech into pieces (`with_max_segment_ms`).
        config.redemption_time = Duration::from_millis(redemption_time_ms as u64);
        config.pre_speech_pad = Duration::from_millis(300);   // Pre-speech padding for context
        config.post_speech_pad = Duration::from_millis(400);  // Increased: more context at end

        // CRITICAL FIX: Increased min_speech_time to prevent tiny 40ms fragments
        // Previous: 100ms allowed too-short segments that Whisper rejects
        // New: 250ms ensures segments are substantial enough for Whisper (>100ms requirement)
        config.min_speech_time = Duration::from_millis(250);  // Prevent tiny fragments

        debug!("Creating VAD session with: sample_rate={}Hz, redemption={}ms, min_speech={}ms, input_rate={}Hz",
               VAD_SAMPLE_RATE, redemption_time_ms, 250, input_sample_rate);

        let session = VadSession::new(config)
            .map_err(|e| anyhow!("Failed to create VAD session: {:?}", e))?;

        // VAD uses 30ms chunks at 16kHz (480 samples)
        let vad_chunk_size = (VAD_SAMPLE_RATE as f32 * 0.03) as usize; // 480 samples

        info!("VAD processor created: input={}Hz, vad={}Hz, chunk_size={} samples",
              input_sample_rate, VAD_SAMPLE_RATE, vad_chunk_size);

        Ok(Self {
            session,
            chunk_size: vad_chunk_size,
            sample_rate: input_sample_rate, // Store input rate for resampling ratio in resample_to_16k()
            buffer: Vec::with_capacity(vad_chunk_size * 2),
            speech_segments: VecDeque::new(),
            current_speech: Vec::new(),
            in_speech: false,
            processed_samples: 0,
            speech_start_sample: 0,
            // Initialize state tracking
            last_logged_state: false,
            next_large_warning: LARGE_SPEECH,
            max_segment_samples: None,
            delivered_in_speech: 0,
        })
    }

    /// Hands speech on in pieces of at most `max_ms` even when the person
    /// does not pause (the live path; see `LIVE_MAX_SEGMENT_MS`). Each piece
    /// ends at the quietest moment of its last 2/5; the pieces follow one
    /// another without a gap or an overlap, and the rest of the utterance
    /// comes at the pause as before.
    pub fn with_max_segment_ms(mut self, max_ms: u32) -> Self {
        self.max_segment_samples = Some(max_ms as usize * VAD_SAMPLE_RATE as usize / 1000);
        self
    }

    /// When the speech not yet handed on reaches the longest piece, the piece
    /// up to its quietest moment is queued and counted as handed on
    fn cut_long_speech(&mut self, max: usize) {
        let speech = self.session.get_current_speech();
        if speech.len() < self.delivered_in_speech + max {
            return;
        }
        let piece = &speech[self.delivered_in_speech..self.delivered_in_speech + max];
        let cut = quietest_cut(piece, max * CUT_SEARCH_FROM.0 / CUT_SEARCH_FROM.1);
        let samples = piece[..cut].to_vec();
        let start = self.speech_start_sample + self.delivered_in_speech;
        let segment = SpeechSegment {
            samples,
            start_timestamp_ms: start as f64 * 1000.0 / VAD_SAMPLE_RATE as f64,
            end_timestamp_ms: (start + cut) as f64 * 1000.0 / VAD_SAMPLE_RATE as f64,
            confidence: 0.9,
        };
        info!(
            "VAD: long speech cut without a pause: piece {:.1}s at {:.1}s",
            cut as f64 / VAD_SAMPLE_RATE as f64,
            segment.end_timestamp_ms / 1000.0
        );
        self.speech_segments.push_back(segment);
        self.delivered_in_speech += cut;
    }

    /// Process incoming audio samples and return any complete speech segments
    /// Handles resampling from input sample rate to 16kHz for VAD processing
    pub fn process_audio(&mut self, samples: &[f32]) -> Result<Vec<SpeechSegment>> {
        // Resample to 16kHz if needed
        let resampled_audio = if self.sample_rate == 16000 {
            samples.to_vec()
        } else {
            self.resample_to_16k(samples)?
        };

        self.buffer.extend_from_slice(&resampled_audio);
        let mut completed_segments = Vec::new();

        // Process complete 30ms chunks (480 samples at 16kHz)
        while self.buffer.len() >= self.chunk_size {
            let chunk: Vec<f32> = self.buffer.drain(..self.chunk_size).collect();
            self.process_chunk(&chunk)?;

            // Extract any completed speech segments
            while let Some(segment) = self.speech_segments.pop_front() {
                completed_segments.push(segment);
            }
        }

        Ok(completed_segments)
    }

    /// Improved resampling from input sample rate to 16kHz with anti-aliasing
    /// Uses linear interpolation and basic low-pass filtering for better quality
    fn resample_to_16k(&self, samples: &[f32]) -> Result<Vec<f32>> {
        if self.sample_rate == 16000 {
            return Ok(samples.to_vec());
        }

        // Calculate downsampling ratio
        let ratio = self.sample_rate as f64 / 16000.0;
        let output_len = (samples.len() as f64 / ratio) as usize;
        let mut resampled = Vec::with_capacity(output_len);

        // Apply simple low-pass filter before downsampling to reduce aliasing
        let cutoff_freq = 0.4; // Normalized frequency (0.4 * Nyquist)
        let mut filtered_samples = Vec::with_capacity(samples.len());
        
        // Simple moving average filter (basic low-pass)
        let filter_size = (self.sample_rate as f64 / (cutoff_freq * self.sample_rate as f64)) as usize;
        let filter_size = std::cmp::max(1, std::cmp::min(filter_size, 5)); // Limit filter size
        
        for i in 0..samples.len() {
            let start = if i >= filter_size { i - filter_size } else { 0 };
            let end = std::cmp::min(i + filter_size + 1, samples.len());
            let sum: f32 = samples[start..end].iter().sum();
            filtered_samples.push(sum / (end - start) as f32);
        }

        // Linear interpolation downsampling
        for i in 0..output_len {
            let source_pos = i as f64 * ratio;
            let source_index = source_pos as usize;
            let fraction = source_pos - source_index as f64;
            
            if source_index + 1 < filtered_samples.len() {
                // Linear interpolation
                let sample1 = filtered_samples[source_index];
                let sample2 = filtered_samples[source_index + 1];
                let interpolated = sample1 + (sample2 - sample1) * fraction as f32;
                resampled.push(interpolated);
            } else if source_index < filtered_samples.len() {
                resampled.push(filtered_samples[source_index]);
            }
        }

        debug!("Resampled from {} samples ({}Hz) to {} samples (16kHz) with anti-aliasing",
               samples.len(), self.sample_rate, resampled.len());

        Ok(resampled)
    }

    /// Flush any remaining audio and return final speech segments
    pub fn flush(&mut self) -> Result<Vec<SpeechSegment>> {
        debug!("VAD flush: in_speech={}, current_speech_len={}, buffer_len={}, speech_segments_queued={}",
              self.in_speech, self.current_speech.len(), self.buffer.len(), self.speech_segments.len());

        let mut completed_segments = Vec::new();
        // Preserve the real post-resampling endpoint before padding the final VAD frame.
        let real_end_sample = self.processed_samples + self.buffer.len();

        // Process any remaining buffered audio
        if !self.buffer.is_empty() {
            let remaining = self.buffer.clone();
            self.buffer.clear();

            // Pad to chunk size if needed
            let mut padded_chunk = remaining;
            if padded_chunk.len() < self.chunk_size {
                padded_chunk.resize(self.chunk_size, 0.0);
            }

            self.process_chunk(&padded_chunk)?;
        }

        // Force end any ongoing speech
        if self.in_speech && !self.current_speech.is_empty() {
            let real_sample_count = real_end_sample
                .checked_sub(self.speech_start_sample)
                .filter(|count| *count > 0)
                .ok_or_else(|| {
                    anyhow!(
                        "VAD flush invariant violated: active speech interval [{}, {}) is empty or reversed",
                        self.speech_start_sample,
                        real_end_sample
                    )
                })?;
            let active_speech = self.session.get_current_speech();
            if active_speech.len() < real_sample_count {
                return Err(anyhow!(
                    "VAD flush invariant violated: Silero active speech buffer has {} samples, but [{}, {}) requires {}",
                    active_speech.len(),
                    self.speech_start_sample,
                    real_end_sample,
                    real_sample_count
                ));
            }
            // Pieces of a long stretch already handed on are not sent again
            let delivered = std::mem::take(&mut self.delivered_in_speech);
            if delivered < real_sample_count {
                let samples = active_speech[delivered..real_sample_count].to_vec();
                let start_ms = ((self.speech_start_sample + delivered) as f64
                    / VAD_SAMPLE_RATE as f64)
                    * 1000.0;
                let end_ms = (real_end_sample as f64 / VAD_SAMPLE_RATE as f64) * 1000.0;

                debug!("VAD flush: Force-ending speech - start={}ms, end={}ms, duration={}ms, samples={}",
                      start_ms, end_ms, end_ms - start_ms, samples.len());

                let segment = SpeechSegment {
                    samples,
                    start_timestamp_ms: start_ms,
                    end_timestamp_ms: end_ms,
                    confidence: 0.8, // Estimated confidence for forced end
                };

                self.speech_segments.push_back(segment);
            }
            self.current_speech.clear();
            self.in_speech = false;
        }

        // Extract all remaining segments
        while let Some(segment) = self.speech_segments.pop_front() {
            completed_segments.push(segment);
        }

        Ok(completed_segments)
    }

    fn process_chunk(&mut self, chunk: &[f32]) -> Result<()> {
        // Track accumulated speech buffer size to detect memory issues: the
        // part not yet handed on as pieces of a long stretch
        let current_speech_size = self.current_speech.len().saturating_sub(self.delivered_in_speech);
        if current_speech_size <= LARGE_SPEECH {
            self.next_large_warning = LARGE_SPEECH;
        } else if current_speech_size > self.next_large_warning {
            // More than ~62 seconds of accumulated speech at 16kHz
            warn!("VAD: Accumulated speech buffer is large: {} samples ({:.1}s) - possible memory issue",
                  current_speech_size, current_speech_size as f64 / 16000.0);
            self.next_large_warning = current_speech_size + LARGE_SPEECH_STEP;
        }

        let transitions = self.session.process(chunk)
            .map_err(|e| anyhow!("VAD processing failed: {}", e))?;

        // Log transitions for debugging
        if !transitions.is_empty() {
            debug!("VAD transitions at sample {}: {} transitions", self.processed_samples, transitions.len());
        }

        // Handle VAD transitions
        for transition in transitions {
            match transition {
                VadTransition::SpeechStart { timestamp_ms } => {
                    // Only log if state changed
                    if !self.last_logged_state {
                        debug!("VAD: Speech started at {}ms", timestamp_ms);
                        self.last_logged_state = true;
                    }
                    self.in_speech = true;
                    // `timestamp_ms` is ALREADY session-absolute: silero computes it as
                    // `processed_duration() - pre_speech_pad`, where `processed_duration()`
                    // is every sample the network has seen this session. Adding our own
                    // session-absolute `processed_samples` to it double-counted the
                    // position, producing a start timestamp of roughly 2x the true one.
                    //
                    // The only reader is the end-of-recording flush below, so the bug
                    // surfaced once per recording, on the final segment — which landed at
                    // ~2x the file duration and sorted to the end of the transcript.
                    self.speech_start_sample = timestamp_ms * VAD_SAMPLE_RATE as usize / 1000;
                    self.current_speech.clear();
                    self.delivered_in_speech = 0;
                }
                VadTransition::SpeechEnd { start_timestamp_ms, end_timestamp_ms, samples } => {
                    // Only log if we were previously in speech state
                    if self.last_logged_state {
                        debug!("VAD: Speech ended at {}ms (duration: {}ms)", end_timestamp_ms, end_timestamp_ms - start_timestamp_ms);
                        self.last_logged_state = false;
                    }
                    self.in_speech = false;

                    // Use samples from VAD transition if available, otherwise use accumulated samples
                    let mut speech_samples = if !samples.is_empty() {
                        samples
                    } else {
                        self.current_speech.clone()
                    };
                    // After pieces of a long stretch only the rest is left;
                    // the transition's samples start where the utterance did
                    let delivered = std::mem::take(&mut self.delivered_in_speech);
                    let mut start_ms = start_timestamp_ms as f64;
                    if delivered > 0 {
                        speech_samples = speech_samples.get(delivered..).map(<[f32]>::to_vec).unwrap_or_default();
                        start_ms += delivered as f64 * 1000.0 / VAD_SAMPLE_RATE as f64;
                    }

                    if !speech_samples.is_empty() {
                        let segment = SpeechSegment {
                            samples: speech_samples,
                            start_timestamp_ms: start_ms,
                            end_timestamp_ms: end_timestamp_ms as f64,
                            confidence: 0.9, // VAD confidence
                        };

                        info!("VAD: Completed speech segment: {:.1}ms duration, {} samples",
                              segment.end_timestamp_ms - segment.start_timestamp_ms, segment.samples.len());

                        self.speech_segments.push_back(segment);
                    }

                    self.current_speech.clear();
                }
            }
        }

        // Accumulate speech if we're currently in a speech state
        if self.in_speech {
            self.current_speech.extend_from_slice(chunk);
            if let Some(max) = self.max_segment_samples {
                self.cut_long_speech(max);
            }
        }

        self.processed_samples += chunk.len();
        Ok(())
    }
}

/// Legacy function for backward compatibility - now uses the optimized approach
pub fn extract_speech_16k(samples_mono_16k: &[f32]) -> Result<Vec<f32>> {
    let mut processor = ContinuousVadProcessor::new(16000, 400)?;

    // Process all audio
    let mut all_segments = processor.process_audio(samples_mono_16k)?;
    let final_segments = processor.flush()?;
    all_segments.extend(final_segments);

    // Concatenate all speech segments
    let mut result = Vec::new();
    let num_segments = all_segments.len();
    for segment in &all_segments {
        result.extend_from_slice(&segment.samples);
    }

    // Apply balanced energy filtering for very short segments
    if result.len() < 1600 { // Less than 100ms at 16kHz
        let input_energy: f32 = samples_mono_16k.iter().map(|&x| x * x).sum::<f32>() / samples_mono_16k.len() as f32;
        let rms = input_energy.sqrt();
        let peak = samples_mono_16k.iter().map(|&x| x.abs()).fold(0.0f32, f32::max);

        // BALANCED FIX: Lowered thresholds to preserve quiet speech while still filtering silence
        // Previous aggressive values (0.08/0.15) were discarding valid quiet speech
        // New values (0.03/0.08) are more balanced - catch quiet speech, reject pure silence
        if rms < 0.2 || peak < 0.20 {
            info!("-----VAD detected silence/noise (RMS: {:.6}, Peak: {:.6}), skipping to prevent hallucinations-----", rms, peak);
            return Ok(Vec::new());
        } else {
            info!("VAD detected speech with sufficient energy (RMS: {:.6}, Peak: {:.6})", rms, peak);
            return Ok(samples_mono_16k.to_vec());
        }
    }

    debug!("VAD: Processed {} samples, extracted {} speech samples from {} segments",
           samples_mono_16k.len(), result.len(), num_segments);

    Ok(result)
}

/// Simple convenience function to get speech chunks from audio
/// Uses the optimized ContinuousVadProcessor with configurable redemption time
pub fn get_speech_chunks(samples_mono_16k: &[f32], redemption_time_ms: u32) -> Result<Vec<SpeechSegment>> {
    get_speech_chunks_with_progress(samples_mono_16k, redemption_time_ms, |_, _| true)
}

/// Get speech chunks with progress callback and cancellation support
/// The callback receives (progress_percent, segments_found) and returns false to cancel
pub fn get_speech_chunks_with_progress<F>(
    samples_mono_16k: &[f32],
    redemption_time_ms: u32,
    mut progress_callback: F,
) -> Result<Vec<SpeechSegment>>
where
    F: FnMut(u32, usize) -> bool,
{
    let mut processor = ContinuousVadProcessor::new(16000, redemption_time_ms)?;

    let total_samples = samples_mono_16k.len();

    // For large files (>1 minute at 16kHz = 960,000 samples), process in chunks with progress logging
    const LARGE_FILE_THRESHOLD: usize = 960_000;
    const CHUNK_SIZE: usize = 160_000; // 10 seconds at 16kHz

    let mut all_segments = Vec::new();

    if total_samples > LARGE_FILE_THRESHOLD {
        info!("VAD: Processing large file ({} samples = {:.1}s), will log progress...",
              total_samples, total_samples as f64 / 16000.0);

        let mut processed = 0;
        let mut last_progress = 0u32;
        let mut chunk_count = 0;
        let total_chunks = (total_samples + CHUNK_SIZE - 1) / CHUNK_SIZE;

        for chunk in samples_mono_16k.chunks(CHUNK_SIZE) {
            chunk_count += 1;

            let start_time = std::time::Instant::now();
            let segments = processor.process_audio(chunk)?;
            let elapsed = start_time.elapsed();

            // Debug log for chunk processing details
            debug!("VAD: Chunk {}/{} processed in {:?}, found {} segments",
                  chunk_count, total_chunks, elapsed, segments.len());

            // Warn if chunk processing took too long (>1 second)
            if elapsed.as_secs() > 1 {
                warn!("VAD: Chunk {} took {:?} - possible performance issue", chunk_count, elapsed);
            }

            all_segments.extend(segments);

            processed += chunk.len();
            let progress = ((processed * 100) / total_samples) as u32;

            // Call progress callback every 5%
            if progress >= last_progress + 5 {
                debug!("VAD: Progress {}% ({} segments found so far)", progress, all_segments.len());

                // Check for cancellation
                if !progress_callback(progress, all_segments.len()) {
                    info!("VAD: Cancelled by callback at {}%", progress);
                    return Err(anyhow!("VAD processing cancelled"));
                }

                last_progress = progress;
            }
        }

        let final_segments = processor.flush()?;
        all_segments.extend(final_segments);

        info!("VAD: Complete! Found {} speech segments", all_segments.len());
    } else {
        // Small file - process all at once
        all_segments = processor.process_audio(samples_mono_16k)?;
        let final_segments = processor.flush()?;
        all_segments.extend(final_segments);
    }

    Ok(all_segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generate synthetic speech-like audio with alternating speech/silence
    fn generate_test_audio_with_speech(duration_seconds: f32, sample_rate: u32) -> Vec<f32> {
        let total_samples = (duration_seconds * sample_rate as f32) as usize;
        let mut samples = vec![0.0f32; total_samples];

        // Create speech-like patterns: bursts of sine waves with varying amplitude
        // Speech every 10 seconds for 5 seconds
        let speech_interval = 10.0; // seconds between speech starts
        let speech_duration = 5.0;  // seconds of speech

        for i in 0..total_samples {
            let time = i as f32 / sample_rate as f32;
            let cycle_time = time % speech_interval;

            // Speech occurs in the first `speech_duration` seconds of each cycle
            if cycle_time < speech_duration {
                // Generate speech-like signal: multiple frequencies with amplitude modulation
                let freq1 = 200.0 + (time * 50.0).sin() * 100.0; // Varying fundamental
                let freq2 = freq1 * 2.0; // Harmonic
                let freq3 = freq1 * 3.0; // Another harmonic

                let amplitude = 0.3 + 0.1 * (time * 5.0).sin(); // Amplitude modulation
                samples[i] = amplitude * (
                    0.5 * (2.0 * std::f32::consts::PI * freq1 * time).sin() +
                    0.3 * (2.0 * std::f32::consts::PI * freq2 * time).sin() +
                    0.2 * (2.0 * std::f32::consts::PI * freq3 * time).sin()
                );
            }
            // else: silence (already 0.0)
        }

        samples
    }

    #[test]
    fn test_vad_chunked_vs_single_processing() {
        // Generate 60 seconds of audio with speech patterns at 16kHz
        let audio = generate_test_audio_with_speech(60.0, 16000);
        println!("Generated {} samples ({:.1}s)", audio.len(), audio.len() as f32 / 16000.0);

        // Process all at once (like small files)
        let segments_single = get_speech_chunks(&audio, 2000).expect("Single processing failed");
        println!("Single processing found {} segments", segments_single.len());

        // Process in chunks (like large files)
        let segments_chunked = get_speech_chunks_with_progress(&audio, 2000, |progress, segments| {
            println!("Chunked progress: {}%, {} segments", progress, segments);
            true // Don't cancel
        }).expect("Chunked processing failed");
        println!("Chunked processing found {} segments", segments_chunked.len());

        // Both should find the same number of segments (approximately)
        // Allow some variance due to chunk boundary effects
        let diff = (segments_single.len() as i32 - segments_chunked.len() as i32).abs();
        assert!(diff <= 1,
            "Chunked and single processing found different segment counts: {} vs {} (diff: {})",
            segments_single.len(), segments_chunked.len(), diff);
    }

    #[test]
    fn test_vad_large_file_progress() {
        // Generate 120 seconds (2 minutes) of audio - triggers large file threshold
        let audio = generate_test_audio_with_speech(120.0, 16000);
        let total_samples = audio.len();
        println!("Generated {} samples ({:.1}s)", total_samples, total_samples as f32 / 16000.0);

        // This should trigger the large file path (>960,000 samples)
        assert!(total_samples > 960_000, "Audio should be large enough to trigger chunked processing");

        let mut progress_updates = Vec::new();
        let segments = get_speech_chunks_with_progress(&audio, 2000, |progress, segments| {
            progress_updates.push((progress, segments));
            true // Don't cancel
        }).expect("Processing failed");

        println!("Found {} segments with {} progress updates", segments.len(), progress_updates.len());

        // The synthetic signal is not real speech, so Silero may merge it into
        // one long segment. This test is specifically for the large-file path:
        // it must still emit speech and report monotonic progress through 100%.
        assert!(!segments.is_empty(), "Expected at least one speech segment");
        assert!(
            segments.iter().all(|segment| !segment.samples.is_empty()
                && segment.end_timestamp_ms > segment.start_timestamp_ms),
            "Expected all speech segments to contain audio with positive duration"
        );

        // Should have received progress updates
        assert!(!progress_updates.is_empty(), "Expected progress updates for large file");
        assert_eq!(
            progress_updates.last().map(|(progress, _)| *progress),
            Some(100),
            "Expected progress to reach 100%"
        );
        assert!(
            progress_updates
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0),
            "Expected progress updates to increase monotonically: {:?}",
            progress_updates
        );
    }

    #[test]
    fn test_vad_cancellation() {
        let audio = generate_test_audio_with_speech(120.0, 16000);

        // Cancel at 50%
        let result = get_speech_chunks_with_progress(&audio, 2000, |progress, _| {
            progress < 50 // Cancel when reaching 50%
        });

        // Should return error due to cancellation
        assert!(result.is_err(), "Expected cancellation error");
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("cancelled"), "Error should mention cancellation: {}", err_msg);
    }

    #[test]
    fn test_vad_continuous_processor_state_across_chunks() {
        // Test that VAD state is correctly maintained across chunk boundaries
        let mut processor = ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");

        // Generate audio with a speech segment that spans a chunk boundary
        let chunk_size = 160_000; // 10 seconds
        let audio = generate_test_audio_with_speech(30.0, 16000); // 30 seconds

        // Process in 10-second chunks
        let mut all_segments = Vec::new();
        for (i, chunk) in audio.chunks(chunk_size).enumerate() {
            let segments = processor.process_audio(chunk).expect("Processing failed");
            println!("Chunk {}: processed {} samples, found {} segments", i, chunk.len(), segments.len());
            all_segments.extend(segments);
        }

        // Flush remaining
        let final_segments = processor.flush().expect("Flush failed");
        all_segments.extend(final_segments);

        println!("Total segments found: {}", all_segments.len());

        // Should find speech segments
        assert!(all_segments.len() >= 1, "Expected at least 1 speech segment");
    }

    #[test]
    fn test_vad_400ms_vs_2000ms_segmentation() {
        // Demonstrates why 2000ms redemption is needed for batch processing:
        // 400ms creates excessive fragmentation, 2000ms bridges natural pauses.
        //
        // Audio pattern: 60s with 5s speech / 5s silence cycles
        // Natural pauses within speech (sentence gaps) are 500ms-1.5s
        let audio = generate_test_audio_with_speech(60.0, 16000);

        let segments_400 = get_speech_chunks(&audio, 400).expect("400ms processing failed");
        let segments_2000 = get_speech_chunks(&audio, 2000).expect("2000ms processing failed");

        println!(
            "400ms redemption: {} segments, 2000ms redemption: {} segments",
            segments_400.len(),
            segments_2000.len()
        );

        // 2000ms should produce fewer or equal segments (bridges more pauses)
        assert!(
            segments_2000.len() <= segments_400.len(),
            "2000ms redemption ({} segments) should not produce more segments than 400ms ({} segments)",
            segments_2000.len(),
            segments_400.len()
        );

        // Verify segments have reasonable durations with 2000ms
        for (i, seg) in segments_2000.iter().enumerate() {
            let duration_ms = seg.end_timestamp_ms - seg.start_timestamp_ms;
            println!("2000ms segment {}: {:.0}ms duration", i, duration_ms);
            // Each segment should be at least 250ms (min_speech_time)
            assert!(duration_ms >= 200.0, "Segment {} too short: {:.0}ms", i, duration_ms);
        }
    }
    /// Leading silence, then speech that runs to the end of the buffer.
    ///
    /// This is the shape that matters for the flush path: an utterance that begins
    /// late in a long session and is still in progress when recording stops.
    fn generate_late_speech_audio(
        silence_seconds: f32,
        speech_seconds: f32,
        sample_rate: u32,
    ) -> Vec<f32> {
        let silence_samples = (silence_seconds * sample_rate as f32) as usize;
        let speech = generate_test_audio_with_speech(speech_seconds, sample_rate);

        let mut samples = vec![0.0f32; silence_samples];
        samples.extend_from_slice(&speech);
        samples
    }

    /// `speech_start_sample` records where the current utterance began, so it can
    /// never point past the number of samples the VAD has actually seen.
    ///
    /// It used to, because it was computed as `processed_samples + timestamp_ms` where
    /// silero's `timestamp_ms` is ALREADY session-absolute
    /// (`processed_duration() - pre_speech_pad`), which doubled the position. The only
    /// reader is the force-end branch in `flush()`, so in production the corruption
    /// escaped as one phantom segment per recording, timestamped past the end of the
    /// audio. The error grows with how late the utterance starts, which is why it took
    /// a long recording to surface.
    #[test]
    fn test_speech_start_sample_never_exceeds_processed_samples() {
        // 20s of silence, then 3s of speech still running when the buffer ends.
        let audio = generate_late_speech_audio(20.0, 3.0, 16000);

        let mut processor =
            ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");
        processor
            .process_audio(&audio)
            .expect("process_audio failed");

        assert!(
            processor.in_speech,
            "expected to still be mid-speech at the end of the buffer; the invariant \
             below would not be exercised otherwise"
        );

        assert!(
            processor.speech_start_sample <= processor.processed_samples,
            "speech_start_sample ({}) is past processed_samples ({}) - \
             session-absolute timestamp double-count regression. \
             In seconds: start={:.2}s vs processed={:.2}s",
            processor.speech_start_sample,
            processor.processed_samples,
            processor.speech_start_sample as f64 / VAD_SAMPLE_RATE as f64,
            processor.processed_samples as f64 / VAD_SAMPLE_RATE as f64,
        );
    }

    /// Talk with no pause long enough to end an utterance: babble with,
    /// every `dip_every` seconds, a 150 ms dip to a whisper (the gap between
    /// two words; the steady tones above stop counting as speech after ~3 s)
    fn continuous_speech(seconds: f32, dip_every: f32) -> Vec<f32> {
        let mut audio = babble(seconds, 7);
        for (i, sample) in audio.iter_mut().enumerate() {
            if (i as f32 / 16000.0) % dip_every > dip_every - 0.15 {
                *sample *= 0.02;
            }
        }
        audio
    }

    fn run_live(audio: &[f32], max_ms: Option<u32>) -> Vec<SpeechSegment> {
        let mut processor = ContinuousVadProcessor::new(16000, 500).expect("processor");
        if let Some(ms) = max_ms {
            processor = processor.with_max_segment_ms(ms);
        }
        let mut segments = Vec::new();
        // in pieces of 100 ms, as the recording hands them on
        for piece in audio.chunks(1600) {
            segments.extend(processor.process_audio(piece).expect("process"));
        }
        segments.extend(processor.flush().expect("flush"));
        segments
    }

    /// The pieces of one utterance follow one another exactly: no sample lost,
    /// none sent twice, and the timestamps name the same samples
    fn assert_contiguous(audio: &[f32], segments: &[SpeechSegment]) {
        let first = (segments[0].start_timestamp_ms * 16.0).round() as usize;
        let mut joined = Vec::new();
        for (i, seg) in segments.iter().enumerate() {
            let start = (seg.start_timestamp_ms * 16.0).round() as usize;
            assert_eq!(start, first + joined.len(), "piece {i} does not start where the previous one ended");
            let length = ((seg.end_timestamp_ms - seg.start_timestamp_ms) * 16.0).round() as usize;
            assert_eq!(length, seg.samples.len(), "piece {i}: timestamps and samples differ");
            joined.extend_from_slice(&seg.samples);
        }
        assert_eq!(joined.as_slice(), &audio[first..first + joined.len()], "the pieces are not the recorded audio");
    }

    /// Speech-like babble: syllables of 150–300 ms, voiced harmonics shaped
    /// by changing vowel formants on a wandering pitch, now and then a hiss
    fn babble(seconds: f32, seed: u64) -> Vec<f32> {
        let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut rnd = move || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 33) as f32) / (1u64 << 31) as f32
        };
        let total = (seconds * 16000.0) as usize;
        let mut out = Vec::with_capacity(total);
        let mut phase = 0.0f32;
        while out.len() < total {
            let len = (0.15 + 0.15 * rnd()) * 16000.0;
            let (f1, f2) = (300.0 + 500.0 * rnd(), 900.0 + 1400.0 * rnd());
            let base = 100.0 + 120.0 * rnd();
            let hiss = rnd() < 0.3;
            for i in 0..len as usize {
                let t = i as f32 / len;
                let f0 = base * (1.0 + 0.1 * (t * 3.0).sin());
                phase += 2.0 * std::f32::consts::PI * f0 / 16000.0;
                let mut v = 0.0;
                for h in 1..=25 {
                    let f = h as f32 * f0;
                    if f > 4000.0 {
                        break;
                    }
                    let gain = 1.0 / (1.0 + ((f - f1) / 90.0).powi(2)) + 0.6 / (1.0 + ((f - f2) / 140.0).powi(2));
                    v += gain * (h as f32 * phase).sin();
                }
                let env = (std::f32::consts::PI * t).sin().sqrt();
                let mut sample = 0.12 * env * v;
                if hiss && t > 0.75 {
                    sample += 0.08 * (rnd() - rnd());
                }
                out.push(sample.clamp(-0.9, 0.9));
            }
        }
        out.truncate(total);
        out
    }

    /// 70 s of talk with a gap between words every `dip_every` s, cut at
    /// `max_ms`: pieces between 3/5 of it and all of it, each cut inside a gap
    fn check_long_speech(max_ms: u32, dip_every: f32) {
        let mut audio = vec![0.0f32; 5 * 16000];
        audio.extend(continuous_speech(70.0, dip_every));
        audio.extend(vec![0.0f32; 3 * 16000]);

        // as before (and as the batch paths keep it): one block at the pause
        let whole = run_live(&audio, None);
        assert_eq!(whole.len(), 1, "the sound must read as one utterance for this test");
        assert!(whole[0].samples.len() > 69 * 16000);

        let max = max_ms as usize * 16;
        let pieces = run_live(&audio, Some(max_ms));
        assert!(pieces.len() >= 70_000 / max_ms as usize, "70 s in pieces of {max_ms} ms: got {}", pieces.len());
        for (i, seg) in pieces.iter().enumerate() {
            assert!(seg.samples.len() <= max, "piece {i} is {:.2} s", seg.samples.len() as f64 / 16000.0);
        }
        for (i, seg) in pieces[..pieces.len() - 1].iter().enumerate() {
            assert!(seg.samples.len() >= max * 3 / 5, "piece {i} is only {:.2} s", seg.samples.len() as f64 / 16000.0);
            // the cut is in a gap between words, not in the middle of one
            let (at, dip_every) = ((seg.end_timestamp_ms - 5000.0) / 1000.0, dip_every as f64);
            assert!(at % dip_every > dip_every - 0.15 - 0.001, "piece {i} ends at {at:.3} s, outside a gap");
        }
        assert_contiguous(&audio, &pieces);
        assert_eq!(pieces.last().unwrap().end_timestamp_ms, whole[0].end_timestamp_ms);
        assert_eq!(pieces[0].start_timestamp_ms, whole[0].start_timestamp_ms);
    }

    #[test]
    fn long_speech_without_a_pause_comes_in_short_pieces() {
        // the app's longest piece: a gap every 1.8 s, so the last 2 s of every piece hold one
        check_long_speech(LIVE_MAX_SEGMENT_MS, 1.8);
    }

    #[test]
    fn long_pieces_are_cut_the_same_way() {
        check_long_speech(25_000, 2.3);
    }

    #[test]
    fn a_recording_stopped_mid_speech_sends_only_the_rest() {
        let mut audio = vec![0.0f32; 5 * 16000];
        audio.extend(continuous_speech(60.0, 1.7));
        let pieces = run_live(&audio, Some(LIVE_MAX_SEGMENT_MS));
        assert!(pieces.len() >= 3, "got {} pieces", pieces.len());
        assert_contiguous(&audio, &pieces);
        assert_eq!(pieces.last().unwrap().end_timestamp_ms, audio.len() as f64 / 16.0, "the rest must reach the end of the recording");
    }

    #[test]
    fn short_utterances_are_not_cut() {
        let audio = generate_test_audio_with_speech(60.0, 16000);
        let plain = run_live(&audio, None);
        let capped = run_live(&audio, Some(LIVE_MAX_SEGMENT_MS));
        assert_eq!(plain.len(), capped.len());
        for (a, b) in plain.iter().zip(&capped) {
            assert_eq!(a.samples, b.samples);
            assert_eq!(a.start_timestamp_ms, b.start_timestamp_ms);
            assert_eq!(a.end_timestamp_ms, b.end_timestamp_ms);
        }
    }

    #[test]
    fn the_cut_goes_into_the_quietest_window() {
        let mut piece = vec![0.5f32; 25 * 16000];
        for s in &mut piece[20 * 16000..20 * 16000 + 1600] {
            *s = 0.0;
        }
        // a quieter spot before the search start does not count
        for s in &mut piece[3 * 16000..3 * 16000 + 3200] {
            *s = 0.0;
        }
        assert_eq!(quietest_cut(&piece, 15 * 16000), 20 * 16000 + 800);
        assert_eq!(quietest_cut(&piece[..1000], 0), 1000, "too short to cut");
    }

    /// A forced segment's timestamps and samples must describe the same real audio interval.
    #[test]
    fn test_flush_segment_timestamps_stay_within_audio_duration() {
        let audio = generate_late_speech_audio(20.0, 3.0, 16000);
        let audio_duration_ms = (audio.len() as f64 / VAD_SAMPLE_RATE as f64) * 1000.0;

        assert_eq!(audio.len(), 368_000);
        assert_eq!(
            audio.len() % 480,
            320,
            "fixture must require 160 samples of terminal VAD padding"
        );

        let mut processor =
            ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");

        let segments = processor
            .process_audio(&audio)
            .expect("process_audio failed");
        assert!(
            segments.is_empty(),
            "process_audio completed a segment, so flush() would not exercise force-end"
        );
        assert!(
            processor.in_speech,
            "expected to still be mid-speech before flush()"
        );

        let flushed = processor.flush().expect("flush failed");
        assert_eq!(
            flushed.len(),
            1,
            "force-end must emit exactly one segment"
        );

        let segment = &flushed[0];
        let start_sample = ((segment.start_timestamp_ms / 1000.0)
            * VAD_SAMPLE_RATE as f64)
            .round() as usize;

        assert!(
            segment.start_timestamp_ms <= audio_duration_ms,
            "segment starts at {:.0}ms, beyond the {:.0}ms of audio supplied",
            segment.start_timestamp_ms,
            audio_duration_ms
        );
        assert_eq!(
            segment.end_timestamp_ms, 23_000.0,
            "forced segment must end at the real audio endpoint"
        );
        assert!(
            segment.end_timestamp_ms <= audio_duration_ms,
            "segment ends at {:.0}ms, beyond the {:.0}ms of audio supplied",
            segment.end_timestamp_ms,
            audio_duration_ms
        );
        assert!(
            segment.end_timestamp_ms >= segment.start_timestamp_ms,
            "segment ends before it starts: {:.0}ms -> {:.0}ms",
            segment.start_timestamp_ms,
            segment.end_timestamp_ms
        );
        assert_eq!(
            segment.samples.as_slice(),
            &audio[start_sample..],
            "forced payload must contain the exact real audio interval named by its timestamps"
        );
        assert_eq!(segment.samples.len(), audio.len() - start_sample);

        let timestamp_sample_count = (((segment.end_timestamp_ms
            - segment.start_timestamp_ms)
            / 1000.0)
            * VAD_SAMPLE_RATE as f64)
            .round() as usize;
        assert_eq!(
            timestamp_sample_count,
            segment.samples.len(),
            "timestamp duration and payload length must describe the same sample interval"
        );

        let payload_end_ms = segment.start_timestamp_ms
            + (segment.samples.len() as f64 / VAD_SAMPLE_RATE as f64) * 1000.0;
        assert!(
            (payload_end_ms - segment.end_timestamp_ms).abs() < 0.001,
            "payload ends at {payload_end_ms:.3}ms, timestamp ends at {:.3}ms",
            segment.end_timestamp_ms
        );

        assert!(
            processor.flush().expect("second flush failed").is_empty(),
            "flush() must not emit the same forced segment twice"
        );
    }
}
