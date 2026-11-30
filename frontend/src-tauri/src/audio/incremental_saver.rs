use std::path::{Path, PathBuf};
use std::sync::Mutex;
use anyhow::{Result, anyhow};
use log::{info, warn, error};
use super::encode::{encode_single_audio, sound_made_whole};
use super::recording_state::AudioChunk;
use serde::{Serialize, Deserialize};

use super::ffmpeg::find_ffmpeg_path;

/// Audio data without device type (we only store mixed audio)
#[derive(Clone)]
struct AudioData {
    data: Vec<f32>,
    // sample_rate: u32,
}

/// Incremental audio saver that writes checkpoints every 30 seconds
/// to minimize memory usage and enable crash recovery
pub struct IncrementalAudioSaver {
    checkpoint_buffer: Vec<AudioData>,
    checkpoint_interval_samples: usize,  // 30s at 48kHz = 1,440,000 samples
    checkpoint_count: u32,
    checkpoints_dir: PathBuf,
    meeting_folder: PathBuf,
    sample_rate: u32,
}

/// The chunks of a recording, in its folder until they are joined
const CHUNKS_DIR: &str = ".checkpoints";
/// The recording's sound once the chunks are joined
const JOINED_FILE: &str = "audio.mp4";

/// Recordings whose chunks are being written or joined right now: nobody
/// else joins them (see [`join_left_chunks`])
static WRITING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// One join of left chunks at a time
static JOINING: Mutex<()> = Mutex::new(());

fn writing(folder: &Path) -> bool {
    WRITING.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|f| f == folder)
}

fn written(folder: &Path) {
    WRITING.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| f != folder);
}

/// A chunk ffmpeg could not compress is kept as it is (f32 samples, one
/// channel; its rate stands in its name) and compressed when the chunks are
/// joined: a stretch of a recording is not lost over ffmpeg
const RAW_END: &str = ".f32";
/// The rate of a chunk kept as it is when its name does not tell
const RAW_RATE: u32 = 48_000;

fn raw_name(number: u32, rate: u32) -> String {
    format!("audio_chunk_{number:03}.{rate}{RAW_END}")
}

/// `audio_chunk_012.mp4` → 12
fn chunk_number(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?.strip_prefix("audio_chunk_")?;
    name[..name.find('.')?].parse().ok()
}

/// The rate in the name of a chunk kept as it is
fn raw_rate(path: &Path) -> u32 {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(RAW_END))
        .and_then(|n| n.rsplit('.').next())
        .and_then(|r| r.parse().ok())
        .filter(|r| *r > 0)
        .unwrap_or(RAW_RATE)
}

/// A recording's chunk files with this ending, in the order they were
/// written, empty ones left out
fn chunks_with(dir: &Path, end: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut chunks: Vec<(u32, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(end)))
        .filter(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
        .filter_map(|p| Some((chunk_number(&p)?, p)))
        .collect();
    chunks.sort();
    chunks.into_iter().map(|(_, p)| p).collect()
}

/// The chunk files of a recording in their order, empty ones left out
fn left_chunks(dir: &Path) -> Vec<PathBuf> {
    chunks_with(dir, ".mp4")
}

/// Compresses the chunks that were kept as they are. An error leaves them
/// where they are: they are tried again with the next join.
fn compress_raw_chunks(dir: &Path) -> Result<()> {
    for raw in chunks_with(dir, RAW_END) {
        let Some(number) = chunk_number(&raw) else { continue };
        let bytes = std::fs::read(&raw)?;
        let mut sound: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        sound_made_whole(&mut sound);
        let chunk = dir.join(format!("audio_chunk_{number:03}.mp4"));
        if let Err(e) = encode_single_audio(bytemuck::cast_slice(&sound), raw_rate(&raw), 1, &chunk) {
            let _ = std::fs::remove_file(&chunk);
            return Err(anyhow!("chunk {number} is still not compressed: {e}"));
        }
        info!("Chunk {number}, kept as it was, is compressed now");
        let _ = std::fs::remove_file(&raw);
    }
    Ok(())
}

/// Can this chunk be joined? Asked the way the join itself asks: the chunk
/// alone is put through the same ffmpeg call into a file beside it. (No
/// `-f null`: the ffmpeg the app carries has no such output.)
fn readable(ffmpeg: &Path, chunk: &Path) -> bool {
    let Some(dir) = chunk.parent() else { return false };
    let (list, probe) = (dir.join("probe_list.txt"), dir.join("probe.mp4"));
    let whole = chunk
        .canonicalize()
        .ok()
        .and_then(|path| std::fs::write(&list, list_line(&path)).ok())
        .map(|()| chunk_join(ffmpeg, &list, &probe, false))
        .is_some_and(|done| joined_whole(&done, &probe));
    let _ = std::fs::remove_file(&list);
    let _ = std::fs::remove_file(&probe);
    whole
}

