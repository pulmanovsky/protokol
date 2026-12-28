//! The end of a recording whose live text was not waited for.
//!
//! The live text of a recording can be a minute behind the speech. The end
//! of the recording does not wait for it: Whisper hears the whole recording
//! once more to find the speakers, and the lines are written again from that
//! (`commands.rs`). Until then the recording's folder says from where on the
//! text is missing. When the speakers are not found after all (the work was
//! stopped or failed), the missing end is heard on its own and added.

use std::path::{Path, PathBuf};

use anyhow::Result;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

const FILE: &str = "live_tail.json";

#[derive(Serialize, Deserialize)]
struct Tail {
    /// Seconds of the recording the live text goes up to
    from: f64,
}

/// The text of the recording in `folder` is missing from `from` seconds on
pub fn note(folder: &Path, from: f64) {
    let kept = serde_json::to_vec(&Tail { from }).map_err(std::io::Error::other).and_then(|json| std::fs::write(folder.join(FILE), json));
    if let Err(e) = kept {
        warn!("Could not note where the live text ends: {e}");
    }
}

/// From where on the text of the recording is missing, None when it is whole
pub fn pending(folder: &Path) -> Option<f64> {
    serde_json::from_slice::<Tail>(&std::fs::read(folder.join(FILE)).ok()?).ok().map(|t| t.from)
}

/// The text is whole again
pub fn clear(folder: &Path) {
    let _ = std::fs::remove_file(folder.join(FILE));
}

/// The speech of the recording from `from` seconds on, on the recording's clock
fn speech_from(mixed: &[f32], from: f64) -> Result<Vec<crate::audio::vad::SpeechSegment>> {
    let start = ((from.max(0.0) * 16_000.0) as usize).min(mixed.len());
    let shift = start as f64 / 16.0;
    let mut pieces = super::words::speech_pieces(&mixed[start..])?;
    for p in pieces.iter_mut() {
        p.start_timestamp_ms += shift;
        p.end_timestamp_ms += shift;
    }
    Ok(pieces)
}

/// Adds the lines (text, from and to in ms) to the meeting, unless its text
/// was written again meanwhile. Gives how many were added.
async fn add(pool: &SqlitePool, meeting_id: &str, folder: &Path, from: f64, rows: &[(String, f64, f64)]) -> Result<usize> {
    let segments = crate::audio::common::create_transcript_segments(rows);
    let mut tx = pool.begin().await?;
    // A line that ends well after that moment comes from a later hearing of
    // the whole recording
    let whole: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM transcripts WHERE meeting_id = ? AND audio_end_time > ?)")
        .bind(meeting_id)
        .bind(from + 1.0)
        .fetch_one(&mut *tx)
        .await?;
    if whole || pending(folder).is_none() {
        clear(folder);
        return Ok(0);
    }
    for seg in &segments {
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(&seg.id)
            .bind(meeting_id)
            .bind(&seg.text)
            .bind(&seg.timestamp)
            .bind(seg.audio_start_time)
            .bind(seg.audio_end_time)
            .bind(seg.duration)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    clear(folder);
    Ok(segments.len())
}

/// Hears the missing end of the meeting's text and adds it. Gives how many
/// lines were added; nothing is done when the text is whole.
pub async fn finish(pool: &SqlitePool, engine: &crate::whisper_engine::WhisperEngine, language: Option<String>, meeting_id: &str, folder: &Path) -> Result<usize> {
    let Some(from) = pending(folder) else { return Ok(0) };
    let _journal = crate::logfile::meeting_scope(folder);
    let audio: PathBuf = crate::audio::retranscription::find_audio_file(folder)?;
    let pieces = tokio::task::spawn_blocking(move || speech_from(&super::commands::decode_16k(&audio)?, from)).await??;
    let mut rows = Vec::new();
    for p in &pieces {
        let (a, b) = (p.start_timestamp_ms / 1000.0, p.end_timestamp_ms / 1000.0);
        if let Some(piece) = super::words::transcribe_piece(engine, &p.samples, a, b, language.clone()).await? {
            rows.push((piece.text, p.start_timestamp_ms, p.end_timestamp_ms));
        }
    }
    let added = add(pool, meeting_id, folder, from, &rows).await?;
    info!("LIVE-TAIL the end of the text, from {from:.0} s on, was heard on its own: {} piece(s), {added} line(s) added", pieces.len());
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_says_from_where_on_the_text_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(pending(dir.path()), None);
        note(dir.path(), 632.5);
        assert_eq!(pending(dir.path()), Some(632.5));
        clear(dir.path());
        assert_eq!(pending(dir.path()), None);
        // Nothing to clear is no trouble
        clear(dir.path());
    }

    async fn meeting() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE transcripts (id TEXT PRIMARY KEY, meeting_id TEXT, transcript TEXT, timestamp TEXT, audio_start_time REAL, audio_end_time REAL, duration REAL, speaker TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration) VALUES ('a', 'm', 'Почнемо.', '', 0.0, 9.5, 9.5)")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    async fn lines(pool: &SqlitePool) -> Vec<(String, f64)> {
        sqlx::query_as("SELECT transcript, audio_start_time FROM transcripts WHERE meeting_id = 'm' ORDER BY audio_start_time").fetch_all(pool).await.unwrap()
    }

    #[tokio::test]
    async fn the_missing_end_is_added_once_and_never_beside_a_whole_text() {
        let dir = tempfile::tempdir().unwrap();
        let pool = meeting().await;
        let rows = vec![("Наступне питання.".to_string(), 10_000.0, 14_000.0), ("Дякую.".to_string(), 15_000.0, 16_000.0)];
        note(dir.path(), 10.0);
        assert_eq!(add(&pool, "m", dir.path(), 10.0, &rows).await.unwrap(), 2);
        assert_eq!(pending(dir.path()), None);
        let all = lines(&pool).await;
        assert_eq!(all.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Почнемо.", "Наступне питання.", "Дякую."]);
        assert_eq!(all[1].1, 10.0);
        // The whole text was written again while the end was being heard
        note(dir.path(), 10.0);
        assert_eq!(add(&pool, "m", dir.path(), 10.0, &rows).await.unwrap(), 0);
        assert_eq!(lines(&pool).await.len(), 3);
        assert_eq!(pending(dir.path()), None);
    }

    #[tokio::test]
    async fn nothing_is_added_when_the_speakers_were_found_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let pool = meeting().await;
        assert_eq!(add(&pool, "m", dir.path(), 10.0, &[("Дякую.".to_string(), 15_000.0, 16_000.0)]).await.unwrap(), 0);
        assert_eq!(lines(&pool).await.len(), 1);
    }
}
