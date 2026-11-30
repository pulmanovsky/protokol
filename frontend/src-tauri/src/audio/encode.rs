use super::ffmpeg::find_ffmpeg_path; // Correct path to encode module
use super::AudioDevice;
use std::io::Write;
use std::sync::Arc;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};
use log::{debug, error};

pub struct AudioInput {
    pub data: Arc<Vec<f32>>,
    pub sample_rate: u32,
    pub channels: u16,
    pub device: Arc<AudioDevice>,
}

/// Makes a stretch of sound fit to be stored. A sample that is not a number
/// (or is infinite) makes ffmpeg refuse the whole stretch it is in, and the
/// recording was left without its sound over one such sample. They become
/// silence; the rest is kept within ±1. Returns how many were replaced.
pub fn sound_made_whole(samples: &mut [f32]) -> usize {
    let mut replaced = 0;
    for s in samples.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
            replaced += 1;
        } else {
            *s = s.clamp(-1.0, 1.0);
        }
    }
    replaced
}

/// What ffmpeg said: why it failed. All of it in one line: the cause comes
/// first («Input contains (near) NaN/+-Inf»), what followed from it last.
fn said(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.join(" | ").chars().take(400).collect()
}

pub fn encode_single_audio(
    data: &[u8],
    sample_rate: u32,
    channels: u16,
    output_path: &PathBuf,
) -> anyhow::Result<()> {
    debug!("Starting FFmpeg process for {} bytes of audio data", data.len());

    if data.is_empty() {
        return Err(anyhow::anyhow!("No audio data provided for encoding"));
    }

    let ffmpeg_path = find_ffmpeg_path().ok_or_else(|| {
        anyhow::anyhow!("FFmpeg not found. Please install FFmpeg to save recordings.")
    })?;

    debug!("Using FFmpeg at: {:?}", ffmpeg_path);

    let mut command = Command::new(ffmpeg_path);
    command
        // Only what went wrong: it is what the journal gets. A file left at
        // this place by a stretch that failed is written over: without `-y`
        // ffmpeg gives up at once («already exists») and reads nothing
        .args(["-v", "error", "-nostats", "-y"])
        .args([
            "-f",
            "f32le",
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            &channels.to_string(),
            "-i",
            "pipe:0",
            "-c:a",
            "aac",
            "-b:a",
            "192k", // Increased from 64k for better audio quality (especially for speech)
            "-profile:a",
            "aac_low", // Use AAC-LC profile for better compatibility
            "-movflags",
            "+faststart", // Optimize for web streaming
            "-f",
            "mp4",
        ])
        .arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Hide console window on Windows to prevent CMD popup during recording
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    debug!("FFmpeg command: {:?}", command);

    // Nothing here may stop the app: a recording goes on without this stretch
    let mut ffmpeg = command.spawn().map_err(|e| anyhow::anyhow!("ffmpeg did not start: {e}"))?;
    let written = match ffmpeg.stdin.take() {
        // ffmpeg closes its input when it gives up: why is in what it said
        Some(mut stdin) => stdin.write_all(data),
        None => Err(std::io::Error::other("ffmpeg takes no input")),
    };
    let output = ffmpeg.wait_with_output().map_err(|e| anyhow::anyhow!("ffmpeg did not finish: {e}"))?;

    if !output.status.success() {
        let why = said(&output.stderr);
        error!("ffmpeg could not compress a stretch of sound ({}): {}", output.status, why);
        return Err(anyhow::anyhow!("ffmpeg: {} ({})", why, output.status));
    }
    written.map_err(|e| anyhow::anyhow!("the sound did not reach ffmpeg: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ffmpeg_said_is_one_line_with_the_cause_first() {
        assert_eq!(said(b"[aac] Input contains (near) NaN/+-Inf\n\n  Terminating thread with return code -22\n"), "[aac] Input contains (near) NaN/+-Inf | Terminating thread with return code -22");
        assert_eq!(said(b""), "");
        assert_eq!(said("я".repeat(500).as_bytes()).chars().count(), 400);
    }

    #[test]
    fn a_stretch_with_a_sample_that_is_not_a_number_is_refused_with_the_cause() {
        if find_ffmpeg_path().is_none() { return };
        let dir = tempfile::tempdir().unwrap();
        let mut sound = vec![0.1f32; 48_000];
        sound[24_000] = f32::NAN;
        let refused = encode_single_audio(bytemuck::cast_slice(&sound), 48_000, 1, &dir.path().join("chunk.mp4")).unwrap_err().to_string();
        assert!(refused.contains("NaN"), "{refused}");
        // Made whole, the same stretch is stored, in the same place
        assert_eq!(sound_made_whole(&mut sound), 1);
        encode_single_audio(bytemuck::cast_slice(&sound), 48_000, 1, &dir.path().join("chunk.mp4")).unwrap();
    }

    #[test]
    fn a_file_left_in_the_place_of_a_stretch_is_written_over() {
        if find_ffmpeg_path().is_none() { return };
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("chunk.mp4");
        std::fs::write(&place, b"what a stretch that failed left").unwrap();
        let sound = vec![0.1f32; 48_000];
        encode_single_audio(bytemuck::cast_slice(&sound), 48_000, 1, &place).unwrap();
        assert!(std::fs::metadata(&place).unwrap().len() > 1_000);
    }
}