/// One line of ffmpeg's list of files to join. The path stands in single
/// quotes, so an apostrophe in it (a meeting named «Зв'язок») is written
/// the way that list expects: without this the join fails and the
/// recording is left without its sound.
fn list_line(path: &Path) -> String {
    format!("file '{}'\n", path.to_string_lossy().replace('\'', "'\\''"))
}

/// The list of chunks for ffmpeg, written into the chunks' folder
fn write_list(dir: &Path, chunks: &[PathBuf]) -> Result<PathBuf> {
    let mut list = String::new();
    for chunk in chunks {
        // Absolute paths: the list is read with `-safe 0`
        list.push_str(&list_line(&chunk.canonicalize()?));
    }
    let file = dir.join("concat_list.txt");
    std::fs::write(&file, list)?;
    Ok(file)
}

/// True when a recording's sound still lies in chunks: its end was never
/// joined (the app was closed or the join failed)
pub(crate) fn has_left_chunks(folder: &Path) -> bool {
    let dir = folder.join(CHUNKS_DIR);
    !left_chunks(&dir).is_empty() || !chunks_with(&dir, RAW_END).is_empty()
}

/// Did a join of chunks end well: ffmpeg was content and left a file with something in it
fn joined_whole(done: &std::io::Result<std::process::Output>, part: &Path) -> bool {
    matches!(done, Ok(d) if d.status.success()) && std::fs::metadata(part).map(|m| m.len() > 0).unwrap_or(false)
}

/// Joins the chunks left in a recording's folder into its sound, the way the
/// end of a recording does, and removes them. `Ok(None)`: nothing to join
/// (no chunks, or the recording is still being written). The joined file
/// appears under its name only when it is whole. A chunk that cannot be
/// read is left out: the rest of the sound is worth having without it.
pub(crate) fn join_left_chunks(folder: &Path) -> Result<Option<PathBuf>> {
    let _one = JOINING.lock().unwrap_or_else(|e| e.into_inner());
    if writing(folder) {
        return Ok(None);
    }
    let dir = folder.join(CHUNKS_DIR);
    if !dir.is_dir() {
        return Ok(None);
    }
    compress_raw_chunks(&dir)?;
    let mut chunks = left_chunks(&dir);
    if chunks.is_empty() {
        return Ok(None);
    }
    let ffmpeg = find_ffmpeg_path().ok_or_else(|| anyhow!("ffmpeg not found"))?;
    let part = dir.join("joined.mp4");
    let mut done = join_chunks(&ffmpeg, &write_list(&dir, &chunks)?, &part);
    if !joined_whole(&done, &part) {
        let (good, bad): (Vec<PathBuf>, Vec<PathBuf>) = chunks.iter().cloned().partition(|c| readable(&ffmpeg, c));
        // Only with chunks that can be joined is one that cannot set aside:
        // when none can, it is ffmpeg that fails, and every chunk stays
        if !bad.is_empty() && !good.is_empty() {
            warn!("{} of {} chunk(s) of the recording's sound cannot be read and are left out", bad.len(), chunks.len());
            for chunk in &bad {
                let mut aside = chunk.clone().into_os_string();
                aside.push(".bad");
                let _ = std::fs::rename(chunk, aside);
            }
            chunks = good;
            done = join_chunks(&ffmpeg, &write_list(&dir, &chunks)?, &part);
        }
    }
    if !joined_whole(&done, &part) {
        let _ = std::fs::remove_file(&part);
        return Err(match done {
            Ok(d) => anyhow!("ffmpeg: {}", String::from_utf8_lossy(&d.stderr).lines().last().unwrap_or("").trim()),
            Err(e) => anyhow!("ffmpeg did not start: {e}"),
        });
    }
    let output = folder.join(JOINED_FILE);
    std::fs::rename(&part, &output)?;
    info!("The recording's sound joined from {} chunk(s) left in its folder", chunks.len());
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        warn!("Joined chunks not removed: {e}");
    }
    Ok(Some(output))
}

impl Drop for IncrementalAudioSaver {
    fn drop(&mut self) {
        written(&self.meeting_folder);
    }
}

