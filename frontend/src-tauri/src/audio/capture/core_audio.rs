// Core Audio implementation for macOS system audio capture

#[cfg(target_os = "macos")]
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};
use anyhow::Result;
use futures_util::Stream;
use ringbuf::{
    traits::{Consumer, Producer, Split},
    HeapCons, HeapProd, HeapRb,
};
use log::{error, info, warn};

#[cfg(target_os = "macos")]
use cidre::{arc, av, cat, cf, core_audio as ca, os};
#[cfg(target_os = "macos")]
use super::resample::Resample;

/// Waker state for async polling
struct WakerState {
    waker: Option<Waker>,
    has_data: bool,
}

/// Core Audio speaker input using aggregate device + tap
#[cfg(target_os = "macos")]
pub struct CoreAudioCapture {
    tap: ca::TapGuard,
    agg_desc: arc::Retained<cf::DictionaryOf<cf::String, cf::Type>>,
    /// The output device the capture follows (its UID, as logged)
    output_uid: String,
}

/// Core Audio stream that produces audio samples
#[cfg(target_os = "macos")]
pub struct CoreAudioStream {
    consumer: HeapCons<f32>,
    // Declared before the context: stopped before the context it writes into goes
    _device: Option<ca::hardware::StartedDevice<ca::AggregateDevice>>,
    _ctx: Box<AudioContext>,
    _tap: ca::TapGuard,
    waker_state: Arc<Mutex<WakerState>>,
    current_sample_rate: Arc<AtomicU32>,
    /// The rate the stream hands its samples on at: the capture's rate when
    /// the recording began (a capture made again may run at another)
    out_rate: u32,
    resample: Resample,
    /// The capture's rate as last logged
    logged_rate: u32,
    /// The output device the capture follows
    output_uid: String,
    started: Instant,
    last_check: Instant,
    last_restart: Option<Instant>,
    restarts: u32,
    /// Since a restart, until the new capture brings its first buffer: when
    /// and the IO buffers counted then
    first_after_restart: Option<(Instant, u64)>,
    /// Stops the thread that wakes the reader for the checks
    ticker_stop: Arc<AtomicBool>,
    /// Silence still to give for the time a restart took (no device wrote
    /// then), so the computer's sound keeps its place against the microphone
    pad: usize,
}

/// How often the stream checks the Mac's output device and the sound it gets:
/// the capture of the old device gives silence from a change until the next
/// check (about a second at a check a second, 19.12)
#[cfg(target_os = "macos")]
const CHECK_EVERY: Duration = Duration::from_millis(250);
/// Samples the ring between the IO proc and the reader holds: about 11 s at
/// 48 kHz, so a capture made again (the reader waits for it) loses nothing
#[cfg(target_os = "macos")]
const RING_SAMPLES: usize = 1024 * 512;
/// IO buffers in a row with samples that are not numbers (about half a second)
/// after which the capture is made again
#[cfg(target_os = "macos")]
const BAD_BUFFERS: u32 = 50;
/// Not more often than this, and not more than [`MAX_RESTARTS`] times a recording
#[cfg(target_os = "macos")]
const RESTART_GAP: Duration = Duration::from_secs(5);
#[cfg(target_os = "macos")]
const MAX_RESTARTS: u32 = 12;

/// Audio processing context
#[cfg(target_os = "macos")]
struct AudioContext {
    format: arc::R<av::AudioFormat>,
    producer: HeapProd<f32>,
    waker_state: Arc<Mutex<WakerState>>,
    current_sample_rate: Arc<AtomicU32>,
    consecutive_drops: Arc<AtomicU32>,
    should_terminate: Arc<AtomicBool>,
    /// IO buffers in a row that held samples that are not numbers
    bad_buffers: AtomicU32,
    /// Set by the IO proc after [`BAD_BUFFERS`] such buffers
    restart_wanted: AtomicBool,
    /// Samples the ring had no room for, since the stream began
    dropped: std::sync::atomic::AtomicU64,
    /// IO buffers that brought sound, since the stream began
    buffers: std::sync::atomic::AtomicU64,
    /// Test builds: non-numbers instead of the sound from this long after
    /// the start until the capture is made again (PROTOKOL_TEST_SYS_NOT_NUMBERS_AT)
    #[cfg(feature = "test-hooks")]
    test_nan_at: Option<Duration>,
    #[cfg(feature = "test-hooks")]
    test_started: Instant,
    #[cfg(feature = "test-hooks")]
    test_nan_done: AtomicBool,
}

