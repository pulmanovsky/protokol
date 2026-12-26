use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use log::error;

use super::configuration::{AudioDevice, DeviceType};
use super::platform;

/// List all available audio devices on the system
pub async fn list_audio_devices() -> Result<Vec<AudioDevice>> {
    let host = cpal::default_host();

    // Platform-specific device enumeration
    let mut devices = {
        #[cfg(target_os = "windows")]
        {
            platform::configure_windows_audio(&host)?
        }

        #[cfg(target_os = "linux")]
        {
            platform::configure_linux_audio(&host)?
        }

        #[cfg(target_os = "macos")]
        {
            platform::configure_macos_audio(&host)?
        }
    };

    // Add any additional devices from the default host
    if let Ok(other_devices) = host.devices() {
        for device in other_devices {
            if let Ok(name) = device.name() {
                if !devices.iter().any(|d| d.name == name) {
                    devices.push(AudioDevice::new(name, DeviceType::Output));
                }
            }
        }
    }

    Ok(devices)
}

/// Opens the default microphone for half a second, which makes macOS put its
/// question when it has not asked yet. Ok(true) says only that the microphone
/// was opened; the way to ask is `permissions::ask_for_microphone`, and this
/// is what it falls back to.
pub fn trigger_audio_permission() -> Result<bool> {
    use log::info;

    let host = cpal::default_host();
    let device = match host.default_input_device() {
        Some(d) => d,
        None => {
            info!("[trigger_audio_permission] No default input device found - permission likely denied");
            return Ok(false);
        }
    };

    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            info!("[trigger_audio_permission] Failed to get input config: {} - permission likely denied", e);
            return Ok(false);
        }
    };

    // Build and start an input stream to trigger the permission request
    let stream = match device.build_input_stream(
        &config.into(),
        |data: &[f32], _: &cpal::InputCallbackInfo| {
            // Real sound is proof of the access; silence proves nothing
            crate::audio::permissions::sound_heard(&crate::audio::recording_state::DeviceType::Microphone, data);
        },
        |err| error!("Error in audio stream: {}", err),
        None,
    ) {
        Ok(s) => s,
        Err(e) => {
            info!("[trigger_audio_permission] Failed to build input stream: {} - permission likely denied", e);
            return Ok(false);
        }
    };

    // Start the stream to actually trigger the permission dialog
    if let Err(e) = stream.play() {
        info!("[trigger_audio_permission] Failed to play stream: {} - permission likely denied", e);
        return Ok(false);
    }

    // Sleep briefly to allow the permission dialog to appear and for stream to actually work
    std::thread::sleep(std::time::Duration::from_millis(500));

    // The stream opens also when macOS gives it only silence: whether the
    // access is given is told by `permissions::microphone_access`
    info!("[trigger_audio_permission] The microphone was opened");

    // Stop the stream
    drop(stream);

    Ok(true)
}

/// The microphone is allowed but did not open: a Bluetooth headset often
/// refuses the sound format for a few seconds after it connects. Not a
/// matter of access, so it is never called one. The check opens the
/// system's own input, so that is where another microphone is chosen.
pub const MIC_NOT_OPENED: &str = "Мікрофон не відкрився: пристрій не прийняв формат звуку. Так буває з навушниками Bluetooth одразу після підключення. Спробуйте ще раз за кілька секунд або виберіть інший мікрофон: Системні параметри → Звук → Вхід.";

/// Verify the microphone is actually delivering audio (macOS permission check).
///
/// A macOS TCC denial can still let an input stream be *created*, but the audio
/// callback then never fires. This builds a brief test stream and waits for the
/// first callback: permission granted → fires in <100ms; denied → times out at
/// 5s and returns Err. Building + playing the stream also triggers the system
/// permission dialog if the state is notDetermined.
///
/// A denied mic fails the record-start path loudly instead of recording dead
/// audio. Deliberately minimal: it checks the default
/// input device and treats the first callback as "granted" (no sample-content
/// inspection, no per-selected-device check).
pub async fn verify_microphone_access() -> anyhow::Result<()> {
    use log::{info, warn};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const NO_ACCESS: &str = "Протокол не має доступу до мікрофона. Дозвольте його: Системні параметри → Приватність і безпека → Мікрофон.";
    if crate::audio::permissions::microphone_access() == crate::audio::permissions::Access::Denied {
        return Err(anyhow::anyhow!(NO_ACCESS));
    }
    // Not asked yet: macOS shows its question and the check waits for the
    // answer, but not without end
    let check = tokio::task::spawn_blocking(|| {
        let host = cpal::default_host();
        let Some(device) = host.default_input_device() else {
            // Let device resolution handle the existing system-audio-only fallback.
            info!("[verify_microphone_access] No microphone device found; skipping access check");
            return Ok(());
        };

        let config = device
            .default_input_config()
            .map_err(|e| not_opened("format", e))?;

        let callback_fired = Arc::new(AtomicBool::new(false));
        let callback_fired_clone = callback_fired.clone();

        let stream = device
            .build_input_stream(
                &config.into(),
                move |_data: &[f32], _: &cpal::InputCallbackInfo| {
                    callback_fired_clone.store(true, Ordering::SeqCst);
                },
                |err| warn!("[verify_microphone_access] test stream error: {}", err),
                None,
            )
            .map_err(|e| not_opened("stream", e))?;

        stream
            .play()
            .map_err(|e| not_opened("start", e))?;

        // Wait up to 5s for the first callback.
        for _ in 0..50 {
            if callback_fired.load(Ordering::SeqCst) {
                drop(stream);
                info!("[verify_microphone_access] microphone access verified");
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        drop(stream);
        Err(anyhow::anyhow!(NO_ACCESS))
    });
    match tokio::time::timeout(std::time::Duration::from_secs(60), check).await {
        Ok(joined) => joined.map_err(|e| anyhow::anyhow!("Microphone verification task failed: {}", e))?,
        Err(_) => Err(anyhow::anyhow!(
            "Немає відповіді на запит доступу до мікрофона. Дозвольте доступ у запиті macOS або: Системні параметри → Приватність і безпека → Мікрофон."
        )),
    }
}

/// The device's own words go to the journal; the person reads what to do
fn not_opened(step: &str, e: impl std::fmt::Display) -> anyhow::Error {
    log::warn!("[verify_microphone_access] microphone did not open ({step}): {e}");
    anyhow::anyhow!(MIC_NOT_OPENED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphone_that_did_not_open_is_not_called_a_matter_of_access() {
        let e = not_opened("stream", "The requested stream configuration is not supported");
        assert_eq!(e.to_string(), MIC_NOT_OPENED);
        assert!(!MIC_NOT_OPENED.contains("доступу"));
        assert!(MIC_NOT_OPENED.starts_with("Мікрофон не відкрився"));
    }
}