impl IncrementalAudioSaver {
    /// Create a new incremental saver
    ///
    /// # Arguments
    /// * `meeting_folder` - Path to the meeting folder (contains .checkpoints/)
    /// * `sample_rate` - Sample rate of audio (typically 48000)
    pub fn new(meeting_folder: PathBuf, sample_rate: u32) -> Result<Self> {
        let checkpoints_dir = meeting_folder.join(".checkpoints");

        // Verify checkpoints directory exists
        if !checkpoints_dir.exists() {
            return Err(anyhow!("Checkpoints directory does not exist: {}", checkpoints_dir.display()));
        }

        WRITING.lock().unwrap_or_else(|e| e.into_inner()).push(meeting_folder.clone());

        Ok(Self {
            checkpoint_buffer: Vec::new(),
            checkpoint_interval_samples: sample_rate as usize * 30, // 30 seconds
            checkpoint_count: 0,
            checkpoints_dir,
            meeting_folder,
            sample_rate,
        })
    }

    /// Add an audio chunk to the buffer
    /// Automatically saves a checkpoint when buffer reaches 30 seconds
    pub fn add_chunk(&mut self, chunk: AudioChunk) -> Result<()> {
        let audio_data = AudioData {
            data: chunk.data,
            // sample_rate: chunk.sample_rate,
        };

        self.checkpoint_buffer.push(audio_data);

        // Calculate total samples in buffer
        let total_samples: usize = self.checkpoint_buffer
            .iter()
            .map(|c| c.data.len())
            .sum();

        // Save checkpoint when buffer reaches threshold (30 seconds)
        if total_samples >= self.checkpoint_interval_samples {
            // Whatever comes of it, this stretch is not tried again with the
            // next one: a stretch that cannot be saved must not take the
            // rest of the recording with it
            let saved = self.save_checkpoint();
            self.checkpoint_buffer.clear();
            saved?;
        }

        Ok(())
    }

    /// Save current buffer as a checkpoint file
    fn save_checkpoint(&mut self) -> Result<()> {
        // Concatenate all chunks in buffer
        let mut audio_data: Vec<f32> = self.checkpoint_buffer
            .iter()
            .flat_map(|c| &c.data)
            .cloned()
            .collect();

        if audio_data.is_empty() {
            warn!("Attempted to save empty checkpoint, skipping");
            return Ok(());
        }

        let number = self.checkpoint_count;
        // One sample that is not a number and ffmpeg refuses the whole chunk
        let replaced = sound_made_whole(&mut audio_data);
        if replaced > 0 {
            warn!("Chunk {number}: {replaced} sample(s) were not numbers and are kept as silence");
        }

        // Generate checkpoint filename
        let checkpoint_path = self.checkpoints_dir
            .join(format!("audio_chunk_{:03}.mp4", number));

        // Encode and save checkpoint
        if let Err(e) = encode_single_audio(
            bytemuck::cast_slice(&audio_data),
            self.sample_rate,
            1,  // mono
            &checkpoint_path
        ) {
            // What ffmpeg left of the file is no chunk. The sound itself is
            // kept as it is and compressed when the chunks are joined.
            let _ = std::fs::remove_file(&checkpoint_path);
            let raw = self.checkpoints_dir.join(raw_name(number, self.sample_rate));
            std::fs::write(&raw, bytemuck::cast_slice::<f32, u8>(&audio_data))
                .map_err(|w| anyhow!("chunk {number} could not be compressed ({e}) nor kept as it is ({w})"))?;
            warn!("Chunk {number} could not be compressed ({e}): kept as it is until the chunks are joined");
        }

        let duration_seconds = audio_data.len() as f32 / self.sample_rate as f32;
        self.checkpoint_count += 1;

        info!("Saved checkpoint {}: {:.2}s of audio ({} samples)",
              self.checkpoint_count,
              duration_seconds,
              audio_data.len());

        Ok(())
    }

    /// Finalize the recording: save final checkpoint, merge all checkpoints, cleanup
    ///
    /// Returns the path to the final merged audio.mp4 file
    pub async fn finalize(&mut self) -> Result<PathBuf> {
        let done = self.join_all().await;
        // Whatever came of it, the chunks are no longer being written: what
        // is left of them may be joined later (see [`join_left_chunks`])
        written(&self.meeting_folder);
        done
    }