#[cfg(target_os = "macos")]
impl CoreAudioCapture {
    /// Create a new Core Audio capture for system audio
    pub fn new() -> Result<Self> {
        info!("🎙️ CoreAudio: Starting Core Audio capture initialization...");

        // Note: Audio Capture permission (NSAudioCaptureUsageDescription) is required for macOS 14.4+
        // The permission dialog is automatically triggered when creating the Core Audio tap.
        // If permission is denied, the tap will return silence (all zeros).

        // Get default output device
        info!("🎙️ CoreAudio: Getting default output device...");
        let output_device = ca::System::default_output_device()
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to get default output device: {:?}", e);
                anyhow::anyhow!("Failed to get default output device: {:?}", e)
            })?;

        info!("✅ CoreAudio: Got default output device");

        let output_uid = output_device.uid()
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to get device UID: {:?}", e);
                anyhow::anyhow!("Failed to get device UID: {:?}", e)
            })?;

        // Get device name for better debugging
        let device_name = output_device.name().unwrap_or_else(|_| cf::String::from_str("Unknown"));
        // Not its UID: for a Bluetooth headset that holds its hardware address
        info!("✅ CoreAudio: Default output device: '{}'", device_name);

        // IMPORTANT: We do NOT create a sub_device dictionary here
        // When using a tap, the tap provides all the audio we need
        // Including both the tap AND the device creates duplicate audio (echo issue)

        // Create process tap with mono global tap, excluding no processes
        // Note: Mono tap is more reliable for system audio capture on macOS
        info!("🎙️ CoreAudio: Creating process tap (global mono tap)...");
        let tap_desc = ca::TapDesc::with_mono_global_tap_excluding_processes(&cidre::ns::Array::new());
        let tap = tap_desc.create_process_tap()
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to create process tap: {:?}", e);
                anyhow::anyhow!("Failed to create process tap: {:?}", e)
            })?;

        // Get tap information
        let tap_uid = tap.uid().unwrap_or_else(|_| cf::Uuid::new().to_cf_string());
        let tap_asbd = tap.asbd();

        match tap_asbd {
            Ok(asbd) => {
                info!("✅ CoreAudio: Process tap created - UID: {:?}", tap_uid);
                info!("📊 CoreAudio: Tap format - sample_rate: {} Hz, channels: {}",
                      asbd.sample_rate, asbd.channels_per_frame);
            }
            Err(e) => {
                warn!("⚠️ CoreAudio: Tap created but couldn't get format info: {:?}", e);
            }
        }

        // Create sub-tap dictionary. The tap hears whatever device plays the
        // sound (a Bluetooth headset has a clock of its own): its drift is
        // compensated to the aggregate's clock, as Apple's tap sample does
        let sub_tap = cf::DictionaryOf::with_keys_values(
            &[ca::hardware::sub_tap_keys::uid(), ca::hardware::sub_tap_keys::drift_compensation()],
            &[tap.uid().unwrap().as_type_ref(), cf::Boolean::value_true().as_type_ref()],
        );

        // Create aggregate device descriptor
        // CRITICAL FIX: Use ONLY the tap, NOT the output device + tap
        // Previous configuration included both sub_device_list (output device) and tap_list (tap of same device)
        // This caused duplicate audio capture, resulting in echo (YouTube audio appeared twice)
        // The tap alone provides all the system audio we need
        let agg_desc = cf::DictionaryOf::with_keys_values(
            &[
                ca::aggregate_device_keys::is_private(),
                ca::aggregate_device_keys::is_stacked(),
                ca::aggregate_device_keys::tap_auto_start(),
                ca::aggregate_device_keys::name(),
                ca::aggregate_device_keys::main_sub_device(),
                ca::aggregate_device_keys::uid(),
                // REMOVED: sub_device_list (was causing duplicate audio)
                ca::aggregate_device_keys::tap_list(),
            ],
            &[
                cf::Boolean::value_true().as_type_ref(),
                cf::Boolean::value_false(),
                cf::Boolean::value_true(),
                cf::str!(c"protokol-audio-tap").as_type_ref(),
                &output_uid,
                &cf::Uuid::new().to_cf_string(),
                // REMOVED: sub_device array (was causing echo)
                &cf::ArrayOf::from_slice(&[sub_tap.as_ref()]),
            ],
        );

        info!("✅ CoreAudio: Aggregate device descriptor created");
        info!("✅ CoreAudio: Core Audio capture initialized successfully!");

        // Its text: the Debug form of a CFString holds its address too, new
        // for every query, so it would always look like another device
        let output_uid = output_uid.to_string();
        Ok(Self { tap, agg_desc, output_uid })
    }

    /// Start the audio device and create a stream
    fn start_device(
        &self,
        ctx: &mut Box<AudioContext>,
    ) -> Result<ca::hardware::StartedDevice<ca::AggregateDevice>> {
        extern "C" fn audio_proc(
            device: ca::Device,
            _now: &cat::AudioTimeStamp,
            input_data: &cat::AudioBufList<1>,
            _input_time: &cat::AudioTimeStamp,
            _output_data: &mut cat::AudioBufList<1>,
            _output_time: &cat::AudioTimeStamp,
            ctx: Option<&mut AudioContext>,
        ) -> os::Status {
            let ctx = ctx.unwrap();

            // Check for sample rate changes
            let after = device
                .nominal_sample_rate()
                .unwrap_or(ctx.format.absd().sample_rate) as u32;
            let before = ctx.current_sample_rate.load(Ordering::Acquire);

            if before != after {
                ctx.current_sample_rate.store(after, Ordering::Release);
            }

            // Try to get audio data from the buffer list
            if let Some(view) =
                av::AudioPcmBuf::with_buf_list_no_copy(&ctx.format, input_data, None)
            {
                if let Some(data) = view.data_f32_at(0) {
                    process_audio_data(ctx, data);
                }
            } else if ctx.format.common_format() == av::audio::CommonFormat::PcmF32 {
                // Fallback: manual extraction if AudioPcmBuf fails
                let first_buffer = &input_data.buffers[0];
                let byte_count = first_buffer.data_bytes_size as usize;
                let float_count = byte_count / std::mem::size_of::<f32>();

                if float_count > 0 && first_buffer.data != std::ptr::null_mut() {
                    let data = unsafe {
                        std::slice::from_raw_parts(first_buffer.data as *const f32, float_count)
                    };
                    process_audio_data(ctx, data);
                }
            }

            os::Status::NO_ERR
        }

        // Create aggregate device
        info!("🎙️ CoreAudio: Creating aggregate device...");
        let agg_device = ca::AggregateDevice::with_desc(&self.agg_desc)
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to create aggregate device: {:?}", e);
                anyhow::anyhow!("Failed to create aggregate device: {:?}", e)
            })?;

        info!("✅ CoreAudio: Aggregate device created");

        // Create IO proc ID for audio processing
        info!("🎙️ CoreAudio: Creating IO proc...");
        let proc_id = agg_device.create_io_proc_id(audio_proc, Some(ctx))
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to create IO proc: {:?}", e);
                anyhow::anyhow!("Failed to create IO proc: {:?}", e)
            })?;

        info!("✅ CoreAudio: IO proc created with ID: {:?}", proc_id);

        // Start the device
        info!("🎙️ CoreAudio: Starting audio device...");
        let started_device = ca::device_start(agg_device, Some(proc_id))
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to start device: {:?}", e);
                anyhow::anyhow!("Failed to start device: {:?}", e)
            })?;

        info!("✅ CoreAudio: Audio device started successfully!");

        // Get device sample rate
        let device_ref = started_device.as_ref();
        let sample_rate = device_ref.nominal_sample_rate().unwrap_or(0.0);
        info!("📊 CoreAudio: Aggregate device sample_rate: {} Hz", sample_rate);

        Ok(started_device)
    }

    /// Create a stream from this capture
    pub fn stream(self) -> Result<CoreAudioStream> {
        info!("🎙️ CoreAudio: Creating CoreAudioStream...");

        // Get tap audio format
        let asbd = self.tap.asbd()
            .map_err(|e| {
                error!("❌ CoreAudio: Failed to get tap ASBD: {:?}", e);
                anyhow::anyhow!("Failed to get tap ASBD: {:?}", e)
            })?;

        let format = av::AudioFormat::with_asbd(&asbd)
            .ok_or_else(|| {
                error!("❌ CoreAudio: Failed to create audio format");
                anyhow::anyhow!("Failed to create audio format")
            })?;

        info!("✅ CoreAudio: Tap audio format: {} Hz, {} channels", asbd.sample_rate, asbd.channels_per_frame);

        // Create ring buffer for lock-free audio transfer
        let rb = HeapRb::<f32>::new(RING_SAMPLES);
        let (producer, consumer) = rb.split();

        let waker_state = Arc::new(Mutex::new(WakerState {
            waker: None,
            has_data: false,
        }));

        let current_sample_rate = Arc::new(AtomicU32::new(asbd.sample_rate as u32));
        info!("✅ CoreAudio: Initial sample rate: {} Hz", asbd.sample_rate);

        let mut ctx = Box::new(AudioContext {
            format,
            producer,
            waker_state: waker_state.clone(),
            current_sample_rate: current_sample_rate.clone(),
            consecutive_drops: Arc::new(AtomicU32::new(0)),
            should_terminate: Arc::new(AtomicBool::new(false)),
            bad_buffers: AtomicU32::new(0),
            restart_wanted: AtomicBool::new(false),
            dropped: std::sync::atomic::AtomicU64::new(0),
            buffers: std::sync::atomic::AtomicU64::new(0),
            #[cfg(feature = "test-hooks")]
            test_nan_at: std::env::var("PROTOKOL_TEST_SYS_NOT_NUMBERS_AT")
                .ok()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(Duration::from_secs_f64),
            #[cfg(feature = "test-hooks")]
            test_started: Instant::now(),
            #[cfg(feature = "test-hooks")]
            test_nan_done: AtomicBool::new(false),
        });

        info!("🎙️ CoreAudio: Starting audio device...");
        let device = self.start_device(&mut ctx)?;

        // The IO proc's buffers come at the device's rate: the stream hands
        // its samples on at that rate for the whole recording
        let tap_rate = asbd.sample_rate as u32;
        let device_rate = device.as_ref().nominal_sample_rate().unwrap_or(0.0) as u32;
        let out_rate = if device_rate > 0 { device_rate } else { tap_rate };
        if out_rate != tap_rate {
            info!("CoreAudio: the tap gives {} Hz, its device runs at {} Hz", tap_rate, out_rate);
        }
        current_sample_rate.store(out_rate, Ordering::Release);

        let ticker_stop = Arc::new(AtomicBool::new(false));
        start_ticker(waker_state.clone(), ticker_stop.clone());

        info!("✅ CoreAudio: CoreAudioStream created successfully!");

        Ok(CoreAudioStream {
            consumer,
            _device: Some(device),
            _ctx: ctx,
            _tap: self.tap,
            waker_state,
            current_sample_rate,
            out_rate,
            resample: Resample::default(),
            logged_rate: out_rate,
            output_uid: self.output_uid,
            started: Instant::now(),
            last_check: Instant::now(),
            last_restart: None,
            restarts: 0,
            first_after_restart: None,
            ticker_stop,
            pad: 0,
        })
    }
}

