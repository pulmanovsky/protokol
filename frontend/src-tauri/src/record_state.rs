//! What each record needs next, for the lists («Сьогодні», «Записи», the
//! sidebar): how much of its transcript is read, where its document is,
//! and a recording whose sound was not kept.

use crate::database::repositories::document_variant::source_hash;
use crate::database::repositories::meeting::MeetingsRepository;
use crate::state::AppState;
use serde::Serialize;
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tauri::{AppHandle, Runtime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentState {
    /// No document yet
    None,
    /// Being made now
    Creating,
    Ready,
    /// Made before the transcript was changed
    Stale,
    /// The last attempt failed
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordState {
    pub approved: bool,
    /// Share of the speech read or checked, 0–1; none for a record without lines
    pub read: Option<f64>,
    pub document: DocumentState,
    /// The recording's folder holds no sound at all
    pub sound_missing: bool,
    /// Not one line with words in it (nothing was recognised, or every line was deleted)
    pub no_text: bool,
}

/// The document being made: whose it is, the generator's stage and, on the
/// path that knows its steps, «крок N з M · ще ≈ X хв»
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentProgress {
    pub meeting_id: String,
    pub stage: String,
    pub plan: Option<crate::summary::processor::DocumentPlan>,
    /// Meetings whose document waits for this one (one document at a time)
    pub waiting: Vec<String>,
}

/// One line as the window reads it for a document
pub(crate) struct SourceLine {
    pub id: String,
    pub text: String,
    pub timestamp: String,
    pub start: Option<f64>,
    pub speaker: Option<String>,
}

/// The transcript exactly as the window sends it to make a document
/// (`buildSummaryTranscriptPayload` in useSummaryGeneration.ts): lines left
/// out are skipped, each line «[MM:SS] Спікер: текст», the recording time
/// replaced by the line's timestamp when it has none
pub(crate) fn document_source(lines: &[SourceLine], excluded: &HashSet<String>) -> String {
    lines
        .iter()
        .filter(|l| !excluded.contains(&l.id))
        .map(|l| {
            let at = match l.start {
                Some(seconds) => {
                    let secs = seconds.floor() as i64;
                    format!("[{:02}:{:02}]", secs / 60, secs % 60)
                }
                None => l.timestamp.clone(),
            };
            let who = l.speaker.as_deref().filter(|s| !s.is_empty()).map(|s| format!("{s}: ")).unwrap_or_default();
            format!("{at} {who}{}", l.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn source_of(pool: &SqlitePool, meeting_id: &str) -> Option<String> {
    let (_, count) = MeetingsRepository::get_meeting_transcripts_paginated(pool, meeting_id, 1, 0).await.ok()?;
    if count == 0 {
        return None;
    }
    // The same query the window reads the lines with, so equal times keep their order
    let (rows, _) = MeetingsRepository::get_meeting_transcripts_paginated(pool, meeting_id, count, 0).await.ok()?;
    let excluded = crate::speakers::lines::excluded_ids(pool, meeting_id).await.unwrap_or_default();
    let lines: Vec<SourceLine> = rows
        .into_iter()
        .map(|t| SourceLine { id: t.id, text: t.transcript, timestamp: t.timestamp, start: t.audio_start_time, speaker: t.speaker })
        .collect();
    Some(document_source(&lines, &excluded))
}

/// The state of a document from its row: status, whether it holds a
/// result, and (for a finished one) whether the transcript changed since
fn document_state(status: &str, has_result: bool, running: bool, changed: bool) -> DocumentState {
    if running {
        return DocumentState::Creating;
    }
    let ready = if changed { DocumentState::Stale } else { DocumentState::Ready };
    match status.to_ascii_lowercase().as_str() {
        "completed" if has_result => ready,
        "failed" | "error" => DocumentState::Failed,
        // A stopped or interrupted run keeps the document made before it
        _ if has_result => ready,
        _ => DocumentState::None,
    }
}

/// A recording folder with no sound in it: no sound file and no chunks
/// left to join (a folder that is gone says nothing)
pub(crate) fn sound_missing(folder: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Chunks still to be joined: the sound is there
            if std::fs::read_dir(&path).map(|mut d| d.next().is_some()).unwrap_or(false) && path.file_name().is_some_and(|n| n == ".checkpoints") {
                return false;
            }
            continue;
        }
        let audio = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .is_some_and(|e| crate::audio::constants::AUDIO_EXTENSIONS.contains(&e.as_str()));
        if audio {
            return false;
        }
    }
    true
}

pub(crate) async fn record_states(pool: &SqlitePool, keep_sound: bool) -> Result<HashMap<String, RecordState>, sqlx::Error> {
    let meetings: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id, status, folder_path FROM meetings").fetch_all(pool).await?;
    let read: Vec<(String, f64, f64)> = sqlx::query_as(
        "SELECT meeting_id, CAST(SUM(CASE WHEN reviewed_at IS NOT NULL THEN MAX(COALESCE(audio_end_time, 0) - COALESCE(audio_start_time, 0), 0) ELSE 0 END) AS REAL),
                CAST(SUM(MAX(COALESCE(audio_end_time, 0) - COALESCE(audio_start_time, 0), 0)) AS REAL) FROM transcripts GROUP BY meeting_id",
    )
    .fetch_all(pool)
    .await?;
    let read: HashMap<String, f64> = read.into_iter().filter(|r| r.2 > 0.0).map(|(id, done, all)| (id, (done / all).clamp(0.0, 1.0))).collect();
    let with_text: HashSet<String> =
        sqlx::query_scalar("SELECT DISTINCT meeting_id FROM transcripts WHERE TRIM(COALESCE(transcript, '')) <> ''").fetch_all(pool).await?.into_iter().collect();
    let documents: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT p.meeting_id, p.status, p.result, v.source_hash FROM summary_processes p
         LEFT JOIN document_variants v ON v.meeting_id = p.meeting_id AND v.template_id = p.template_id",
    )
    .fetch_all(pool)
    .await?;
    let documents: HashMap<String, (String, bool, Option<String>)> = documents
        .into_iter()
        .map(|(id, status, result, hash)| (id, (status, result.is_some_and(|r| !r.trim().is_empty()), hash)))
        .collect();
    let running: HashSet<String> = crate::summary::service::SummaryService::running_meetings().into_iter().collect();

    let mut states = HashMap::new();
    for (id, status, folder) in meetings {
        let approved = status.as_deref() == Some("approved");
        let is_running = running.contains(&id);
        let document = match documents.get(&id) {
            Some((status, has_result, hash)) => {
                // Only a finished document of a record still in work is compared
                // with its transcript (the whole transcript is read for it)
                let ready = !is_running && *has_result && !approved;
                let changed = match (ready, hash) {
                    (true, Some(hash)) => source_of(pool, &id).await.is_some_and(|text| source_hash(&text) != *hash),
                    _ => false,
                };
                document_state(status, *has_result, is_running, changed)
            }
            None if is_running => DocumentState::Creating,
            None => DocumentState::None,
        };
        let has_lines = read.contains_key(&id);
        let missing = keep_sound && has_lines && !approved && folder.as_deref().filter(|f| !f.trim().is_empty()).is_some_and(|f| sound_missing(Path::new(f)));
        let no_text = !with_text.contains(&id);
        states.insert(id.clone(), RecordState { approved, read: read.get(&id).copied(), document, sound_missing: missing, no_text });
    }
    Ok(states)
}

/// Every record's state, for the lists
#[tauri::command]
pub async fn api_record_states<R: Runtime>(app: AppHandle<R>, state: tauri::State<'_, AppState>) -> Result<HashMap<String, RecordState>, String> {
    // Recordings made with «зберігати звук» off are not missing anything
    let keep_sound = crate::audio::recording_preferences::load_recording_preferences(&app).await.map(|p| p.auto_save).unwrap_or(true);
    record_states(state.db_manager.pool(), keep_sound).await.map_err(|e| e.to_string())
}

/// The document being made now, if any
#[tauri::command]
pub async fn api_document_progress() -> Option<DocumentProgress> {
    use crate::summary::service::SummaryService;
    let running = SummaryService::running_meetings();
    let meeting_id = SummaryService::making_meeting().filter(|id| running.contains(id)).or_else(|| running.first().cloned())?;
    let waiting = running.into_iter().filter(|id| *id != meeting_id).collect();
    Some(DocumentProgress {
        meeting_id,
        stage: crate::summary::processor::current_stage(),
        plan: crate::summary::processor::document_plan(),
        waiting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    fn line(id: &str, text: &str, start: Option<f64>, speaker: Option<&str>) -> SourceLine {
        SourceLine { id: id.into(), text: text.into(), timestamp: "2026-11-10T08:00:00Z".into(), start, speaker: speaker.map(Into::into) }
    }

    #[test]
    fn the_source_is_the_text_the_window_sends() {
        let lines = vec![
            line("a", "Добрий день.", Some(5.7), Some("Ведуча")),
            line("b", "Склад перевірено.", Some(75.2), Some("")),
            line("c", "Не для документа.", Some(80.0), Some("Спікер 3")),
            line("d", "Без часу.", None, None),
            line("e", "Довга нарада.", Some(4510.0), Some("Спікер 2")),
        ];
        let excluded: HashSet<String> = ["c".to_string()].into();
        assert_eq!(
            document_source(&lines, &excluded),
            "[00:05] Ведуча: Добрий день.\n[01:15] Склад перевірено.\n2026-11-10T08:00:00Z Без часу.\n[75:10] Спікер 2: Довга нарада."
        );
    }

    #[test]
    fn a_document_says_where_it_is() {
        assert_eq!(document_state("completed", true, false, false), DocumentState::Ready);
        assert_eq!(document_state("completed", true, false, true), DocumentState::Stale);
        assert_eq!(document_state("processing", false, true, false), DocumentState::Creating);
        assert_eq!(document_state("failed", true, false, false), DocumentState::Failed);
        // Stopped: the document made before stays
        assert_eq!(document_state("cancelled", true, false, false), DocumentState::Ready);
        assert_eq!(document_state("cancelled", false, false, false), DocumentState::None);
        // Left «processing» by a closed app: nothing is being made
        assert_eq!(document_state("PENDING", false, false, false), DocumentState::None);
    }

    #[test]
    fn only_a_folder_without_any_sound_is_missing_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(sound_missing(dir.path()));
        std::fs::create_dir(dir.path().join(".checkpoints")).unwrap();
        assert!(sound_missing(dir.path()), "an empty chunk folder holds no sound");
        std::fs::write(dir.path().join(".checkpoints").join("audio_chunk_000.mp4"), b"x").unwrap();
        assert!(!sound_missing(dir.path()), "chunks still to be joined");
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("transcripts.json"), b"{}").unwrap();
        std::fs::write(other.path().join("audio.mp4"), b"x").unwrap();
        assert!(!sound_missing(other.path()));
        assert!(!sound_missing(&dir.path().join("gone")), "a folder that is gone says nothing");
    }

    #[tokio::test]
    async fn each_record_gets_its_state() {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        for (id, status) in [("m1", "draft"), ("m2", "draft"), ("m3", "approved"), ("m4", "draft"), ("m5", "draft")] {
            sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at, status) VALUES (?, 'Нарада', '2026-11-10T08:00:00Z', '2026-11-10T08:00:00Z', ?)")
                .bind(id)
                .bind(status)
                .execute(&pool)
                .await
                .unwrap();
        }
        // m1: two lines of 10 s, one read; its document made from the text as it is now
        for (id, start, reviewed) in [("l1", 0.0, Some("2026-11-10T09:00:00Z")), ("l2", 10.0, None)] {
            sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, speaker, reviewed_at) VALUES (?, 'm1', 'Текст', 't', ?, ?, 'Ведуча', ?)")
                .bind(id)
                .bind(start)
                .bind(start + 10.0)
                .bind(reviewed)
                .execute(&pool)
                .await
                .unwrap();
        }
        let text = source_of(&pool, "m1").await.unwrap();
        assert_eq!(text, "[00:00] Ведуча: Текст\n[00:10] Ведуча: Текст");
        for (id, hash) in [("m1", source_hash(&text)), ("m2", source_hash("інший текст"))] {
            sqlx::query("INSERT INTO summary_processes (meeting_id, status, created_at, updated_at, result, template_id) VALUES (?, 'completed', 'x', 'x', '{\"markdown\":\"Документ\"}', 'uk')")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO document_variants (meeting_id, template_id, result, source_hash, created_at, updated_at) VALUES (?, 'uk', 'r', ?, 'x', 'x')")
                .bind(id)
                .bind(hash)
                .execute(&pool)
                .await
                .unwrap();
        }
        // m2's transcript is not the one its document was made from
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time) VALUES ('l3', 'm2', 'Змінений текст', 't', 0, 5)")
            .execute(&pool)
            .await
            .unwrap();
        // m4: one blank line only; m5: words without timing
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time) VALUES ('l4', 'm4', '  ', 't', NULL, NULL), ('l5', 'm5', 'Слова', 't', NULL, NULL)")
            .execute(&pool)
            .await
            .unwrap();
        let states = record_states(&pool, true).await.unwrap();
        assert_eq!(states["m1"], RecordState { approved: false, read: Some(0.5), document: DocumentState::Ready, sound_missing: false, no_text: false });
        assert_eq!(states["m2"].document, DocumentState::Stale);
        assert_eq!(states["m2"].read, Some(0.0));
        assert!(states["m3"].approved);
        assert_eq!(states["m4"], RecordState { approved: false, read: None, document: DocumentState::None, sound_missing: false, no_text: true });
        assert!(!states["m5"].no_text, "a line without timing still has words");
        assert_eq!(states["m5"].read, None);
    }
}