    async fn join_all(&mut self) -> Result<PathBuf> {
        info!("Finalizing incremental recording...");

        // Save final buffer if not empty
        if !self.checkpoint_buffer.is_empty() {
            info!("Saving final checkpoint with remaining {} chunks", self.checkpoint_buffer.len());
            let saved = self.save_checkpoint();
            self.checkpoint_buffer.clear();
            saved?;
        }

        if self.checkpoint_count == 0 {
            return Err(anyhow!("No audio checkpoints to merge - recording may have failed"));
        }

        // Chunks ffmpeg could not compress while recording are tried once
        // more; if it still cannot, all the chunks stay for a later join
        compress_raw_chunks(&self.checkpoints_dir)?;

        // Merge all checkpoints using FFmpeg concat
        let final_audio_path = self.meeting_folder.join("audio.mp4");
        self.merge_checkpoints(&final_audio_path).await?;

        // Clean up checkpoints directory
        info!("Cleaning up {} checkpoint files", self.checkpoint_count);
        if let Err(e) = std::fs::remove_dir_all(&self.checkpoints_dir) {
            warn!("Failed to clean up checkpoints directory: {}", e);
            // Non-fatal - user can manually delete
        }

        info!("Finalized recording: {}", final_audio_path.display());

        Ok(final_audio_path)
    }

    /// Merge all checkpoint files into final audio.mp4 using FFmpeg concat
    /// Uses concat demuxer for fast merging without re-encoding
    async fn merge_checkpoints(&self, output: &PathBuf) -> Result<()> {
        info!("Merging {} checkpoints into final audio file...", self.checkpoint_count);

        // The chunks that are there, in their order: one that is missing
        // does not cost the recording the rest of its sound
        let chunks = left_chunks(&self.checkpoints_dir);
        if chunks.is_empty() {
            return Err(anyhow!("No chunk of the recording's sound is left to join"));
        }
        if chunks.len() != self.checkpoint_count as usize {
            warn!("{} of {} chunk(s) of the recording's sound are there to join", chunks.len(), self.checkpoint_count);
        }
        let list_file = write_list(&self.checkpoints_dir, &chunks)?;

        let ffmpeg_path = find_ffmpeg_path()
            .ok_or_else(|| anyhow!("FFmpeg not found. Please install FFmpeg to finalize recordings."))?;
        info!("Using FFmpeg at: {:?}", ffmpeg_path);

        let ffmpeg_output = join_chunks(&ffmpeg_path, &list_file, output)?;

        if !ffmpeg_output.status.success() {
            let stderr = String::from_utf8_lossy(&ffmpeg_output.stderr);
            error!("FFmpeg merge failed: {}", stderr);
            return Err(anyhow!("FFmpeg concat failed: {}", stderr));
        }

        // Verify output file was created
        if !output.exists() {
            return Err(anyhow!("Merged audio file was not created: {}", output.display()));
        }

        info!("Successfully merged {} checkpoints → {}",
              self.checkpoint_count, output.display());

        Ok(())
    }

    /// Get the meeting folder path
    pub fn get_meeting_folder(&self) -> &PathBuf {
        &self.meeting_folder
    }

    /// Get current checkpoint count
    pub fn get_checkpoint_count(&self) -> u32 {
        self.checkpoint_count
    }
}

/// Audio recovery status for transcript recovery feature
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRecoveryStatus {
    pub status: String, // "success" | "partial" | "failed" | "none"
    pub chunk_count: u32,
    pub estimated_duration_seconds: f64,
    pub audio_file_path: Option<String>,
    pub message: String,
}