/// Process audio data from the IO proc callback
#[cfg(target_os = "macos")]
fn process_audio_data(ctx: &mut AudioContext, data: &[f32]) {
    #[cfg(feature = "test-hooks")]
    let test_nan = test_not_numbers(ctx, data.len());
    #[cfg(feature = "test-hooks")]
    let data: &[f32] = test_nan.as_deref().unwrap_or(data);
    ctx.buffers.fetch_add(1, Ordering::Relaxed);
    // Samples that are not numbers in buffer after buffer: the capture lost
    // the device that plays the sound; the stream makes it again
    if data.iter().any(|x| !x.is_finite()) {
        if ctx.bad_buffers.fetch_add(1, Ordering::AcqRel) + 1 == BAD_BUFFERS {
            ctx.restart_wanted.store(true, Ordering::Release);
        }
    } else {
        // Sound again: a restart asked for meanwhile is not needed
        ctx.bad_buffers.store(0, Ordering::Release);
        ctx.restart_wanted.store(false, Ordering::Release);
    }
    // Push raw samples directly to ring buffer
    // Let the pipeline handle all gain adjustments (post-mix 3x gain + mic normalization)
    let buffer_size = data.len();
    let pushed = ctx.producer.push_slice(data);

    if pushed < buffer_size {
        ctx.dropped.fetch_add((buffer_size - pushed) as u64, Ordering::Relaxed);
        let consecutive = ctx.consecutive_drops.fetch_add(1, Ordering::AcqRel) + 1;

        if consecutive > 10 {
            ctx.should_terminate.store(true, Ordering::Release);
            return;
        }
    } else {
        ctx.consecutive_drops.store(0, Ordering::Release);
    }

    if pushed > 0 {
        let should_wake = {
            let mut waker_state = ctx.waker_state.lock().unwrap();
            if !waker_state.has_data {
                waker_state.has_data = true;
                waker_state.waker.take()
            } else {
                None
            }
        };

        if let Some(waker) = should_wake {
            waker.wake();
        }
    }
}

/// Test builds: the IO buffer as non-numbers, as a capture that lost its
/// device gave them (0.4.31), until the capture is made again
#[cfg(all(target_os = "macos", feature = "test-hooks"))]
fn test_not_numbers(ctx: &AudioContext, len: usize) -> Option<Vec<f32>> {
    let at = ctx.test_nan_at?;
    (ctx.test_started.elapsed() >= at && !ctx.test_nan_done.load(Ordering::Acquire)).then(|| vec![f32::NAN; len])
}

/// Wakes the stream's reader every check, so the output device is checked
/// also while no sound comes (nothing plays, or the capture lost its device)
#[cfg(target_os = "macos")]
fn start_ticker(waker_state: Arc<Mutex<WakerState>>, stop: Arc<AtomicBool>) {
    let spawned = std::thread::Builder::new()
        .name("sys-audio-ticker".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(CHECK_EVERY);
                let waker = match waker_state.lock() {
                    Ok(state) => state.waker.clone(),
                    Err(_) => None,
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        });
    if let Err(e) = spawned {
        warn!("SYS-AUDIO: the output device is checked only while sound comes: {e}");
    }
}

#[cfg(target_os = "macos")]
impl CoreAudioStream {
    /// The rate of the samples the stream gives, the same for the whole recording
    pub fn sample_rate(&self) -> u32 {
        self.out_rate
    }