/// Recover audio from checkpoint files
/// This is called by the transcript recovery system to merge audio chunks after a crash
#[tauri::command]
pub async fn recover_audio_from_checkpoints(
    meeting_folder: String,
    _sample_rate: u32
) -> Result<AudioRecoveryStatus, String> {
    info!("Starting audio recovery for folder: {}", meeting_folder);

    let folder_path = PathBuf::from(&meeting_folder);
    let checkpoints_dir = folder_path.join(".checkpoints");

    // Check if checkpoints directory exists
    if !checkpoints_dir.exists() {
        info!("No checkpoints directory found at: {}", checkpoints_dir.display());
        return Ok(AudioRecoveryStatus {
            status: "none".to_string(),
            chunk_count: 0,
            estimated_duration_seconds: 0.0,
            audio_file_path: None,
            message: "No audio checkpoints found".to_string(),
        });
    }

    // The chunk files in their order (those kept as they were are compressed first)
    if let Err(e) = compress_raw_chunks(&checkpoints_dir) {
        warn!("Audio recovery: {e}");
    }
    let checkpoint_files = left_chunks(&checkpoints_dir);

    if checkpoint_files.is_empty() {
        info!("No checkpoint files found in: {}", checkpoints_dir.display());
        return Ok(AudioRecoveryStatus {
            status: "none".to_string(),
            chunk_count: 0,
            estimated_duration_seconds: 0.0,
            audio_file_path: None,
            message: "No audio checkpoint files found".to_string(),
        });
    }

    let chunk_count = checkpoint_files.len() as u32;
    let estimated_duration = (chunk_count as f64) * 30.0; // 30 seconds per chunk

    info!("Found {} checkpoint files, estimated duration: {:.2}s", chunk_count, estimated_duration);

    // Create FFmpeg concat file
    let concat_file_path = write_list(&checkpoints_dir, &checkpoint_files)
        .map_err(|e| format!("Failed to write concat file: {}", e))?;

    // Run FFmpeg to merge chunks
    let output_path = folder_path.join("audio.mp4");
    let output_path_str = output_path.to_str()
        .ok_or("Invalid output path")?
        .to_string();

    let ffmpeg_path = find_ffmpeg_path()
        .ok_or_else(|| "FFmpeg not found. Please install FFmpeg to recover audio.".to_string())?;
    info!("Using FFmpeg at: {:?}", ffmpeg_path);

    let ffmpeg_result = join_chunks(&ffmpeg_path, &concat_file_path, &output_path);

    match ffmpeg_result {
        Ok(output) if output.status.success() => {
            // Clean up concat file
            let _ = std::fs::remove_file(concat_file_path);

            info!("Successfully recovered audio: {}", output_path_str);

            Ok(AudioRecoveryStatus {
                status: "success".to_string(),
                chunk_count,
                estimated_duration_seconds: estimated_duration,
                audio_file_path: Some(output_path_str),
                message: format!("Successfully recovered {} audio chunks", chunk_count),
            })
        }
        Ok(output) => {
            let error = String::from_utf8_lossy(&output.stderr);
            error!("FFmpeg recovery failed: {}", error);
            Ok(AudioRecoveryStatus {
                status: "failed".to_string(),
                chunk_count,
                estimated_duration_seconds: estimated_duration,
                audio_file_path: None,
                message: format!("FFmpeg failed: {}", error),
            })
        }
        Err(e) => {
            error!("Failed to run FFmpeg: {}", e);
            Ok(AudioRecoveryStatus {
                status: "failed".to_string(),
                chunk_count,
                estimated_duration_seconds: estimated_duration,
                audio_file_path: None,
                message: format!("Failed to run FFmpeg: {}", e),
            })
        }
    }
}

/// Clean up checkpoint files after successful recording or recovery
/// This command is called by the frontend after successful save to clean up checkpoint files
#[tauri::command]
pub async fn cleanup_checkpoints(meeting_folder: String) -> Result<(), String> {
    info!("Cleaning up checkpoints for folder: {}", meeting_folder);

    let folder_path = PathBuf::from(&meeting_folder);
    let checkpoints_dir = folder_path.join(".checkpoints");

    if checkpoints_dir.exists() {
        std::fs::remove_dir_all(&checkpoints_dir)
            .map_err(|e| format!("Failed to remove checkpoints directory: {}", e))?;
        info!("Successfully cleaned up checkpoints directory");
    } else {
        info!("No checkpoints directory to clean up");
    }

    Ok(())
}

/// Check if a meeting folder has audio checkpoint files
/// Returns true if .checkpoints/ directory exists and contains .mp4 files
#[tauri::command]
pub async fn has_audio_checkpoints(meeting_folder: String) -> Result<bool, String> {
    let folder_path = PathBuf::from(&meeting_folder);
    let checkpoints_dir = folder_path.join(".checkpoints");

    // Check if checkpoints directory exists
    if !checkpoints_dir.exists() {
        return Ok(false);
    }

    Ok(has_left_chunks(&folder_path))
}

fn chunk_join(ffmpeg: &std::path::Path, list: &std::path::Path, output: &std::path::Path, encode: bool) -> std::io::Result<std::process::Output> {
    let mut command = std::process::Command::new(ffmpeg);
    command.args(["-f", "concat", "-safe", "0", "-i"]).arg(list);
    if encode {
        // One continuous stream: joined as they are, the chunks leave a timing
        // table that runs ahead of the sound (see player_time.rs)
        command.args(["-vn", "-af", "asetpts=N/SR/TB", "-c:a", "aac", "-b:a", "192k", "-profile:a", "aac_low", "-movflags", "+faststart"]);
    } else {
        command.args(["-c", "copy"]);
    }
    command.arg("-y").arg(output);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output()
}

/// The chunks as one recording; if that fails, joined as they are, so that
/// the recording is never lost over its timing
fn join_chunks(ffmpeg: &std::path::Path, list: &std::path::Path, output: &std::path::Path) -> std::io::Result<std::process::Output> {
    match chunk_join(ffmpeg, list, output, true) {
        Ok(done) if done.status.success() => Ok(done),
        other => {
            warn!("Joining the chunks into one stream failed ({:?}): joining them as they are", other.map(|o| o.status));
            chunk_join(ffmpeg, list, output, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn joined_chunks_have_a_table_as_long_as_their_sound() {
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        let mut list = String::new();
        for i in 0..4 {
            let chunk = dir.path().join(format!("audio_chunk_{i:03}.mp4"));
            let done = std::process::Command::new(&ffmpeg)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("anoisesrc=d=30:c=pink:r=48000:a=0.2:s={i}"), "-ac", "1", "-c:a", "aac", "-b:a", "192k", "-profile:a", "aac_low", "-movflags", "+faststart", "-f", "mp4"])
                .arg(&chunk)
                .output()
                .unwrap();
            assert!(done.status.success());
            list.push_str(&format!("file '{}'\n", chunk.display()));
        }
        let list_file = dir.path().join("list.txt");
        std::fs::write(&list_file, list).unwrap();
        let output = dir.path().join("audio.mp4");
        assert!(join_chunks(&ffmpeg, &list_file, &output).unwrap().status.success());
        let (table, packets) = crate::audio::player_time::durations_of(&output).unwrap();
        let frame = 1024.0 / 48_000.0;
        assert!((table - packets).abs() <= frame, "table {table}, packets {packets}");
        assert!((table - 120.0).abs() < 0.2, "table {table}");
        assert!(crate::audio::player_time::points_of(&output).is_empty());
    }
    use super::super::recording_state::DeviceType;

    /// Three chunks of a recording in `<folder>/.checkpoints`, as a
    /// recording leaves them when its end was never joined
    fn left_recording(folder: &Path, ffmpeg: &Path) {
        let dir = folder.join(CHUNKS_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3 {
            let done = std::process::Command::new(ffmpeg)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("anoisesrc=d=2:c=pink:r=48000:a=0.2:s={i}"), "-ac", "1", "-c:a", "aac", "-f", "mp4"])
                .arg(dir.join(format!("audio_chunk_{i:03}.mp4")))
                .output()
                .unwrap();
            assert!(done.status.success());
        }
    }

    #[test]
    fn an_apostrophe_in_the_path_is_written_for_the_list() {
        assert_eq!(list_line(Path::new("/a/Зв'язок (2)/audio_chunk_000.mp4")), "file '/a/Зв'\\''язок (2)/audio_chunk_000.mp4'\n");
        assert_eq!(list_line(Path::new("/a/b.mp4")), "file '/a/b.mp4'\n");
    }

    #[test]
    fn chunks_left_in_a_folder_are_joined_into_its_sound() {
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        // The apostrophe: a meeting may be named «Зв'язок»
        let folder = dir.path().join("Зв'язок з клієнтами (23)");
        left_recording(&folder, &ffmpeg);
        // An empty chunk (a write cut short) and a file that is no chunk stay out
        std::fs::write(folder.join(CHUNKS_DIR).join("audio_chunk_003.mp4"), b"").unwrap();
        std::fs::write(folder.join(CHUNKS_DIR).join("notes.mp4"), b"x").unwrap();
        assert!(has_left_chunks(&folder));

        let joined = join_left_chunks(&folder).unwrap().expect("joined");
        assert_eq!(joined, folder.join(JOINED_FILE));
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        assert!((table - 6.0).abs() < 0.2, "table {table}");
        assert!(!folder.join(CHUNKS_DIR).exists());
        assert!(!has_left_chunks(&folder));
        // Nothing more to join
        assert!(join_left_chunks(&folder).unwrap().is_none());
    }

    #[test]
    fn chunks_of_a_recording_still_being_written_are_left_alone() {
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Recording");
        left_recording(&folder, &ffmpeg);
        let saver = IncrementalAudioSaver::new(folder.clone(), 48000).unwrap();
        assert!(join_left_chunks(&folder).unwrap().is_none());
        assert!(folder.join(CHUNKS_DIR).exists());
        drop(saver);
        assert!(join_left_chunks(&folder).unwrap().is_some());
    }

    #[test]
    fn chunks_that_cannot_be_joined_stay_where_they_are() {
        if find_ffmpeg_path().is_none() { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Broken");
        std::fs::create_dir_all(folder.join(CHUNKS_DIR)).unwrap();
        // Not one chunk can be joined: nothing is set aside, nothing is lost
        std::fs::write(folder.join(CHUNKS_DIR).join("audio_chunk_000.mp4"), b"not a recording").unwrap();
        std::fs::write(folder.join(CHUNKS_DIR).join("audio_chunk_001.mp4"), b"nor this").unwrap();
        assert!(join_left_chunks(&folder).is_err());
        assert!(folder.join(CHUNKS_DIR).join("audio_chunk_000.mp4").exists());
        assert!(folder.join(CHUNKS_DIR).join("audio_chunk_001.mp4").exists());
        assert!(!folder.join(JOINED_FILE).exists());
        // Nothing of the try is left beside the chunks
        for left in ["joined.mp4", "probe.mp4", "probe_list.txt"] {
            assert!(!folder.join(CHUNKS_DIR).join(left).exists(), "{left}");
        }
        assert!(has_left_chunks(&folder));
    }

    #[test]
    fn a_chunk_that_cannot_be_read_is_left_out_and_the_rest_is_joined() {
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Recording");
        left_recording(&folder, &ffmpeg);
        let last = folder.join(CHUNKS_DIR).join("audio_chunk_003.mp4");
        std::fs::write(&last, b"a write cut short").unwrap();
        assert!(!readable(&ffmpeg, &last));
        assert!(readable(&ffmpeg, &folder.join(CHUNKS_DIR).join("audio_chunk_000.mp4")));

        let joined = join_left_chunks(&folder).unwrap().expect("joined");
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        assert!((table - 6.0).abs() < 0.2, "table {table}");
        assert!(!folder.join(CHUNKS_DIR).exists());
    }

    #[test]
    fn what_an_earlier_version_left_of_a_recording_is_joined() {
        // Before samples were made whole: ffmpeg gave up at a sample that is
        // not a number, the chunk was tried again and again with all the
        // sound after it, and the recording ended without its sound. Its
        // folder holds the chunks before that one and what ffmpeg wrote of
        // that one before it gave up.
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Recording of an earlier version");
        left_recording(&folder, &ffmpeg);
        let last = folder.join(CHUNKS_DIR).join("audio_chunk_003.mp4");
        let mut sound = vec![0.1f32; 96_000];
        sound[48_000] = f32::NAN;
        assert!(encode_single_audio(bytemuck::cast_slice(&sound), 48_000, 1, &last).is_err());

        let joined = join_left_chunks(&folder).unwrap().expect("joined");
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        // The three chunks of two seconds, and of the last one at most the second before the sample
        assert!((6.0..7.2).contains(&table), "table {table}");
        assert!(!folder.join(CHUNKS_DIR).exists());
    }

    #[test]
    fn a_chunk_kept_as_it_is_is_compressed_when_the_chunks_are_joined() {
        let Some(ffmpeg) = find_ffmpeg_path() else { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Recording");
        left_recording(&folder, &ffmpeg);
        // One second that ffmpeg did not take while recording; a sample in it is not a number
        let mut sound = vec![0.1f32; 48_000];
        sound[100] = f32::INFINITY;
        let raw = folder.join(CHUNKS_DIR).join(raw_name(3, 48_000));
        std::fs::write(&raw, bytemuck::cast_slice::<f32, u8>(&sound)).unwrap();
        assert_eq!(raw_rate(&raw), 48_000);
        assert_eq!(chunk_number(&raw), Some(3));

        let joined = join_left_chunks(&folder).unwrap().expect("joined");
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        assert!((table - 7.0).abs() < 0.2, "table {table}");

        // A folder with nothing but such a chunk has its sound too
        let only = dir.path().join("Only raw");
        std::fs::create_dir_all(only.join(CHUNKS_DIR)).unwrap();
        std::fs::write(only.join(CHUNKS_DIR).join(raw_name(0, 48_000)), bytemuck::cast_slice::<f32, u8>(&sound)).unwrap();
        assert!(has_left_chunks(&only));
        let joined = join_left_chunks(&only).unwrap().expect("joined");
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        assert!((table - 1.0).abs() < 0.2, "table {table}");
    }

    #[test]
    fn chunks_go_in_the_order_of_their_numbers() {
        let dir = tempdir().unwrap();
        for name in ["audio_chunk_1000.mp4", "audio_chunk_101.mp4", "audio_chunk_999.mp4", "audio_chunk_002.mp4", "audio_chunk_x.mp4", "audio_chunk_003.mp4.bad"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let numbers: Vec<u32> = left_chunks(dir.path()).iter().filter_map(|p| chunk_number(p)).collect();
        assert_eq!(numbers, [2, 101, 999, 1000]);
    }

    #[tokio::test]
    async fn a_sample_that_is_not_a_number_does_not_cost_the_recording_its_sound() {
        if find_ffmpeg_path().is_none() { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Recording");
        std::fs::create_dir_all(folder.join(CHUNKS_DIR)).unwrap();
        let mut saver = IncrementalAudioSaver::new(folder.clone(), 48000).unwrap();
        // 70 half-seconds; in the first chunk and in the last stretch a
        // device hands over samples that are not numbers
        for i in 0..70 {
            let mut data = vec![0.1f32; 24000];
            if i == 3 { data[10] = f32::NAN; }
            if i == 40 { data[10] = f32::INFINITY; }
            if i == 65 { data[10] = f32::NEG_INFINITY; }
            saver.add_chunk(AudioChunk { data, sample_rate: 48000, timestamp: i as f64 * 0.5, chunk_id: i as u64, device_type: DeviceType::Microphone }).unwrap();
        }
        // The first 30 seconds are one chunk, compressed although a sample in it was not a number
        assert_eq!(left_chunks(&folder.join(CHUNKS_DIR)).len(), 1);
        assert!(chunks_with(&folder.join(CHUNKS_DIR), RAW_END).is_empty());
        let joined = saver.finalize().await.unwrap();
        let (table, _) = crate::audio::player_time::durations_of(&joined).unwrap();
        assert!((table - 35.0).abs() < 0.2, "table {table}");
    }

    #[test]
    fn sound_is_made_whole() {
        let mut sound = [0.5, f32::NAN, -3.0, f32::INFINITY, 2.0, f32::NEG_INFINITY, -0.25];
        assert_eq!(sound_made_whole(&mut sound), 3);
        assert_eq!(sound, [0.5, 0.0, -1.0, 0.0, 1.0, 0.0, -0.25]);
    }

    #[tokio::test]
    async fn the_end_of_a_recording_joins_chunks_in_a_folder_with_an_apostrophe() {
        if find_ffmpeg_path().is_none() { return };
        let dir = tempdir().unwrap();
        let folder = dir.path().join("Обов'язки");
        std::fs::create_dir_all(folder.join(CHUNKS_DIR)).unwrap();
        let mut saver = IncrementalAudioSaver::new(folder.clone(), 48000).unwrap();
        for i in 0..70 {
            saver.add_chunk(AudioChunk { data: vec![0.1f32; 24000], sample_rate: 48000, timestamp: i as f64 * 0.5, chunk_id: i as u64, device_type: DeviceType::Microphone }).unwrap();
        }
        let joined = saver.finalize().await.unwrap();
        assert!(joined.exists());
        assert!(!writing(&folder));
    }

    #[tokio::test]
    async fn test_checkpoint_creation() {
        // Create temp meeting folder
        let temp_dir = tempdir().unwrap();
        let meeting_folder = temp_dir.path().join("Test_Meeting");
        std::fs::create_dir_all(&meeting_folder).unwrap();
        std::fs::create_dir_all(meeting_folder.join(".checkpoints")).unwrap();

        let mut saver = IncrementalAudioSaver::new(
            meeting_folder.clone(),
            48000
        ).unwrap();

        // Add 60 seconds worth of audio (should create 2 checkpoints)
        for i in 0..120 {  // 120 chunks of 0.5s each
            let chunk = AudioChunk {
                data: vec![0.5f32; 24000],  // 0.5s at 48kHz
                sample_rate: 48000,
                timestamp: i as f64 * 0.5,  // timestamp in seconds
                chunk_id: i as u64,
                device_type: DeviceType::Microphone,
            };
            saver.add_chunk(chunk).unwrap();
        }

        // Verify 2 checkpoints created
        assert_eq!(saver.checkpoint_count, 2);

        // Finalize and verify merge
        let final_path = saver.finalize().await.unwrap();
        assert!(final_path.exists());

        // Verify checkpoints directory deleted
        assert!(!meeting_folder.join(".checkpoints").exists());
    }

    #[tokio::test]
    async fn test_empty_recording() {
        let temp_dir = tempdir().unwrap();
        let meeting_folder = temp_dir.path().join("Empty_Test");
        std::fs::create_dir_all(&meeting_folder).unwrap();
        std::fs::create_dir_all(meeting_folder.join(".checkpoints")).unwrap();

        let mut saver = IncrementalAudioSaver::new(
            meeting_folder.clone(),
            48000
        ).unwrap();

        // Try to finalize without adding any chunks
        let result = saver.finalize().await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("No audio checkpoints"));
    }
}