    /// The next sample at the recording's rate: a capture made again on
    /// another device (a Bluetooth headset runs at 16 or 24 kHz in a call)
    /// is brought to it
    fn next_sample(&mut self) -> Option<f32> {
        if self.pad > 0 {
            self.pad -= 1;
            return Some(0.0);
        }
        let from = self.current_sample_rate.load(Ordering::Acquire);
        let consumer = &mut self.consumer;
        self.resample.next(from, self.out_rate, || consumer.try_pop())
    }

    /// Test builds only: PROTOKOL_TEST_SYS_RESTART_EVERY=<seconds> makes the
    /// capture again that often, as a change of the output device would
    #[cfg(feature = "test-hooks")]
    fn test_restart_due(&self) -> bool {
        let every = std::env::var("PROTOKOL_TEST_SYS_RESTART_EVERY").ok().and_then(|s| s.parse::<f64>().ok());
        every.is_some_and(|every| every > 0.0 && self.started.elapsed().as_secs_f64() >= every * (self.restarts + 1) as f64)
    }

    #[cfg(not(feature = "test-hooks"))]
    fn test_restart_due(&self) -> bool {
        false
    }

    /// Every check: the capture is made again when the Mac's output device
    /// changed (a Bluetooth headset came or went) or the sound came as
    /// non-numbers for half a second. A capture made on the device of the
    /// recording's start gave non-numbers for the rest of the call after a
    /// headset took the output (0.4.31).
    fn watch(&mut self) {
        if self.last_check.elapsed() < CHECK_EVERY {
            return;
        }
        self.last_check = Instant::now();
        if let Some((at, before)) = self.first_after_restart {
            if self._ctx.buffers.load(Ordering::Acquire) > before {
                info!("SYS-AUDIO-RESTART: the new capture brought sound within {:.1} s", at.elapsed().as_secs_f64());
                self.first_after_restart = None;
            }
        }
        let rate = self.current_sample_rate.load(Ordering::Acquire);
        if rate != self.logged_rate {
            info!("SYS-AUDIO-RATE: the computer sound comes at {} Hz and goes on at {} Hz", rate, self.out_rate);
            self.logged_rate = rate;
        }
        let bad = self._ctx.restart_wanted.load(Ordering::Acquire);
        // Compared by their text (see CoreAudioCapture::new)
        let now = ca::System::default_output_device().ok().and_then(|d| d.uid().ok()).map(|u| u.to_string());
        let moved = now.as_ref().is_some_and(|u| *u != self.output_uid);
        let asked = self.test_restart_due();
        if !bad && !moved && !asked {
            return;
        }
        if self.restarts >= MAX_RESTARTS || self.last_restart.is_some_and(|t| t.elapsed() < RESTART_GAP) {
            return;
        }
        let why = if moved {
            "the Mac's sound output changed"
        } else if bad {
            "its samples were not numbers"
        } else {
            "a test asked for it"
        };
        self.last_restart = Some(Instant::now());
        self.restarts += 1;
        if let Err(e) = self.restart(why) {
            warn!("SYS-AUDIO-RESTART: the computer sound capture could not be made again ({why}): {e}");
        }
    }

    /// A new tap on the current output device, into the same ring buffer.
    /// The reader waits meanwhile; the ring holds what comes until then
    fn restart(&mut self, why: &str) -> Result<()> {
        let at = self.started.elapsed().as_secs_f64();
        let t0 = Instant::now();
        let capture = CoreAudioCapture::new()?;
        let asbd = capture.tap.asbd().map_err(|e| anyhow::anyhow!("tap format: {:?}", e))?;
        let format = av::AudioFormat::with_asbd(&asbd).ok_or_else(|| anyhow::anyhow!("no audio format"))?;
        let made_ms = t0.elapsed().as_millis();
        // The old device writes into the same context: stopped first
        let t1 = Instant::now();
        drop(self._device.take());
        let stop_ms = t1.elapsed().as_millis();
        let buffers = self._ctx.buffers.load(Ordering::Acquire);
        self._ctx.format = format;
        self._ctx.bad_buffers.store(0, Ordering::Release);
        self._ctx.restart_wanted.store(false, Ordering::Release);
        // A ring that ran full while the reader waited is not the end of the stream
        self._ctx.consecutive_drops.store(0, Ordering::Release);
        self._ctx.should_terminate.store(false, Ordering::Release);
        let t2 = Instant::now();
        let device = capture.start_device(&mut self._ctx)?;
        let start_ms = t2.elapsed().as_millis();
        // From the old device's stop to the new one's start nothing was written
        self.pad += (t1.elapsed().as_secs_f64() * self.out_rate as f64) as usize;
        #[cfg(feature = "test-hooks")]
        self._ctx.test_nan_done.store(true, Ordering::Release);
        let device_rate = device.as_ref().nominal_sample_rate().unwrap_or(0.0) as u32;
        if device_rate > 0 {
            // Until the IO proc says so itself
            self.current_sample_rate.store(device_rate, Ordering::Release);
        }
        self._device = Some(device);
        self.output_uid = capture.output_uid.clone();
        // The old tap goes now that nothing reads it
        self._tap = capture.tap;
        self.first_after_restart = Some((Instant::now(), buffers));
        info!(
            "SYS-AUDIO-RESTART: the computer sound capture was made again ({why}; time {} at {:.1} s; tap {} Hz, device {} Hz, recording {} Hz; new tap {} ms, stop {} ms, start {} ms, silence put in {} samples; samples lost so far {})",
            self.restarts, at, asbd.sample_rate as u32, device_rate, self.out_rate, made_ms, stop_ms, start_ms,
            self.pad, self._ctx.dropped.load(Ordering::Acquire),
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Stream for CoreAudioStream {
    type Item = f32;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        // Try to pop a sample from the ring buffer
        if let Some(sample) = self.next_sample() {
            return Poll::Ready(Some(sample));
        }

        // Check if we should terminate
        if self._ctx.should_terminate.load(Ordering::Acquire) {
            warn!("Stream terminating due to buffer pressure");
            return Poll::Ready(self.next_sample());
        }

        // Between two buffers: the output device and the sound checked
        self.watch();

        // No data available, register waker and return pending
        {
            let mut state = self.waker_state.lock().unwrap();
            state.has_data = false;
            state.waker = Some(cx.waker().clone());
        }

        // A buffer that came before the waker was in place woke nobody
        if let Some(sample) = self.next_sample() {
            return Poll::Ready(Some(sample));
        }

        Poll::Pending
    }
}

#[cfg(target_os = "macos")]
impl Drop for CoreAudioStream {
    fn drop(&mut self) {
        info!("CoreAudioStream dropped, signaling termination");
        self.ticker_stop.store(true, Ordering::Release);
        self._ctx.should_terminate.store(true, Ordering::Release);
        let lost = self._ctx.dropped.load(Ordering::Acquire);
        if self.restarts > 0 || lost > 0 {
            info!("SYS-AUDIO: the capture was made again {} times; samples lost for want of room: {}", self.restarts, lost);
        }
    }
}

// Stub implementations for non-macOS platforms
#[cfg(not(target_os = "macos"))]
pub struct CoreAudioCapture;

#[cfg(not(target_os = "macos"))]
pub struct CoreAudioStream;

#[cfg(not(target_os = "macos"))]
impl CoreAudioCapture {
    pub fn new() -> Result<Self> {
        Err(anyhow::anyhow!("Core Audio is only supported on macOS"))
    }

    pub fn stream(self) -> Result<CoreAudioStream> {
        Err(anyhow::anyhow!("Core Audio is only supported on macOS"))
    }
}

#[cfg(not(target_os = "macos"))]
impl CoreAudioStream {
    pub fn sample_rate(&self) -> u32 {
        0
    }
}

#[cfg(not(target_os = "macos"))]
impl Stream for CoreAudioStream {
    type Item = f32;

    fn poll_next(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        Poll::Ready(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[cfg(target_os = "macos")]
    #[ignore] // Only run manually as it requires audio hardware
    async fn test_core_audio_capture() {
        use futures_util::StreamExt;

        let capture = CoreAudioCapture::new().expect("Failed to create capture");
        let mut stream = capture.stream().expect("Failed to create stream");

        info!("Stream sample rate: {} Hz", stream.sample_rate());

        // Collect some samples
        let mut sample_count = 0;
        while sample_count < 48000 { // 1 second at 48kHz
            if let Some(_sample) = stream.next().await {
                sample_count += 1;
            }
        }

        info!("Collected {} samples", sample_count);
        assert!(sample_count >= 48000);
    }
}