//! Tauri commands: recognise speakers in a saved meeting, rename a speaker
//! (which also saves the voice profile), list a meeting's speakers.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use log::{info, warn};
use serde::Serialize;
use sqlx::{Row, SqlitePool};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use super::profiles::{from_blob, match_profiles, to_blob, updated_embedding, VoiceProfile};
use super::timeline::{me_turns, overlay, ME};
use super::{speaker_label, Diarization, Turn};
use crate::state::AppState;

pub const SEGMENTATION_MODEL: &str = "segmentation-3.0.onnx";
pub const EMBEDDING_MODEL: &str = "voice-embedding.onnx";
/// Label of the person at this Mac's microphone
pub const ME_LABEL: &str = "Я";

#[derive(Debug, Clone, Serialize, Default)]
pub struct MeetingSpeaker {
    pub label: String,
    pub name: Option<String>,
    /// Optional role («керівник», «керівник групи»)
    pub role: Option<String>,
    /// Name suggested from what was said, not yet confirmed
    pub suggested: Option<String>,
    pub speech_seconds: f64,
    /// When this voice is first heard (seconds)
    pub first_seconds: Option<f64>,
    /// The first few things this voice said
    pub samples: Vec<String>,
    /// A short stretch of this voice alone, for listening (seconds)
    pub clip_start: Option<f64>,
    pub clip_end: Option<f64>,
    /// The Google Meet participant (account) this voice came from
    pub meet_name: Option<String>,
    /// Where the shown name came from (see `meet_names`)
    pub name_source: Option<String>,
}

/// How the lines of short, unlisted voices are shown
pub const REMARKS: &str = "Репліки";
/// A voice heard for less than this (seconds) is a remark, not a speaker
const SHORT_VOICE_S: f64 = 10.0;
/// Voices this similar may be one person: offered for merging
const LIKELY_SAME: std::ops::Range<f32> = 0.55..0.65;

/// Voices with little speech and no known name
pub(crate) fn short_voices(order: &[usize], speech_s: &[f64], known: &dyn Fn(usize) -> bool) -> std::collections::HashSet<usize> {
    order.iter().copied().filter(|&k| speech_s.get(k).copied().unwrap_or(0.0) < SHORT_VOICE_S && !known(k)).collect()
}

/// Two voices of a meeting that may be one person
#[derive(Debug, Clone, Serialize)]
pub struct LikelySame {
    pub keep: String,
    pub merge: String,
    pub similarity: f32,
}

/// Pairs of voices whose centroids are close (but not close enough to be
/// joined automatically), most similar first; two different confirmed names
/// are never offered
pub async fn likely_same_of(pool: &SqlitePool, meeting_id: &str) -> Result<Vec<LikelySame>> {
    let rows = sqlx::query("SELECT label, name, centroid, speech_seconds FROM meeting_speakers WHERE meeting_id = ?").bind(meeting_id).fetch_all(pool).await?;
    let voices: Vec<(String, Option<String>, Vec<f32>, f64)> = rows
        .iter()
        .map(|r| (r.get("label"), r.get("name"), from_blob(r.get::<Vec<u8>, _>("centroid").as_slice()), r.get::<Option<f64>, _>("speech_seconds").unwrap_or(0.0)))
        .collect();
    let mut out = Vec::new();
    for a in 0..voices.len() {
        for b in a + 1..voices.len() {
            let (x, y) = (&voices[a], &voices[b]);
            if x.2.is_empty() || y.2.is_empty() || (x.1.is_some() && y.1.is_some()) {
                continue;
            }
            let similarity = super::embedding::cosine(&x.2, &y.2);
            if LIKELY_SAME.contains(&similarity) {
                // The voice with more speech (or a name) stays
                let (keep, merge) = if (x.1.is_some(), x.3) >= (y.1.is_some(), y.3) { (x, y) } else { (y, x) };
                let shown = |v: &(String, Option<String>, Vec<f32>, f64)| v.1.clone().unwrap_or_else(|| v.0.clone());
                out.push(LikelySame { keep: shown(keep), merge: shown(merge), similarity });
            }
        }
    }
    out.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
    out.truncate(5);
    Ok(out)
}

/// Longest clip offered for listening
const CLIP_S: f64 = 8.0;

#[derive(Debug, Clone, Serialize)]
pub struct SpeakersResult {
    pub speakers: Vec<MeetingSpeaker>,
    pub turns: usize,
    pub seconds: f64,
}

#[derive(Debug, Clone, Serialize)]
struct SpeakersProgress {
    meeting_id: String,
    stage: String,
    progress_percentage: u32,
    /// Whole minutes still to wait, from the first event on: from this Mac's
    /// pace on earlier meetings until a fifth is done, then from this run
    minutes_left: Option<u32>,
}

/// Seconds of work per second of sound, until this Mac has done one meeting:
/// the secretary's Mac mini M4 took about 27 min per hour of sound (12.12)
const DEFAULT_PACE: f64 = 0.45;
const PACE_FLAG: &str = "speakers_pace";

/// Each running recognition: when it started and how long it is expected to take
static ETA: once_cell::sync::Lazy<std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, f64)>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Minutes still to wait: before a fifth is done the expected length is
/// trusted, after it the pace of this run
fn minutes_left(elapsed: f64, expected: f64, pct: u32) -> Option<u32> {
    if pct >= 100 {
        return None;
    }
    let left = if pct >= 20 { elapsed * f64::from(100 - pct) / f64::from(pct) } else { (expected - elapsed).max(0.0) };
    Some(((left / 60.0).round() as u32).max(1))
}

/// The pace kept for the next meeting: half the old, half this run, so one
/// odd run (the Mac asleep, another job) moves it only halfway
fn next_pace(old: f64, measured: f64) -> f64 {
    ((old + measured) / 2.0).clamp(0.05, 3.0)
}

fn emit<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, stage: &str, pct: u32) {
    let minutes_left = ETA
        .lock()
        .ok()
        .and_then(|eta| eta.get(meeting_id).copied())
        .and_then(|(start, expected)| minutes_left(start.elapsed().as_secs_f64(), expected, pct));
    let _ = app.emit("speakers-progress", SpeakersProgress { meeting_id: meeting_id.into(), stage: stage.into(), progress_percentage: pct, minutes_left });
}

/// Length of a meeting's sound, from the end of its last line (seconds)
async fn sound_seconds(pool: &sqlx::SqlitePool, meeting_id: &str) -> f64 {
    sqlx::query_scalar::<_, Option<f64>>("SELECT CAST(MAX(audio_end_time) AS REAL) FROM transcripts WHERE meeting_id = ?")
        .bind(meeting_id)
        .fetch_one(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(0.0)
}

/// Folder with the two speaker models: bundled with the app, or put next to
/// the other models in the app data folder
pub fn models_dir<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    let candidates = [
        app.path().resource_dir().ok().map(|d| d.join("speaker-models")),
        app.path().app_data_dir().ok().map(|d| d.join("models").join("speakers")),
    ];
    candidates.into_iter().flatten().find(|d| d.join(SEGMENTATION_MODEL).exists() && d.join(EMBEDDING_MODEL).exists())
}

pub(crate) fn pool<R: Runtime>(app: &AppHandle<R>) -> Result<SqlitePool> {
    let state = app.try_state::<AppState>().ok_or_else(|| anyhow!("App state not available"))?;
    Ok(state.db_manager.pool().clone())
}

pub(crate) async fn profiles(pool: &SqlitePool, model: &str) -> Vec<VoiceProfile> {
    // A voice switched off in «Усі збережені» names no one
    sqlx::query("SELECT name, embedding, meetings, role FROM voice_profiles WHERE model = ? AND recognize = 1")
        .bind(model)
        .fetch_all(pool)
        .await
        .map(|rows| {
            rows.iter()
                .map(|r| VoiceProfile {
                    name: r.get("name"),
                    embedding: from_blob(r.get::<Vec<u8>, _>("embedding").as_slice()),
                    meetings: r.get("meetings"),
                    role: r.get("role"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Identifies the embedding model so profiles from another model are not mixed in
pub fn model_id(dir: &Path) -> String {
    std::fs::metadata(dir.join(EMBEDDING_MODEL)).map(|m| format!("emb-{}", m.len())).unwrap_or_else(|_| "emb".into())
}

pub(crate) fn decode_16k(path: &Path) -> Result<Vec<f32>> {
    let decoded = crate::audio::decoder::decode_audio_file(path)?;
    Ok(decoded.to_whisper_format())
}

/// A saved recording is heard as a whole once more, on its own, to find who
/// spoke: its live text need not be complete
pub fn hears_recordings<R: Runtime>(app: &AppHandle<R>) -> bool {
    models_dir(app).is_some()
}

/// Recognises who spoke in a saved meeting and rewrites its transcript by
/// speaker turns.
pub async fn identify<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) -> Result<SpeakersResult> {
    let pool = pool(app)?;
    let models = models_dir(app).ok_or_else(|| anyhow!("Моделі розпізнавання спікерів не знайдено"))?;
    // Held for the whole run: a recording that ends meanwhile leaves the
    // model loaded instead of taking it away between two pieces
    let (engine, _hold) = crate::audio::retranscription::held_whisper(app, None).await?;
    let language = crate::get_language_preference_internal();
    let id = meeting_id.to_string();
    let stop = move || is_stopping(&id);
    let progress = |stage: &str, pct: u32| emit(app, meeting_id, stage, pct);
    match identify_with_stop(&pool, &models, &engine, language.clone(), meeting_id, progress, stop.clone()).await {
        // The model went all the same (another model was loaded, the
        // learning swapped it): load it again and recognise once more
        Err(e) if crate::whisper_engine::is_no_model(&e) && !stop() => {
            warn!("Speaker recognition found the recognition model gone midway; loading it again and recognising once more");
            let (engine, _again) = crate::audio::retranscription::held_whisper(app, None).await?;
            identify_with_stop(&pool, &models, &engine, language, meeting_id, progress, stop).await
        }
        other => other,
    }
}

/// The work of [`identify`], without the app handle (also used by tests)
pub async fn identify_with(
    pool: &SqlitePool,
    models: &Path,
    engine: &crate::whisper_engine::WhisperEngine,
    language: Option<String>,
    meeting_id: &str,
    progress: impl Fn(&str, u32),
) -> Result<SpeakersResult> {
    identify_with_stop(pool, models, engine, language, meeting_id, progress, || false).await
}

/// A call heard by its separate Meet streams (`slots`)
pub(crate) struct StreamCall {
    pub(crate) streams: std::sync::Arc<super::slots::Streams>,
    pub(crate) plan: super::slots::Plan,
    pub(crate) voices: Vec<Vec<f32>>,
}

/// What became of the pieces of speech Whisper heard, for the day journal
/// (times and counts only, never words)
#[derive(Default)]
struct HeardTally {
    pieces: usize,
    words: usize,
    /// Pieces that gave no words in the end: (from, to) in seconds
    silent: Vec<(f64, f64)>,
    /// Heard again from the same sound / from the mix, with words then
    again_same: Vec<(f64, f64)>,
    again_mix: Vec<(f64, f64)>,
    /// Heard again, still next to nothing
    in_vain: Vec<(f64, f64)>,
    /// Whisper got stuck on a phrase: heard whole otherwise / not in the end
    unstuck: Vec<(f64, f64)>,
    stuck: Vec<(f64, f64)>,
    repeats: usize,
}

impl HeardTally {
    fn note(&mut self, from: f64, to: f64, words: usize, how: super::words::Hearing) {
        use super::words::Hearing;
        self.pieces += 1;
        self.words += words;
        if words == 0 {
            self.silent.push((from, to));
        }
        match how {
            Hearing::Once => {}
            Hearing::AgainSame => self.again_same.push((from, to)),
            Hearing::AgainMix => self.again_mix.push((from, to)),
            Hearing::InVain => self.in_vain.push((from, to)),
            Hearing::Unstuck => self.unstuck.push((from, to)),
            Hearing::Stuck => self.stuck.push((from, to)),
        }
    }

    /// «HEARD meeting-…: 45 piece(s) from the call's streams, 1520 word(s);
    /// 2 without words [0:45-1:10 …]; 3 heard again: 2 from the same sound,
    /// 1 from the mix [1:10-1:35 …], 1 in vain [2:00-2:20]; 1 stuck on a phrase:
    /// 1 heard whole otherwise [2:30-2:55], 0 not []; 1 repeat(s) left out»
    fn line(&self, meeting_id: &str, streams: bool) -> String {
        let spans = |v: &[(f64, f64)]| -> String {
            const SHOWN: usize = 12;
            let mut s: Vec<String> = v.iter().take(SHOWN).map(|(a, b)| format!("{}-{}", mmss(*a), mmss(*b))).collect();
            if v.len() > SHOWN {
                s.push(format!("+{}", v.len() - SHOWN));
            }
            format!("[{}]", s.join(" "))
        };
        let mut out = format!(
            "HEARD {meeting_id}: {} piece(s) {}, {} word(s); {} without words {}",
            self.pieces,
            if streams { "from the call's streams" } else { "of the recording" },
            self.words,
            self.silent.len(),
            spans(&self.silent)
        );
        let again = self.again_same.len() + self.again_mix.len() + self.in_vain.len();
        if again > 0 {
            let mut rescued: Vec<(f64, f64)> = self.again_same.iter().chain(&self.again_mix).copied().collect();
            rescued.sort_by(|a, b| a.0.total_cmp(&b.0));
            out.push_str(&format!(
                "; {again} heard again: {} from the same sound, {} from the mix {}, {} in vain {}",
                self.again_same.len(),
                self.again_mix.len(),
                spans(&rescued),
                self.in_vain.len(),
                spans(&self.in_vain)
            ));
        }
        let stuck = self.unstuck.len() + self.stuck.len();
        if stuck > 0 {
            out.push_str(&format!(
                "; {stuck} stuck on a phrase: {} heard whole otherwise {}, {} not {}",
                self.unstuck.len(),
                spans(&self.unstuck),
                self.stuck.len(),
                spans(&self.stuck)
            ));
        }
        if self.repeats > 0 {
            out.push_str(&format!("; {} repeat(s) left out", self.repeats));
        }
        out
    }
}

fn mmss(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl StreamCall {
    /// The speakers and their turns as diarization would give them
    fn diarization(&self) -> Diarization {
        let turns = self
            .plan
            .pieces
            .iter()
            .map(|p| {
                let (start, end) = self.plan.span(p);
                Turn { start, end, speaker: p.speaker }
            })
            .collect();
        Diarization { turns, centroids: self.voices.clone(), speech_s: self.plan.speech_s() }
    }

    /// What Whisper hears: every piece of every stream with its speaker, on
    /// the call recording's clock, and the user's own speech from the mix
    pub(crate) fn segments(&self, mixed: &[f32], levels: Option<&crate::audio::channel_track::ChannelLevels>) -> Vec<(crate::audio::vad::SpeechSegment, bool, Option<String>)> {
        let mut out: Vec<(crate::audio::vad::SpeechSegment, bool, Option<String>)> = Vec::new();
        for p in &self.plan.pieces {
            let samples = super::slots::sound_of(&self.streams, p);
            if samples.len() < 1600 {
                continue;
            }
            let (start, end) = self.plan.span(p);
            out.push((crate::audio::vad::SpeechSegment { samples, start_timestamp_ms: start * 1000.0, end_timestamp_ms: end * 1000.0, confidence: 1.0 }, true, Some(self.plan.key(p.speaker))));
        }
        if let Some(levels) = levels {
            out.extend(super::words::own_speech(mixed, &me_turns(levels)).into_iter().map(|s| (s, false, None)));
        }
        out.sort_by(|a, b| a.0.start_timestamp_ms.total_cmp(&b.0.start_timestamp_ms));
        out
    }

    /// The speaker of a piece: the one kept with its words, the user otherwise
    pub(crate) fn speaker_of(&self, piece: &super::words::PieceWords) -> usize {
        piece.who.as_deref().and_then(|k| self.plan.speaker_of(k)).unwrap_or(ME)
    }
}

/// The call of a recording by its Meet streams, when they were kept and fit
/// it. `step` hears how far the work is (0..1): the streams read, the call's
/// tiles read, the speakers found, then their voices measured piece by piece.
pub(crate) fn stream_call(
    folder: &Path,
    system: &[f32],
    levels: Option<&crate::audio::channel_track::ChannelLevels>,
    embedding_model: &Path,
    step: &dyn Fn(f32),
) -> Option<StreamCall> {
    let secs = system.len() as f64 / 16_000.0;
    let streams = super::slots::for_recording(folder, secs)?;
    step(0.3);
    let call = crate::meet::frames::for_recording(folder, secs)?;
    let start = crate::meet::frames::recording_start_ms(folder)?;
    step(0.4);
    let mut plan = super::slots::plan(&streams, &call, system, levels, start)?;
    step(0.6);
    // About one measurement per piece at most
    let (expected, mut measured) = (plan.pieces.len().max(1) as f32, 0f32);
    let voices = match super::embedding::Embedder::open(embedding_model) {
        Ok(mut embedder) => super::slots::voices(&streams, &mut plan, &mut |s| {
            measured += 1.0;
            step(0.6 + 0.4 * (measured / expected).min(1.0));
            embedder.embed(s).ok().flatten()
        }),
        Err(e) => {
            warn!("Meet streams: the speakers' voices not measured: {e}");
            vec![Vec::new(); plan.names.len()]
        }
    };
    info!("Meet streams: the call is heard stream by stream ({} speaker(s), {} piece(s))", plan.names.len(), plan.pieces.len());
    Some(StreamCall { streams: std::sync::Arc::new(streams), plan, voices })
}

/// The call's turns and the user's own, by start (nothing cut from either)
fn beside(call: &[Turn], me: &[Turn]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = call.iter().chain(me).cloned().collect();
    turns.sort_by(|a, b| a.start.total_cmp(&b.start));
    turns
}

/// How long a just-stopped recording may take to tie its sound folder to the meeting
const FOLDER_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

/// The meeting's sound folder. Right after a recording stops, the meeting can be
/// saved a few seconds before its folder is tied to it (stopped from the Meet
/// window and the main window at once); the run waits for it instead of failing.
/// Only a meeting saved in the last two minutes is waited for: an older one
/// without a folder has no sound.
async fn recording_folder(pool: &SqlitePool, meeting_id: &str, stop: &(impl Fn() -> bool + Send + Sync)) -> Result<String> {
    let waited = std::time::Instant::now();
    loop {
        let row: Option<(Option<String>, String)> =
            sqlx::query_as("SELECT folder_path, CAST(created_at AS TEXT) FROM meetings WHERE id = ?").bind(meeting_id).fetch_optional(pool).await?;
        let (folder, created) = row.unwrap_or((None, String::new()));
        if let Some(folder) = folder.filter(|f| !f.trim().is_empty()) {
            if waited.elapsed().as_secs() >= 1 {
                info!("SPEAKERS the sound folder came after {} s", waited.elapsed().as_secs());
            }
            return Ok(folder);
        }
        let just_saved = chrono::DateTime::parse_from_rfc3339(&created).is_ok_and(|at| (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).num_seconds().abs() <= 120);
        if stop() || !just_saved || waited.elapsed() >= FOLDER_WAIT {
            return Err(anyhow!("Для цього запису немає папки зі звуком"));
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

/// [`identify_with`] that the user can stop: checked between stages, in the
/// voice stage and before every piece of text; nothing is saved when stopped
/// (the transcript and the voices are written together at the very end)
pub async fn identify_with_stop(
    pool: &SqlitePool,
    models: &Path,
    engine: &crate::whisper_engine::WhisperEngine,
    language: Option<String>,
    meeting_id: &str,
    progress: impl Fn(&str, u32),
    stop: impl Fn() -> bool + Send + Sync + Clone + 'static,
) -> Result<SpeakersResult> {
    let started = std::time::Instant::now();
    let pool = pool.clone();
    let models = models.to_path_buf();
    let folder = PathBuf::from(recording_folder(&pool, meeting_id, &stop).await?);
    // This recording's journal takes the lines while the speakers are found
    let _journal = crate::logfile::meeting_scope(&folder);
    let audio_path = crate::audio::retranscription::find_audio_file(&folder)?;
    // Times stored before the call/mix map existed are moved first
    if let Err(e) = super::time_map::migrate(&pool, meeting_id, &folder, |p| decode_16k(p)).await {
        warn!("Could not move the meeting to the mix's timeline: {e}");
    }

    progress("decoding", 5);
    let (mixed, system, levels) = {
        let folder = folder.clone();
        let audio_path = audio_path.clone();
        tokio::task::spawn_blocking(move || -> Result<_> {
            let mixed = decode_16k(&audio_path)?;
            let levels = crate::audio::channel_track::load_levels(&folder);
            let system_path = folder.join(crate::audio::channel_track::SYSTEM_AUDIO_FILE);
            let system = if levels.is_some() && system_path.exists() { decode_16k(&system_path).ok() } else { None };
            Ok((mixed, system, levels))
        })
        .await??
    };
    // No call recording is kept when the call channel had no sound at all
    // (its capture failed from the start): a silent one stands in for it, so
    // the call can still be heard from its Meet streams; when they cannot
    // be used, the meeting is heard from the mix as before
    let (mut system, stand_in) = match system {
        None => match levels.as_ref().and_then(|l| super::slots::silent_call_stand_in(l, mixed.len())) {
            Some(silence) => (Some(silence), true),
            None => (None, false),
        },
        some => (some, false),
    };

    progress("diarizing", 15);
    if stop() {
        return Err(anyhow!(super::diarize::STOPPED));
    }
    // A call whose separate Meet streams were kept is heard stream by stream,
    // its speakers named by Meet itself (`slots`). Not for a text whose words
    // came from the mixed recording: nothing is heard again behind the
    // corrections made in it.
    let text_from_mix = {
        let lines: Vec<String> =
            sqlx::query_scalar("SELECT transcript FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time").bind(meeting_id).fetch_all(&pool).await?;
        super::words::load(&folder).is_some_and(|w| super::words::matches_transcript(&w, &lines) && w.iter().all(|p| p.who.is_none()))
    };
    // The voices take 15 → 30 % either way; what the streams' share of it
    // has shown is not taken back when the call is then heard from the mix
    let mut voices_at = 15u32;
    // A call recording without sound (its capture failed) has no text worth
    // keeping: the streams are heard even behind a text from the mix
    let call_silent = system.as_deref().is_some_and(super::slots::call_silent);
    if call_silent {
        if stand_in {
            warn!("No call recording was kept: its channel had no sound");
        }
        warn!("The call recording has no sound: the call is heard from its Meet streams, if any were kept");
    }
    let by_streams: Option<StreamCall> = match (&system, crate::meet::split_on(&pool).await && (!text_from_mix || call_silent)) {
        (Some(call_sound), true) => {
            let (dir, sound, lv, emb) = (folder.clone(), call_sound.clone(), levels.clone(), models.join(EMBEDDING_MODEL));
            let (tx, rx) = std::sync::mpsc::channel::<f32>();
            let mut job = tokio::task::spawn_blocking(move || {
                stream_call(&dir, &sound, lv.as_ref(), &emb, &|f| {
                    let _ = tx.send(f);
                })
            });
            loop {
                tokio::select! {
                    done = &mut job => break done.ok().flatten(),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(700)) => {
                        let mut f = None;
                        while let Ok(v) = rx.try_recv() {
                            f = Some(v);
                        }
                        if let Some(f) = f {
                            let pct = 15 + (f.clamp(0.0, 1.0) * 15.0) as u32;
                            if pct > voices_at {
                                voices_at = pct;
                                progress("diarizing", pct);
                            }
                        }
                    }
                }
            }
        }
        _ => None,
    };
    if stand_in && by_streams.is_none() {
        system = None;
    }
    if by_streams.is_none() {
        // What the Meet window sent for a recording heard from the mix is
        // not left as it came
        let (dir, secs) = (folder.clone(), mixed.len() as f64 / 16_000.0);
        let _ = tokio::task::spawn_blocking(move || super::slots::settle(&dir, secs)).await;
    }
    let diarization = match &by_streams {
        Some(call) => call.diarization(),
        None => {
            // With the channels kept, the call is diarized alone and the microphone is «Я»
            let seg_model = models.join(super::commands::SEGMENTATION_MODEL);
            let emb_model = models.join(EMBEDDING_MODEL);
            let call_audio = system.clone().unwrap_or_else(|| mixed.clone());
            // Voices: the slow part before the text; its progress goes 15 → 30 %
            let (tx, rx) = std::sync::mpsc::channel::<f32>();
            let stop_voices = stop.clone();
            let mut job = tokio::task::spawn_blocking(move || {
                super::diarize::diarize_cancellable(
                    &call_audio,
                    &seg_model,
                    &emb_model,
                    super::diarize::DEFAULT_CLUSTER_THRESHOLD,
                    &|f| {
                        let _ = tx.send(f);
                    },
                    &stop_voices,
                )
            });
            let from = voices_at.min(30);
            let mut last = from;
            loop {
                tokio::select! {
                    done = &mut job => break done??,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(700)) => {
                        let mut f = None;
                        while let Ok(v) = rx.try_recv() {
                            f = Some(v);
                        }
                        if let Some(f) = f {
                            let pct = from + (f.clamp(0.0, 1.0) * (30 - from) as f32) as u32;
                            if pct > last {
                                last = pct;
                                progress("diarizing", pct);
                            }
                        }
                    }
                }
            }
        }
    };
    let model = model_id(&models);
    // Settings → Пам'ять → «Упізнавати збережені голоси» off: no saved names
    let known_profiles = if voice_recognition_on(&pool).await { profiles(&pool, &model).await } else { Vec::new() };

    // A call held in Protokol's Google Meet window: the voices are told apart
    // by the participant lit as speaking (nothing changes without its frames)
    let mut meet_names: Vec<Option<String>> = Vec::new();
    let mut meet_shared: Vec<bool> = Vec::new();
    let diarization = match (&system, by_streams.is_none() && crate::meet::split_on(&pool).await) {
        (Some(call_sound), true) => {
            let (dir, secs) = (folder.clone(), call_sound.len() as f64 / 16_000.0);
            let frames = tokio::task::spawn_blocking(move || crate::meet::frames::for_recording(&dir, secs)).await.ok().flatten();
            match (frames, crate::meet::frames::recording_start_ms(&folder)) {
                (Some(call), Some(start)) => {
                    let voice_names = match_profiles(&diarization.centroids, &known_profiles);
                    let (sound, lv, d, emb) = (call_sound.clone(), levels.clone(), diarization.clone(), models.join(EMBEDDING_MODEL));
                    type Split = (Diarization, Vec<Option<String>>, Vec<bool>);
                    let done = tokio::task::spawn_blocking(move || -> Result<(super::meet::MeetStatus, Option<Split>)> {
                        match super::meet::plan(&call, start, &sound, lv.as_ref(), &d, &voice_names) {
                            Ok(plan) => {
                                let mut embedder = super::embedding::Embedder::open(&emb)?;
                                let out = super::meet::with_voices(&plan, &sound, &d, &mut |s| embedder.embed(s).ok().flatten());
                                Ok((plan.status.clone(), Some((out, plan.meet_name.clone(), plan.shared.clone()))))
                            }
                            Err(status) => Ok((status, None)),
                        }
                    })
                    .await;
                    match done {
                        Ok(Ok((status, split))) => {
                            super::meet::save_status(&folder, &status);
                            match split {
                                Some((d, names, shared)) => {
                                    meet_names = names;
                                    meet_shared = shared;
                                    d
                                }
                                None => diarization,
                            }
                        }
                        Ok(Err(e)) => {
                            warn!("Meet: voices not split by participant: {e}");
                            diarization
                        }
                        Err(e) => {
                            warn!("Meet: voices not split by participant: {e}");
                            diarization
                        }
                    }
                }
                _ => {
                    let _ = std::fs::remove_file(folder.join(super::meet::STATUS_FILE));
                    diarization
                }
            }
        }
        _ => {
            let _ = std::fs::remove_file(folder.join(super::meet::STATUS_FILE));
            diarization
        }
    };
    if let Some(call) = &by_streams {
        meet_names = call.plan.names.clone();
        meet_shared = vec![false; meet_names.len()];
        super::meet::save_status(&folder, &super::meet::MeetStatus { used: true, accounts: meet_names.iter().flatten().count(), ..Default::default() });
    }
    let meet_name_of = |k: usize| -> Option<String> { meet_names.get(k).cloned().flatten() };

    // The call recording's clock drifts from the mix the player plays: what
    // is found in it is put on the mix's timeline
    let time_map = match &system {
        Some(call) => {
            let (m, c) = (mixed.clone(), call.clone());
            let map = tokio::task::spawn_blocking(move || super::time_map::fit(&m, &c)).await?;
            super::time_map::save(&folder, &map);
            Some(map).filter(|m| !m.is_identity())
        }
        None => None,
    };
    let mut turns: Vec<Turn> = match (&levels, &system) {
        // Heard stream by stream: the user's own speech takes nothing from the call's
        (Some(levels), Some(_)) if by_streams.is_some() => beside(&diarization.turns, &me_turns(levels)),
        (Some(levels), Some(_)) => overlay(&diarization.turns, &me_turns(levels)),
        _ => diarization.turns.clone(),
    };

    // Labels: «Спікер N» numbered by first appearance; known voices get names
    let mut known = match_profiles(&diarization.centroids, &known_profiles);
    // Meet participants: a linked account names its person; a new one is
    // offered by the name on its tile until it is confirmed
    let (name_source, meet_suggested) = super::meet_names::resolve(&pool, &mut known, &meet_names, &meet_shared, &diarization.centroids, &known_profiles).await;
    let role_of = |k: usize| -> Option<String> {
        let name = known.get(k).cloned().flatten()?;
        let name = name.trim_end_matches('?');
        known_profiles.iter().find(|p| p.name == name).and_then(|p| p.role.clone())
    };
    let mut order: Vec<usize> = Vec::new();
    for t in &turns {
        if t.speaker != ME && !order.contains(&t.speaker) {
            order.push(t.speaker);
        }
    }
    // Voices heard for a few seconds only (a remark from the room) are not
    // listed one by one: their lines are shown as «Репліки»
    let short: std::collections::HashSet<usize> =
        short_voices(&order, &diarization.speech_s, &|k| known.get(k).cloned().flatten().is_some() || meet_name_of(k).is_some());
    order.retain(|k| !short.contains(k));
    let label_of = |k: usize| -> String {
        if k == ME {
            return ME_LABEL.to_string();
        }
        let n = order.iter().position(|&o| o == k).unwrap_or(k);
        speaker_label(n)
    };
    let display_of = |k: usize| -> String {
        if k == ME {
            return ME_LABEL.to_string();
        }
        if short.contains(&k) {
            return REMARKS.to_string();
        }
        known.get(k).cloned().flatten().unwrap_or_else(|| label_of(k))
    };

    refresh_speaker_terms(&pool).await;
    // The text of the import with its word times: each word goes to the
    // voice heard then, nothing is transcribed again
    let current: Vec<String> =
        sqlx::query_scalar("SELECT transcript FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time").bind(meeting_id).fetch_all(&pool).await?;
    let mut kept_words = super::words::load(&folder).filter(|w| super::words::matches_transcript(w, &current));
    // Words heard stream by stream whose speaker this call does not have (any
    // more), or whose streams are gone: heard again
    let strangers = |w: &Vec<super::words::PieceWords>| match &by_streams {
        // Words heard from a silent call recording: the call is heard on its streams
        Some(_) if call_silent && w.iter().all(|p| p.who.is_none()) => true,
        Some(call) => w.iter().any(|p| p.who.as_deref().is_some_and(|k| call.plan.speaker_of(k).is_none())),
        None => w.iter().any(|p| p.who.is_some()),
    };
    if kept_words.as_ref().is_some_and(strangers) {
        info!("Words heard stream by stream no longer fit this call's speakers: heard again");
        kept_words = None;
    }
    // An import: its words placed by the sound now, on more threads than the
    // background pass would (nobody is listening yet); any failure keeps them as they are
    if let (Some(words), Some(dir)) = (kept_words.as_mut(), super::aligner::for_processing(&pool, &models).await) {
        if words.iter().any(|p| !p.aligned && !p.words.is_empty()) && !crate::audio::recording_commands::recording_now() {
            progress("aligning", 95);
            let (path, map, stop2, mut taken) = (audio_path.clone(), time_map.clone(), stop.clone(), words.clone());
            let joined = tokio::task::spawn_blocking(move || {
                let Ok(mix) = super::aligner::player_mix(&path) else { return (taken, 0) };
                let n = match super::aligner::Aligner::open_with(&dir, super::aligner::processing_threads()) {
                    Ok(mut a) => super::aligner::align_pieces(&mut a, &mix, &mut taken, map.as_ref(), &|_, _| {}, &|| stop2() || crate::audio::recording_commands::recording_now()),
                    Err(e) => {
                        warn!("Word aligner not available: {e}");
                        0
                    }
                };
                (taken, n)
            })
            .await;
            if let Ok((aligned, n)) = joined {
                if n > 0 {
                    info!("Imported words aligned to the sound in {n} piece(s)");
                    if let Err(e) = super::words::save(&folder, &aligned) {
                        warn!("Could not save word times: {e}");
                    }
                    *words = aligned;
                }
            }
        }
    }
    // A voice heard where the import has no words: those stretches transcribed on their own
    if let Some(words) = kept_words.as_mut() {
        if !stop() && !crate::audio::recording_commands::recording_now() && by_streams.is_none() {
            match super::words::fill_silent_turns(engine, &mixed, words, &turns, language.clone(), &stop).await {
                Ok(0) => {}
                Ok(_) => {
                    if let Err(e) = super::words::save(&folder, words) {
                        warn!("Could not save word times: {e}");
                    }
                }
                Err(e) => warn!("Speech without words not transcribed: {e}"),
            }
        }
    }
    let rows_of = |pieces: &[super::words::PieceWords], turns: &[Turn]| -> Vec<(String, f64, f64, usize)> {
        let rows = match &by_streams {
            Some(call) => super::words::rows_by_piece(pieces, &|p| call.speaker_of(p)),
            None => super::words::assign(pieces, turns),
        };
        rows.into_iter().map(|(t, a, b, k)| (t, a * 1000.0, b * 1000.0, k)).collect()
    };
    let word_rows = kept_words.as_ref().map(|w| rows_of(w, &turns));
    // Once the lines are made again from these word times, they share one timeline
    let one_timeline = kept_words.filter(|w| w.iter().any(|p| !p.heard.is_empty()));
    if word_rows.is_some() {
        info!("Speakers attached to the existing text by word times");
    }
    // Otherwise (a live recording, an edited or re-transcribed text): one
    // pass of Whisper over the recording with word times, as on import,
    // kept for the next time
    let rows: Vec<(String, f64, f64, usize)> = match word_rows {
        Some(rows) => rows,
        None => {
            progress("transcribing", 30);
            // The call and the user's own speech transcribed apart (recordings)
            // (the sound, on the call recording's clock, its speaker when heard on a stream of its own)
            let segments: Vec<(crate::audio::vad::SpeechSegment, bool, Option<String>)> = match &by_streams {
                Some(call) => call.segments(&mixed, levels.as_ref()),
                None => super::words::channel_pieces_tagged(&mixed, system.as_deref(), levels.as_ref())?.into_iter().map(|(s, c)| (s, c, None)).collect(),
            };
            let mut pieces: Vec<super::words::PieceWords> = Vec::new();
            let mut from_call: Vec<bool> = Vec::new();
            // The last text heard from each speaker (the mixed recording is one)
            let mut previous: std::collections::HashMap<Option<String>, String> = std::collections::HashMap::new();
            let mut heard = HeardTally::default();
            for (i, (seg, call, who)) in segments.iter().enumerate() {
                if stop() {
                    return Err(anyhow!(super::diarize::STOPPED));
                }
                if i % 5 == 0 {
                    progress("transcribing", 30 + (65 * i / segments.len().max(1)) as u32);
                }
                let (a, b) = (seg.start_timestamp_ms / 1000.0, seg.end_timestamp_ms / 1000.0);
                // A piece of a call's stream: the mix of the same moment, should the stream give next to nothing
                let mix = (who.is_some() && by_streams.is_some()).then(|| mixed.get(((a * 16_000.0) as usize).min(mixed.len())..((b * 16_000.0) as usize).min(mixed.len()))).flatten();
                let (got, how) = super::words::transcribe_piece_surely(engine, &seg.samples, a, b, language.clone(), mix).await?;
                heard.note(a, b, got.as_ref().map_or(0, |p| p.words.len()), how);
                let Some(mut piece) = got else {
                    continue;
                };
                if crate::ukrainian::hallucination::is_repeated_segment(previous.get(who).map(|t| t.as_str()), &piece.text) {
                    heard.repeats += 1;
                    continue;
                }
                previous.insert(who.clone(), piece.text.clone());
                piece.who = who.clone();
                pieces.push(piece);
                from_call.push(*call);
            }
            info!("{}", heard.line(meeting_id, by_streams.is_some()));
            // Each word placed where it sounds in the recording (a speech
            // model's forced alignment); any failure keeps Whisper's times
            let mut aligned = 0usize;
            let whisper_times: Vec<Vec<f64>> = pieces.iter().map(|p| p.words.iter().map(|w| w.1).collect()).collect();
            if let Some(dir) = super::aligner::for_processing(&pool, &models).await {
                if !crate::audio::recording_commands::recording_now() {
                    progress("aligning", 95);
                    let (path, map, stop2) = (audio_path.clone(), time_map.clone(), stop.clone());
                    let mut taken = pieces.clone();
                    let joined = tokio::task::spawn_blocking(move || {
                        // The player's timeline (the app's decoder drifts from it)
                        let Ok(mix) = super::aligner::player_mix(&path) else { return (taken, 0) };
                        // Nobody is listening yet: more threads than the background pass
                        let n = match super::aligner::Aligner::open_with(&dir, super::aligner::processing_threads()) {
                            Ok(mut a) => Some(super::aligner::align_pieces(&mut a, &mix, &mut taken, map.as_ref(), &|_, _| {}, &|| stop2() || crate::audio::recording_commands::recording_now())),
                            Err(e) => {
                                warn!("Word aligner not available: {e}");
                                None
                            }
                        };
                        (taken, n.unwrap_or(0))
                    })
                    .await;
                    match joined {
                        Ok((back, n)) => {
                            pieces = back;
                            aligned = n;
                        }
                        Err(e) => {
                            // Only a panic gets here: Whisper's times are kept
                            warn!("Word alignment stopped: {e}");
                        }
                    }
                    info!("Words aligned to the sound in {aligned} of {} piece(s)", pieces.len());
                    // The lines are made from these times: one timeline
                    pieces.iter_mut().for_each(|p| p.heard.clear());
                }
            }
            // The call's clock drifts from the mix: its words and voices go on
            // the mix's timeline, but only if that clearly meets the mix's
            // speech better (decided on what was heard, not assumed)
            if let Some(map) = &time_map {
                let mix = mixed.clone();
                let onsets = tokio::task::spawn_blocking(move || super::time_map::speech_onsets(&mix)).await?;
                let better = if aligned * 2 > pieces.len() {
                    // The aligned words show where the call's speech is on the
                    // mix: the map is taken if it brings Whisper's call times closer
                    let (mut raw, mut mapped) = (Vec::new(), Vec::new());
                    for ((p, c), was) in pieces.iter().zip(&from_call).zip(&whisper_times) {
                        if *c && p.aligned {
                            for (w, t) in p.words.iter().zip(was) {
                                raw.push((w.1 - t).abs());
                                mapped.push((w.1 - map.map(*t)).abs());
                            }
                        }
                    }
                    let median = |mut v: Vec<f64>| -> f64 {
                        v.sort_by(|a, b| a.total_cmp(b));
                        v.get(v.len() / 2).copied().unwrap_or(0.0)
                    };
                    let (r, m) = (median(raw.clone()), median(mapped));
                    info!("Call words vs the sound: {r:.2}s as heard, {m:.2}s mapped ({} words)", raw.len());
                    raw.len() >= 20 && m + 0.15 <= r
                } else {
                    let before: Vec<f64> = pieces.iter().flat_map(|p| p.words.iter().map(|w| w.1)).collect();
                    let after: Vec<f64> = pieces.iter().zip(&from_call).flat_map(|(p, c)| p.words.iter().map(move |w| if *c && !p.aligned { map.map(w.1) } else { w.1 })).collect();
                    super::time_map::map_is_better(&onsets, &before, &after)
                };
                let _ = crate::database::repositories::setting::SettingsRepository::set_flag(&pool, &format!("time_map_applied:{meeting_id}"), if better { "new-mapped" } else { "new-mix" }).await;
                if better {
                    for (p, c) in pieces.iter_mut().zip(&from_call) {
                        if *c && !p.aligned {
                            p.start = map.map(p.start);
                            p.end = map.map(p.end);
                            p.words.iter_mut().for_each(|w| w.1 = map.map(w.1));
                        }
                    }
                    let mapped: Vec<Turn> = diarization.turns.iter().map(|t| Turn { start: map.map(t.start), end: map.map(t.end), speaker: t.speaker }).collect();
                    turns = match (&levels, &system) {
                        (Some(levels), Some(_)) if by_streams.is_some() => beside(&mapped, &me_turns(levels)),
                        (Some(levels), Some(_)) => overlay(&mapped, &me_turns(levels)),
                        _ => mapped,
                    };
                }
            }
            // A voice heard where Whisper wrote nothing: transcribed on its own
            if !stop() && by_streams.is_none() {
                if let Err(e) = super::words::fill_silent_turns(engine, &mixed, &mut pieces, &turns, language.clone(), &stop).await {
                    warn!("Speech without words not transcribed: {e}");
                }
            }
            if let Err(e) = super::words::save(&folder, &pieces) {
                warn!("Could not save word times: {e}");
            }
            rows_of(&pieces, &turns)
        }
    };
    if rows.is_empty() {
        return Err(anyhow!("Не вдалося розпізнати мовлення"));
    }

    // Names from what was said (introductions, addresses), as suggestions
    // for voices that have no known name
    let mut turn_texts: Vec<(usize, String)> = Vec::new();
    for (text, _, _, k) in &rows {
        match turn_texts.last_mut() {
            Some((last, t)) if last == k => {
                t.push(' ');
                t.push_str(text);
            }
            _ => turn_texts.push((*k, text.clone())),
        }
    }
    let turns_for_names: Vec<super::names::TurnText> = turn_texts.iter().map(|(k, t)| super::names::TurnText { speaker: *k, text: t }).collect();
    let mut suggested =
        super::names::suggest(&turns_for_names, &|k| k == ME || short.contains(&k) || known.get(k).cloned().flatten().is_some() || meet_suggested.contains_key(&k));
    suggested.extend(meet_suggested.clone());
    info!("Speaker names suggested from the transcript: {}", suggested.len());
    let shown_of = |k: usize| -> String {
        match suggested.get(&k) {
            Some(name) => super::names::unconfirmed(name),
            None => display_of(k),
        }
    };

    // Save: transcript rows with speakers, the meeting's voices
    if stop() {
        return Err(anyhow!(super::diarize::STOPPED));
    }
    progress("saving", 95);
    let segments = crate::audio::common::create_transcript_segments(&rows.iter().map(|(t, s, e, _)| (t.clone(), *s, *e)).collect::<Vec<_>>());
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM transcripts WHERE meeting_id = ?").bind(meeting_id).execute(&mut *tx).await?;
    for (seg, (_, _, _, k)) in segments.iter().zip(&rows) {
        let speaker = shown_of(*k);
        sqlx::query(
            "INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration, speaker) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&seg.id)
        .bind(meeting_id)
        .bind(&seg.text)
        .bind(&seg.timestamp)
        .bind(seg.audio_start_time)
        .bind(seg.audio_end_time)
        .bind(seg.duration)
        .bind(&speaker)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("DELETE FROM meeting_speakers WHERE meeting_id = ?").bind(meeting_id).execute(&mut *tx).await?;
    let mut speakers: Vec<MeetingSpeaker> = Vec::new();
    for &k in &order {
        let name = known.get(k).cloned().flatten();
        let speech = diarization.speech_s.get(k).copied().unwrap_or(0.0);
        sqlx::query(
            "INSERT INTO meeting_speakers (meeting_id, label, name, centroid, speech_seconds, role, suggested, meet_name, name_source) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(meeting_id)
        .bind(label_of(k))
        .bind(&name)
        .bind(to_blob(&diarization.centroids[k]))
        .bind(speech)
        .bind(role_of(k))
        .bind(suggested.get(&k))
        .bind(meet_name_of(k))
        .bind(name_source.get(&k).copied())
        .execute(&mut *tx)
        .await?;
        speakers.push(MeetingSpeaker { label: label_of(k), name, role: role_of(k), suggested: suggested.get(&k).cloned(), speech_seconds: speech, ..Default::default() });
    }
    tx.commit().await?;
    super::live_tail::clear(&folder);
    super::meet_names::seen(&pool, &meet_names, &meet_shared).await;
    if let Some(mut w) = one_timeline {
        w.iter_mut().for_each(|p| p.heard.clear());
        if let Err(e) = super::words::save(&folder, &w) {
            warn!("Could not save word times: {e}");
        }
    }
    // Voices inside lines checked now, while processing (kept with the meeting,
    // so opening it later costs nothing)
    match super::lines::voice_changes(&pool, &models, meeting_id).await {
        Ok(found) => info!("Voice changes inside lines: {}", found.len()),
        Err(e) => warn!("Voice changes not checked: {e}"),
    }
    // A new recognition wrote every line: undo history starts over
    if let Err(e) = super::journal::clear(&pool, meeting_id).await {
        warn!("Could not clear the undo history: {e}");
    }
    // Lines cut or joined by hand, and checked ones, as before
    match super::lines::apply(&pool, meeting_id).await {
        Ok((edits, reviewed)) if edits + reviewed > 0 => info!("Line cuts/joins applied again: {edits}; checked lines: {reviewed}"),
        Ok(_) => {}
        Err(e) => warn!("Could not apply line cuts and checks: {e}"),
    }
    // Lines the user gave to another speaker by hand keep that speaker
    match super::overrides::apply(&pool, meeting_id).await {
        Ok(n) if n > 0 => info!("Speakers set by hand applied again: {n} line(s)"),
        Ok(_) => {}
        Err(e) => warn!("Could not apply speakers set by hand: {e}"),
    }
    if let Err(e) = crate::audio::common::write_transcripts_json(&folder, &segments) {
        warn!("Could not update transcripts.json: {e}");
    }
    let seconds = started.elapsed().as_secs_f64();
    info!("Speakers recognised: {} voice(s), {} piece(s), {:.1}s", speakers.len(), rows.len(), seconds);
    progress("complete", 100);
    // The timeline's waveform, built now in the background (not while recording)
    crate::waveform::build_later(folder.to_path_buf());
    Ok(SpeakersResult { speakers, turns: turns.len(), seconds })
}

/// Settings → Пам'ять → «Упізнавати збережені голоси» (on unless switched off)
pub(crate) async fn voice_recognition_on(pool: &SqlitePool) -> bool {
    crate::database::repositories::setting::SettingsRepository::get_flag(pool, "voice_recognition").await.ok().flatten().as_deref() != Some("off")
}

#[tauri::command]
pub async fn api_voice_recognition_get<R: Runtime>(app: AppHandle<R>) -> Result<bool, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    Ok(voice_recognition_on(&pool).await)
}

#[tauri::command]
pub async fn api_voice_recognition_set<R: Runtime>(app: AppHandle<R>, on: bool) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    crate::database::repositories::setting::SettingsRepository::set_flag(&pool, "voice_recognition", if on { "on" } else { "off" })
        .await
        .map_err(|e| e.to_string())
}

/// Gives a speaker of a meeting a name: the transcript is relabelled and the
/// voice is remembered for later meetings (except for «Я» and «?» names).
pub async fn rename<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, current: &str, name: &str) -> Result<()> {
    let pool = pool(app)?;
    let model = models_dir(app).map(|d| model_id(&d)).unwrap_or_else(|| "emb".into());
    rename_with(&pool, &model, meeting_id, current, name).await
}

/// The work of [`rename`]; `model` identifies the embedding model of profiles
pub async fn rename_with(pool: &SqlitePool, model: &str, meeting_id: &str, current: &str, name: &str) -> Result<()> {
    let name = name.trim().trim_end_matches("(?)").trim_end_matches('?').trim();
    if name.is_empty() || name == current {
        return Ok(());
    }
    let pool = pool.clone();
    // A name given by hand is offered again, even one set aside before
    super::saved::unhide(&pool, name).await?;
    // «Ім'я (?)» is a suggestion of a voice: find it by its suggested name
    let lookup = current.trim_end_matches("(?)").trim();
    sqlx::query("UPDATE transcripts SET speaker = ? WHERE meeting_id = ? AND speaker = ?").bind(name).bind(meeting_id).bind(current).execute(&pool).await?;
    // Which voice is it: by its label or its current name
    let row = sqlx::query("SELECT label, centroid FROM meeting_speakers WHERE meeting_id = ? AND (label = ? OR name = ? OR suggested = ?)")
        .bind(meeting_id)
        .bind(current)
        .bind(current)
        .bind(lookup)
        .fetch_optional(&pool)
        .await?;
    let Some(row) = row else { return Ok(()) };
    let label: String = row.get("label");
    let centroid = from_blob(row.get::<Vec<u8>, _>("centroid").as_slice());
    sqlx::query("UPDATE meeting_speakers SET name = ?, suggested = NULL WHERE meeting_id = ? AND label = ?").bind(name).bind(meeting_id).bind(&label).execute(&pool).await?;
    // A Meet participant's account is this person from now on
    super::meet_names::on_named(&pool, meeting_id, &label, name).await;
    if label == ME_LABEL || centroid.is_empty() || !voice_recognition_on(&pool).await {
        return Ok(());
    }
    save_voice(&pool, model, name, &centroid).await
}

/// Adds one meeting's voice to a person's saved voice (a new person: their first)
pub(crate) async fn save_voice(pool: &SqlitePool, model: &str, name: &str, centroid: &[f32]) -> Result<()> {
    let pool = pool.clone();
    let centroid = centroid.to_vec();
    let existing = sqlx::query("SELECT embedding, meetings FROM voice_profiles WHERE name = ? AND model = ?").bind(name).bind(model).fetch_optional(&pool).await?;
    let (embedding, meetings) = match existing {
        Some(r) => {
            let old = from_blob(r.get::<Vec<u8>, _>("embedding").as_slice());
            let n: i64 = r.get("meetings");
            (updated_embedding(&old, n, &centroid), n + 1)
        }
        None => (centroid, 1),
    };
    sqlx::query(
        "INSERT INTO voice_profiles (name, embedding, model, meetings, updated_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(name) DO UPDATE SET embedding = excluded.embedding, model = excluded.model, meetings = excluded.meetings, updated_at = excluded.updated_at",
    )
    .bind(name)
    .bind(to_blob(&embedding))
    .bind(model)
    .bind(meetings)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&pool)
    .await?;
    info!("Voice profile saved ({} meeting(s))", meetings);
    Ok(())
}

static STOPPING: once_cell::sync::Lazy<std::sync::Mutex<std::collections::HashSet<String>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

fn is_stopping(meeting_id: &str) -> bool {
    STOPPING.lock().map(|s| s.contains(meeting_id)).unwrap_or(false)
}

/// Stops speaker recognition of a meeting; automatic recognition will not
/// start it again (the user can start it from «Спікери»)
#[tauri::command]
pub async fn stop_speaker_recognition<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<(), String> {
    if let Ok(mut s) = STOPPING.lock() {
        s.insert(meeting_id.clone());
    }
    let pool = pool(&app).map_err(|e| e.to_string())?;
    crate::database::repositories::setting::SettingsRepository::set_flag(&pool, &format!("speakers_auto_stopped:{meeting_id}"), "1")
        .await
        .map_err(|e| e.to_string())
}

static RUNNING: once_cell::sync::Lazy<std::sync::Mutex<std::collections::HashSet<String>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// A speaker recognition run is going on, for any meeting
pub(crate) fn any_running() -> bool {
    RUNNING.lock().map(|r| !r.is_empty()).unwrap_or(false)
}

#[derive(Debug, Clone, Serialize)]
struct SpeakersDone {
    meeting_id: String,
    ok: bool,
    error: Option<String>,
    speakers: usize,
    suggested: usize,
}

/// Starts speaker recognition in the background; progress comes as
/// «speakers-progress» events and the end as «speakers-done»
#[tauri::command]
pub async fn start_speaker_recognition<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<(), String> {
    {
        let mut running = RUNNING.lock().map_err(|e| e.to_string())?;
        if !running.insert(meeting_id.clone()) {
            return Ok(());
        }
    }
    // A new start (by hand or automatic) clears an earlier «Зупинити»
    if let Ok(mut s) = STOPPING.lock() {
        s.remove(&meeting_id);
    }
    if let Ok(pool) = pool(&app) {
        let _ = sqlx::query("DELETE FROM app_flags WHERE key = ?").bind(format!("speakers_auto_stopped:{meeting_id}")).execute(&pool).await;
    }
    tauri::async_runtime::spawn(async move {
        let started = std::time::Instant::now();
        let (sound, pace) = match pool(&app) {
            Ok(pool) => {
                let pace = crate::database::repositories::setting::SettingsRepository::get_flag(&pool, PACE_FLAG)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|p| p.is_finite() && *p > 0.0)
                    .unwrap_or(DEFAULT_PACE);
                (sound_seconds(&pool, &meeting_id).await, pace)
            }
            Err(_) => (0.0, DEFAULT_PACE),
        };
        if let Ok(mut eta) = ETA.lock() {
            eta.insert(meeting_id.clone(), (started, sound * pace));
        }
        let result = identify(&app, &meeting_id).await;
        if let Ok(mut eta) = ETA.lock() {
            eta.remove(&meeting_id);
        }
        // This Mac's pace, for the next meeting's estimate (meetings of a
        // minute or more; a run cut short says nothing)
        if result.is_ok() && sound >= 60.0 {
            if let Ok(pool) = pool(&app) {
                let measured = started.elapsed().as_secs_f64() / sound;
                let _ = crate::database::repositories::setting::SettingsRepository::set_flag(&pool, PACE_FLAG, &format!("{:.3}", next_pace(pace, measured))).await;
            }
        }
        // Marked done only when it finished: a run cut short (the app was
        // closed) starts again next time the meeting is opened
        if result.is_ok() {
            if let Ok(pool) = pool(&app) {
                let _ = crate::database::repositories::setting::SettingsRepository::set_flag(&pool, &format!("speakers_auto_done:{meeting_id}"), "1").await;
            }
        }
        if let Ok(mut running) = RUNNING.lock() {
            running.remove(&meeting_id);
        }
        if let Ok(mut s) = STOPPING.lock() {
            s.remove(&meeting_id);
        }
        let done = match result {
            Ok(r) => SpeakersDone {
                meeting_id: meeting_id.clone(),
                ok: true,
                error: None,
                speakers: r.speakers.len(),
                suggested: r.speakers.iter().filter(|s| s.suggested.is_some()).count(),
            },
            Err(e) => {
                warn!("Speaker recognition failed: {e}");
                SpeakersDone { meeting_id: meeting_id.clone(), ok: false, error: Some(e.to_string()), speakers: 0, suggested: 0 }
            }
        };
        let ready = done.ok.then(|| done.suggested);
        let _ = app.emit("speakers-done", done);
        if ready.is_none() {
            finish_text(&app, &meeting_id).await;
        }
        if let Some(unsure) = ready {
            if let Ok(pool) = pool(&app) {
                let title: Option<String> = sqlx::query_scalar("SELECT title FROM meetings WHERE id = ?")
                    .bind(&meeting_id)
                    .fetch_optional(&pool)
                    .await
                    .ok()
                    .flatten();
                if let Some(title) = title {
                    crate::notifications::commands::notify_when_behind(
                        &app,
                        crate::notifications::types::Notification::transcript_ready(&title, unsure),
                    )
                    .await;
                }
            }
        }
    });
    Ok(())
}

/// The end of a recording is not waited for by its live text; when the
/// speakers were not found, that end is heard on its own (`live_tail`)
async fn finish_text<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) {
    let Ok(pool) = pool(app) else { return };
    let Some(folder) = folder_with_tail(&pool, meeting_id).await else { return };
    // Once at a time, however often the meeting is opened meanwhile
    let key = format!("end of the text:{meeting_id}");
    if !RUNNING.lock().map(|mut r| r.insert(key.clone())).unwrap_or(false) {
        return;
    }
    let done = async {
        let (engine, _hold) = crate::audio::retranscription::held_whisper(app, None).await?;
        super::live_tail::finish(&pool, &engine, crate::get_language_preference_internal(), meeting_id, &folder).await
    };
    let done = done.await;
    if let Ok(mut running) = RUNNING.lock() {
        running.remove(&key);
    }
    match done {
        Ok(0) => {}
        Ok(_) => {
            let _ = app.emit("transcript-finished", serde_json::json!({ "meeting_id": meeting_id }));
        }
        Err(e) => warn!("The end of the text was not heard: {e}"),
    }
}

/// The sound folder of a meeting whose text is missing its end
async fn folder_with_tail(pool: &SqlitePool, meeting_id: &str) -> Option<PathBuf> {
    let folder: Option<String> = sqlx::query_scalar("SELECT folder_path FROM meetings WHERE id = ?").bind(meeting_id).fetch_optional(pool).await.ok().flatten().flatten();
    folder.map(PathBuf::from).filter(|f| super::live_tail::pending(f).is_some())
}

/// Setting: write the meeting's document on its own after speaker
/// recognition (off by default)
#[tauri::command]
pub async fn get_auto_document<R: Runtime>(app: AppHandle<R>) -> bool {
    let Ok(pool) = pool(&app) else { return false };
    crate::database::repositories::setting::SettingsRepository::get_flag(&pool, "auto_document_after_speakers").await.ok().flatten().as_deref() == Some("1")
}

#[tauri::command]
pub async fn set_auto_document<R: Runtime>(app: AppHandle<R>, enabled: bool) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    crate::database::repositories::setting::SettingsRepository::set_flag(&pool, "auto_document_after_speakers", if enabled { "1" } else { "0" })
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn speaker_recognition_running(meeting_id: String) -> bool {
    RUNNING.lock().map(|r| r.contains(&meeting_id)).unwrap_or(false)
}

/// Whether to recognise speakers on its own for this meeting: "run",
/// "needs_models" (ask once to download), or "skip" (done before, already
/// has speakers, or a meeting from before automatic recognition)
#[tauri::command]
pub async fn speaker_auto_status<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<String, String> {
    use crate::database::repositories::setting::SettingsRepository;
    let pool = pool(&app).map_err(|e| e.to_string())?;
    // Automatic recognition starts with this version: older meetings are left alone
    let since = match SettingsRepository::get_flag(&pool, "speakers_auto_since").await.map_err(|e| e.to_string())? {
        Some(v) => v,
        None => {
            let now = chrono::Utc::now().to_rfc3339();
            SettingsRepository::set_flag(&pool, "speakers_auto_since", &now).await.map_err(|e| e.to_string())?;
            now
        }
    };
    let created: Option<String> = sqlx::query_scalar("SELECT created_at FROM meetings WHERE id = ?").bind(&meeting_id).fetch_optional(&pool).await.map_err(|e| e.to_string())?;
    let Some(created) = created else { return Ok("skip".into()) };
    let newer = match (chrono::DateTime::parse_from_rfc3339(&created), chrono::DateTime::parse_from_rfc3339(&since)) {
        // Meetings from the day before the update too (e.g. an import just before)
        (Ok(c), Ok(s)) => c >= s - chrono::Duration::days(1),
        _ => false,
    };
    let done = SettingsRepository::get_flag(&pool, &format!("speakers_auto_done:{meeting_id}")).await.map_err(|e| e.to_string())?.is_some();
    // The user stopped it: do not start it again on its own
    if SettingsRepository::get_flag(&pool, &format!("speakers_auto_stopped:{meeting_id}")).await.map_err(|e| e.to_string())?.is_some() {
        // Closed before the end of its text was heard: that is done now
        let (app, id) = (app.clone(), meeting_id.clone());
        tauri::async_runtime::spawn(async move { finish_text(&app, &id).await });
        return Ok("skip".into());
    }
    let has: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM meeting_speakers WHERE meeting_id = ?").bind(&meeting_id).fetch_one(&pool).await.map_err(|e| e.to_string())?;
    // «Done» without any voices saved means a run was cut short (older
    // versions marked it at the start): run again
    let finished = done && has > 0;
    if !newer || finished || has > 0 {
        return Ok("skip".into());
    }
    Ok(if models_dir(&app).is_some() { "run".into() } else { "needs_models".into() })
}

#[tauri::command]
pub async fn identify_speakers<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<SpeakersResult, String> {
    identify(&app, &meeting_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn rename_speaker<R: Runtime>(app: AppHandle<R>, meeting_id: String, current: String, name: String) -> Result<(), String> {
    let p = pool(&app).map_err(|e| e.to_string())?;
    let label = format!("ім'я: {}", name.trim());
    let result = crate::speakers::journal::journaled(&p, &meeting_id, &label, || async { rename(&app, &meeting_id, &current, &name).await.map_err(|e| e.to_string()) }).await;
    refresh_speaker_terms(&p).await;
    result
}

#[tauri::command]
pub async fn speaker_models_available<R: Runtime>(app: AppHandle<R>) -> bool {
    models_dir(&app).is_some()
}

/// A meeting's voices with what helps to tell them apart: talk time, first
/// appearance, first lines and a clip, most talkative first
pub async fn speakers_of(pool: &SqlitePool, meeting_id: &str) -> Result<Vec<MeetingSpeaker>> {
    let rows = sqlx::query("SELECT label, name, role, suggested, meet_name, name_source FROM meeting_speakers WHERE meeting_id = ?").bind(meeting_id).fetch_all(pool).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let label: String = r.get("label");
        let name: Option<String> = r.get("name");
        let role: Option<String> = r.get("role");
        let suggested: Option<String> = r.get("suggested");
        let shown = name.clone().or_else(|| suggested.as_deref().map(super::names::unconfirmed)).unwrap_or_else(|| label.clone());
        let lines = sqlx::query("SELECT transcript, audio_start_time, audio_end_time FROM transcripts WHERE meeting_id = ? AND speaker = ? ORDER BY audio_start_time")
            .bind(meeting_id)
            .bind(&shown)
            .fetch_all(pool)
            .await?;
        let mut sp = MeetingSpeaker { label, name, role, suggested, meet_name: r.get("meet_name"), name_source: r.get("name_source"), ..Default::default() };
        let mut longest = (0.0f64, 0.0f64, 0.0f64);
        for l in &lines {
            let (a, b): (Option<f64>, Option<f64>) = (l.get("audio_start_time"), l.get("audio_end_time"));
            let (Some(a), Some(b)) = (a, b) else { continue };
            sp.speech_seconds += (b - a).max(0.0);
            sp.first_seconds.get_or_insert(a);
            if b - a > longest.0 {
                longest = (b - a, a, b);
            }
            if sp.samples.len() < 3 {
                let text: String = l.get("transcript");
                let short: String = text.chars().take(160).collect();
                sp.samples.push(if text.chars().count() > 160 { format!("{short}…") } else { short });
            }
        }
        if longest.0 > 0.0 {
            // The middle of the longest stretch: the voice is settled there
            let start = longest.1 + ((longest.0 - CLIP_S) / 2.0).max(0.0);
            sp.clip_start = Some(start);
            sp.clip_end = Some((start + CLIP_S).min(longest.2));
        }
        // A voice with no recognised words is nothing to name
        if !sp.samples.is_empty() {
            out.push(sp);
        }
    }
    out.sort_by(|a, b| b.speech_seconds.total_cmp(&a.speech_seconds));
    Ok(out)
}

/// Joins two voices of a meeting that are one person: `merge` becomes `keep`
pub async fn merge_with(pool: &SqlitePool, meeting_id: &str, keep: &str, merge: &str) -> Result<()> {
    if keep == merge {
        return Ok(());
    }
    let row = |who: &str| {
        sqlx::query("SELECT label, name, centroid, speech_seconds, meet_name FROM meeting_speakers WHERE meeting_id = ? AND (label = ? OR name = ?)")
            .bind(meeting_id.to_string())
            .bind(who.to_string())
            .bind(who.to_string())
    };
    let a = row(keep).fetch_optional(pool).await?.ok_or_else(|| anyhow!("Спікера {keep} не знайдено"))?;
    let b = row(merge).fetch_optional(pool).await?.ok_or_else(|| anyhow!("Спікера {merge} не знайдено"))?;
    let (la, lb): (String, String) = (a.get("label"), b.get("label"));
    let shown_a: String = a.get::<Option<String>, _>("name").unwrap_or_else(|| la.clone());
    let shown_b: String = b.get::<Option<String>, _>("name").unwrap_or_else(|| lb.clone());
    let (ca, cb) = (from_blob(a.get::<Vec<u8>, _>("centroid").as_slice()), from_blob(b.get::<Vec<u8>, _>("centroid").as_slice()));
    let (sa, sb): (f64, f64) = (a.get("speech_seconds"), b.get("speech_seconds"));
    let centroid = if ca.len() == cb.len() && !ca.is_empty() {
        let (wa, wb) = (sa.max(1.0) as f32, sb.max(1.0) as f32);
        let mut v: Vec<f32> = ca.iter().zip(&cb).map(|(x, y)| (x * wa + y * wb) / (wa + wb)).collect();
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if n > 0.0 {
            v.iter_mut().for_each(|x| *x /= n);
        }
        v
    } else {
        ca
    };
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE transcripts SET speaker = ? WHERE meeting_id = ? AND speaker = ?").bind(&shown_a).bind(meeting_id).bind(&shown_b).execute(&mut *tx).await?;
    sqlx::query("UPDATE meeting_speakers SET centroid = ?, speech_seconds = ? WHERE meeting_id = ? AND label = ?")
        .bind(to_blob(&centroid))
        .bind(sa + sb)
        .bind(meeting_id)
        .bind(&la)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM meeting_speakers WHERE meeting_id = ? AND label = ?").bind(meeting_id).bind(&lb).execute(&mut *tx).await?;
    // A Meet participant's voice joined to a named one: the account is that
    // person's from now on (as naming the voice would make it)
    let (meet_a, meet_b): (Option<String>, Option<String>) = (a.get("meet_name"), b.get("meet_name"));
    if meet_a.is_none() && meet_b.is_some() {
        sqlx::query("UPDATE meeting_speakers SET meet_name = ? WHERE meeting_id = ? AND label = ?").bind(&meet_b).bind(meeting_id).bind(&la).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    if let (Some(name), Some(meet)) = (a.get::<Option<String>, _>("name"), meet_b.as_deref()) {
        if meet_a.as_deref().is_none_or(|m| m == meet) {
            super::meet_names::on_named(pool, meeting_id, &la, &name).await;
        } else {
            super::meet_names::link_account_of(pool, meet, &name).await;
        }
    }
    info!("Merged two voices of a meeting");
    Ok(())
}

/// Sets the role of a meeting's voice; a named voice keeps it in its profile
pub async fn set_role_with(pool: &SqlitePool, meeting_id: &str, current: &str, role: &str) -> Result<()> {
    let role = role.trim();
    let role = (!role.is_empty()).then_some(role);
    sqlx::query("UPDATE meeting_speakers SET role = ? WHERE meeting_id = ? AND (label = ? OR name = ?)")
        .bind(role)
        .bind(meeting_id)
        .bind(current)
        .bind(current)
        .execute(pool)
        .await?;
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM meeting_speakers WHERE meeting_id = ? AND (label = ? OR name = ?)")
        .bind(meeting_id)
        .bind(current)
        .bind(current)
        .fetch_optional(pool)
        .await?
        .flatten();
    if let Some(name) = name {
        sqlx::query("UPDATE voice_profiles SET role = ? WHERE name = ?").bind(role).bind(name).execute(pool).await?;
    }
    Ok(())
}

/// Facts for the meeting document: regular participants (named voices heard
/// in at least two meetings) and roles of this meeting's voices
pub async fn meeting_facts(pool: &SqlitePool, meeting_id: &str) -> String {
    let regulars: Vec<String> = sqlx::query_scalar("SELECT name FROM voice_profiles WHERE meetings >= 2 AND name NOT IN (SELECT name FROM hidden_speaker_names) ORDER BY name")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let roles: Vec<(Option<String>, String, Option<String>)> = sqlx::query_as("SELECT name, label, role FROM meeting_speakers WHERE meeting_id = ? AND role IS NOT NULL AND role != ''")
        .bind(meeting_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let mut facts = String::new();
    if !regulars.is_empty() {
        facts.push_str(&format!("\nПостійні учасники: {}.", regulars.join(", ")));
    }
    let roles: Vec<String> = roles
        .into_iter()
        .filter_map(|(name, label, role)| Some(format!("{} — {}", name.unwrap_or(label), role?)))
        .collect();
    if !roles.is_empty() {
        facts.push_str(&format!("\nРолі: {}.", roles.join("; ")));
    }
    facts
}

/// A suggested name was wrong: the voice goes back to «Спікер N»
pub async fn reject_suggestion_with(pool: &SqlitePool, meeting_id: &str, current: &str) -> Result<()> {
    let lookup = current.trim_end_matches("(?)").trim();
    let label: Option<String> = sqlx::query_scalar("SELECT label FROM meeting_speakers WHERE meeting_id = ? AND suggested = ?")
        .bind(meeting_id)
        .bind(lookup)
        .fetch_optional(pool)
        .await?;
    let Some(label) = label else { return Ok(()) };
    sqlx::query("UPDATE transcripts SET speaker = ? WHERE meeting_id = ? AND speaker = ?").bind(&label).bind(meeting_id).bind(current).execute(pool).await?;
    sqlx::query("UPDATE meeting_speakers SET suggested = NULL WHERE meeting_id = ? AND label = ?").bind(meeting_id).bind(&label).execute(pool).await?;
    Ok(())
}

#[tauri::command]
pub async fn reject_speaker_suggestion<R: Runtime>(app: AppHandle<R>, meeting_id: String, current: String) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    reject_suggestion_with(&pool, &meeting_id, &current).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_speaker_role<R: Runtime>(app: AppHandle<R>, meeting_id: String, current: String, role: String) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    let result = crate::speakers::journal::journaled(&pool, &meeting_id, "роль", || async { set_role_with(&pool, &meeting_id, &current, &role).await.map_err(|e| e.to_string()) }).await;
    refresh_speaker_terms(&pool).await;
    result
}

#[tauri::command]
pub async fn get_meeting_speakers<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<Vec<MeetingSpeaker>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    speakers_of(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

/// Confirmed names and roles go into Whisper's prompt (see
/// `ukrainian::glossary_terms`): nicknames are recognised better next time
pub async fn refresh_speaker_terms(pool: &SqlitePool) {
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT name, role FROM voice_profiles WHERE name NOT IN (SELECT name FROM hidden_speaker_names) ORDER BY meetings DESC, updated_at DESC").fetch_all(pool).await.unwrap_or_default();
    let mut terms: Vec<String> = Vec::new();
    for (name, role) in rows {
        terms.push(name);
        if let Some(role) = role {
            terms.push(role);
        }
    }
    crate::ukrainian::set_speaker_terms(terms);
}

/// A place where one voice's lines probably hold another person: a report
/// closed («…в мене все») and a new one opened («Доброго ранку…») by the same
/// voice
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OtherVoice {
    pub speaker: String,
    pub from_seconds: f64,
    pub to_seconds: f64,
    pub preview: String,
}

fn other_voices_in(rows: &[(String, Option<String>, f64, f64)]) -> Vec<OtherVoice> {
    let mut out = Vec::new();
    for i in 1..rows.len() {
        let (text, speaker, start, _) = &rows[i];
        let Some(who) = speaker.as_ref() else { continue };
        if rows[i - 1].1.as_ref() != Some(who) || !crate::summary::materials::opens_new_report(&rows[i - 1].0, text) {
            continue;
        }
        let end = rows[i..].iter().take_while(|r| r.1.as_ref() == Some(who)).last().map(|r| r.3).unwrap_or(*start);
        out.push(OtherVoice { speaker: who.clone(), from_seconds: *start, to_seconds: end, preview: text.chars().take(120).collect() });
    }
    out
}

pub async fn other_voices_of(pool: &SqlitePool, meeting_id: &str) -> Result<Vec<OtherVoice>> {
    let rows: Vec<(String, Option<String>, Option<f64>, Option<f64>)> =
        sqlx::query_as("SELECT transcript, speaker, audio_start_time, audio_end_time FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time")
            .bind(meeting_id)
            .fetch_all(pool)
            .await?;
    let rows: Vec<(String, Option<String>, f64, f64)> = rows.into_iter().map(|(t, s, a, b)| (t, s, a.unwrap_or(0.0), b.or(a).unwrap_or(0.0))).collect();
    Ok(other_voices_in(&rows))
}

/// Gives the lines of `speaker` from `from_seconds` (until another voice
/// speaks) a new voice label («Спікер N»), to be named in «Спікери»
pub async fn split_off_voice(pool: &SqlitePool, meeting_id: &str, speaker: &str, from_seconds: f64) -> Result<String> {
    let rows: Vec<(String, Option<String>, Option<f64>, Option<f64>)> =
        sqlx::query_as("SELECT id, speaker, audio_start_time, audio_end_time FROM transcripts WHERE meeting_id = ? AND audio_start_time >= ? ORDER BY audio_start_time")
            .bind(meeting_id)
            .bind(from_seconds - 0.01)
            .fetch_all(pool)
            .await?;
    let ids: Vec<(String, f64)> = rows
        .into_iter()
        .take_while(|(_, s, _, _)| s.as_deref() == Some(speaker))
        .map(|(id, _, a, b)| (id, (b.unwrap_or(0.0) - a.unwrap_or(0.0)).max(0.0)))
        .collect();
    if ids.is_empty() {
        return Err(anyhow!("Рядків цього голосу з {from_seconds:.0} с не знайдено"));
    }
    let labels: Vec<String> = sqlx::query_scalar("SELECT label FROM meeting_speakers WHERE meeting_id = ?").bind(meeting_id).fetch_all(pool).await?;
    let next = labels.iter().filter_map(|l| l.strip_prefix("Спікер ").and_then(|n| n.parse::<usize>().ok())).max().unwrap_or(0) + 1;
    let label = format!("Спікер {next}");
    let mut tx = pool.begin().await?;
    for (id, _) in &ids {
        sqlx::query("UPDATE transcripts SET speaker = ? WHERE id = ?").bind(&label).bind(id).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO meeting_speakers (meeting_id, label, name, centroid, speech_seconds) VALUES (?, ?, NULL, ?, ?)")
        .bind(meeting_id)
        .bind(&label)
        .bind(Vec::<u8>::new())
        .bind(ids.iter().map(|(_, d)| d).sum::<f64>())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(label)
}

#[tauri::command]
pub async fn get_other_voices<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<Vec<OtherVoice>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    other_voices_of(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn split_speaker_voice<R: Runtime>(app: AppHandle<R>, meeting_id: String, speaker: String, from_seconds: f64) -> Result<String, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    crate::speakers::journal::journaled(&pool, &meeting_id, "розділення голосу", || async { split_off_voice(&pool, &meeting_id, &speaker, from_seconds).await.map_err(|e| e.to_string()) }).await
}

/// Roles already given to voices («S1», «керівник»…), for the meeting-type
/// editor: parts can start at a speaker with one of these roles
#[tauri::command]
pub async fn get_speaker_roles<R: Runtime>(app: AppHandle<R>) -> Result<Vec<String>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    let roles: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT role FROM (SELECT role FROM voice_profiles UNION SELECT role FROM meeting_speakers) WHERE role IS NOT NULL AND TRIM(role) <> '' ORDER BY role",
    )
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(roles)
}

/// Voices of a meeting that may be one person, for «Об'єднати / Ні»
#[tauri::command]
pub async fn get_likely_same_speakers<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<Vec<LikelySame>, String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    likely_same_of(&pool, &meeting_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn merge_speakers<R: Runtime>(app: AppHandle<R>, meeting_id: String, keep: String, merge: String) -> Result<(), String> {
    let pool = pool(&app).map_err(|e| e.to_string())?;
    crate::speakers::journal::journaled(&pool, &meeting_id, "об'єднання голосів", || async { merge_with(&pool, &meeting_id, &keep, &merge).await.map_err(|e| e.to_string()) }).await
}

#[cfg(test)]
mod identify_only {
    /// Speaker recognition alone on a COPY of the app database (no renames
    /// or merges): PROTOKOL_SPEAKERS_DB, PROTOKOL_SPEAKERS_MODELS, PROTOKOL_SPEAKERS_MEETING
    #[tokio::test]
    #[ignore = "needs a database copy, a recording and the models"]
    async fn identify_only_on_a_database_copy() {
        let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Info).try_init();
        let db = std::env::var("PROTOKOL_SPEAKERS_DB").unwrap();
        let models = std::path::PathBuf::from(std::env::var("PROTOKOL_SPEAKERS_MODELS").unwrap());
        let meeting = std::env::var("PROTOKOL_SPEAKERS_MEETING").unwrap();
        let manager = crate::database::manager::DatabaseManager::new(&db, "/nonexistent-backend.db").await.unwrap();
        let pool = manager.pool().clone();
        let data_dir = dirs::data_dir().unwrap().join(crate::identity::IDENTIFIER);
        crate::ukrainian::init_glossary(&data_dir);
        let engine = crate::whisper_engine::WhisperEngine::new_with_models_dir(Some(data_dir.join("models"))).unwrap();
        engine.discover_models().await.unwrap();
        engine.load_model(crate::config::DEFAULT_WHISPER_MODEL).await.unwrap();
        let r = super::identify_with(&pool, &models, &engine, Some("uk".into()), &meeting, |_, _| {}).await.unwrap();
        let others = super::other_voices_of(&pool, &meeting).await.unwrap();
        println!("IDENTIFY {} speakers, {} turns, {:.1}s; possible other voices: {}", r.speakers.len(), r.turns, r.seconds, others.len());
    }
}

#[cfg(test)]
mod other_voice_tests {
    #[tokio::test]
    async fn a_second_report_in_one_voice_is_found_and_split_off() {
        let rows = vec![
            ("Доброго ранку. Склад без змін. Дякую, в мене все.".to_string(), Some("Спікер 2".to_string()), 10.0, 30.0),
            ("Доброго ранку, шановні колеги. Зв'язок працює.".to_string(), Some("Спікер 2".to_string()), 31.0, 50.0),
            ("Завтра перевіримо генератор.".to_string(), Some("Спікер 2".to_string()), 51.0, 60.0),
            ("Дякую.".to_string(), Some("Я".to_string()), 61.0, 62.0),
        ];
        let found = super::other_voices_in(&rows);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].from_seconds, found[0].to_seconds), (31.0, 60.0));

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("t.sqlite");
        let manager = crate::database::manager::DatabaseManager::new(db.to_str().unwrap(), "/nonexistent-backend.db").await.unwrap();
        let pool = manager.pool().clone();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES ('m1', 'Тест', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO meeting_speakers (meeting_id, label, centroid, speech_seconds) VALUES ('m1', 'Спікер 2', x'', 50)").execute(&pool).await.unwrap();
        for (i, (text, who, a, b)) in rows.iter().enumerate() {
            sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, speaker) VALUES (?, 'm1', ?, 'x', ?, ?, ?)")
                .bind(format!("t{i}"))
                .bind(text)
                .bind(a)
                .bind(b)
                .bind(who)
                .execute(&pool)
                .await
                .unwrap();
        }
        let label = super::split_off_voice(&pool, "m1", "Спікер 2", 31.0).await.unwrap();
        assert_eq!(label, "Спікер 3");
        let moved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcripts WHERE speaker = 'Спікер 3'").fetch_one(&pool).await.unwrap();
        assert_eq!(moved, 2);
        assert!(super::other_voices_of(&pool, "m1").await.unwrap().is_empty());
    }
}

#[cfg(test)]
mod short_voice_tests {
    #[test]
    fn short_unknown_voices_are_remarks() {
        let speech = [120.0, 4.0, 9.5, 30.0, 2.0];
        let short = super::short_voices(&[0, 1, 2, 3, 4], &speech, &|k| k == 4);
        let mut v: Vec<_> = short.into_iter().collect();
        v.sort();
        // Voice 4 is short but known by its profile: listed
        assert_eq!(v, vec![1, 2]);
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_journal_says_which_pieces_gave_no_words_without_any_words() {
        use super::super::words::Hearing;
        use super::HeardTally;
        let mut t = HeardTally::default();
        t.note(10.0, 35.0, 60, Hearing::Once);
        t.note(45.0, 70.0, 0, Hearing::InVain);
        t.note(70.0, 95.0, 55, Hearing::AgainSame);
        t.note(95.0, 120.0, 48, Hearing::AgainMix);
        t.note(125.0, 126.0, 0, Hearing::Once);
        t.repeats = 1;
        let line = t.line("meeting-1", true);
        assert_eq!(
            line,
            "HEARD meeting-1: 5 piece(s) from the call's streams, 163 word(s); 2 without words [0:45-1:10 2:05-2:06]; \
             3 heard again: 1 from the same sound, 1 from the mix [1:10-1:35 1:35-2:00], 1 in vain [0:45-1:10]; 1 repeat(s) left out"
        );
        let mut stuck = HeardTally::default();
        stuck.note(150.0, 175.0, 61, Hearing::Unstuck);
        stuck.note(200.0, 212.0, 9, Hearing::Stuck);
        assert_eq!(
            stuck.line("meeting-3", true),
            "HEARD meeting-3: 2 piece(s) from the call's streams, 70 word(s); 0 without words []; \
             2 stuck on a phrase: 1 heard whole otherwise [2:30-2:55], 1 not [3:20-3:32]"
        );
        let mut quiet = HeardTally::default();
        quiet.note(0.0, 3.0, 4, Hearing::Once);
        assert_eq!(quiet.line("meeting-2", false), "HEARD meeting-2: 1 piece(s) of the recording, 4 word(s); 0 without words []");
    }
    /// Runs speaker recognition, a rename and the profile match on a COPY of
    /// the app database. PROTOKOL_SPEAKERS_DB = copied meeting_minutes.sqlite,
    /// PROTOKOL_SPEAKERS_MODELS = folder with the two models,
    /// PROTOKOL_SPEAKERS_MEETING = meeting id.
    #[tokio::test]
    #[ignore = "needs a database copy, a recording and the models"]
    async fn identify_on_a_database_copy() {
        let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Info).try_init();
        let db = std::env::var("PROTOKOL_SPEAKERS_DB").unwrap();
        let models = std::path::PathBuf::from(std::env::var("PROTOKOL_SPEAKERS_MODELS").unwrap());
        let meeting = std::env::var("PROTOKOL_SPEAKERS_MEETING").unwrap();
        let manager = crate::database::manager::DatabaseManager::new(&db, "/nonexistent-backend.db").await.unwrap();
        let pool = manager.pool().clone();
        let data_dir = dirs::data_dir().unwrap().join(crate::identity::IDENTIFIER);
        let engine = crate::whisper_engine::WhisperEngine::new_with_models_dir(Some(data_dir.join("models"))).unwrap();
        engine.discover_models().await.unwrap();
        engine.load_model(crate::config::DEFAULT_WHISPER_MODEL).await.unwrap();
        let r = super::identify_with(&pool, &models, &engine, Some("uk".into()), &meeting, |s, p| println!("progress {s} {p}%")).await.unwrap();
        println!("RESULT {} speakers, {} turns, {:.1}s", r.speakers.len(), r.turns, r.seconds);
        for s in &r.speakers {
            println!("  {} {:?} {:.0}s", s.label, s.name, s.speech_seconds);
        }
        let model = super::model_id(&models);
        // Name the second voice; the transcript and a profile follow
        let second = r.speakers.get(1).map(|s| s.label.clone()).unwrap();
        super::rename_with(&pool, &model, &meeting, &second, "Тестове Ім'я").await.unwrap();
        let renamed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcripts WHERE meeting_id = ? AND speaker = ?").bind(&meeting).bind("Тестове Ім'я").fetch_one(&pool).await.unwrap();
        let profiles: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice_profiles").fetch_one(&pool).await.unwrap();
        println!("RENAMED lines {renamed}, profiles {profiles}");
        // The same meeting again: the named voice is recognised from its profile
        let again = super::identify_with(&pool, &models, &engine, Some("uk".into()), &meeting, |_, _| {}).await.unwrap();
        println!("AGAIN names: {:?}", again.speakers.iter().map(|s| (s.label.clone(), s.name.clone())).collect::<Vec<_>>());
        println!("AGAIN took {:.1}s (word times kept from the first run)", again.seconds);
        let words_kept = super::super::words::load(&std::path::PathBuf::from(sqlx::query_scalar::<_, String>("SELECT folder_path FROM meetings WHERE id = ?").bind(&meeting).fetch_one(&pool).await.unwrap())).is_some();
        assert!(words_kept);
        for p in super::likely_same_of(&pool, &meeting).await.unwrap() {
            println!("LIKELY SAME {} ~ {} {:.2}", p.keep, p.merge, p.similarity);
        }
        assert!(again.speakers.iter().any(|s| s.name.as_deref() == Some("Тестове Ім'я")));
        // What the dialog shows, then a merge of the two smallest voices
        let list = super::speakers_of(&pool, &meeting).await.unwrap();
        for s in &list {
            println!("LIST {} {:?} {:.0}s first {:?} clip {:?}-{:?} samples {}", s.label, s.name, s.speech_seconds, s.first_seconds, s.clip_start, s.clip_end, s.samples.len());
        }
        let n = list.len();
        let (keep, merge) = (list[n - 2].label.clone(), list[n - 1].label.clone());
        super::merge_with(&pool, &meeting, &keep, &merge).await.unwrap();
        let after = super::speakers_of(&pool, &meeting).await.unwrap();
        println!("MERGED {} -> {} voices", n, after.len());
        assert_eq!(after.len(), n - 1);
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcripts WHERE meeting_id = ? AND speaker = ?").bind(&meeting).bind(&merge).fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
    }
}


#[cfg(test)]
mod stopping {
    /// «Зупинити» early, in the voice stage and near the end: the run ends
    /// with «Зупинено» and the meeting's transcript is left as it was.
    /// Same environment as identify_on_a_database_copy.
    #[tokio::test]
    #[ignore = "needs a database copy, a recording and the models"]
    async fn stop_at_three_points() {
        let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Warn).try_init();
        let db = std::env::var("PROTOKOL_SPEAKERS_DB").unwrap();
        let models = std::path::PathBuf::from(std::env::var("PROTOKOL_SPEAKERS_MODELS").unwrap());
        let meeting = std::env::var("PROTOKOL_SPEAKERS_MEETING").unwrap();
        let manager = crate::database::manager::DatabaseManager::new(&db, "/nonexistent-backend.db").await.unwrap();
        let pool = manager.pool().clone();
        let data_dir = dirs::data_dir().unwrap().join(crate::identity::IDENTIFIER);
        let engine = crate::whisper_engine::WhisperEngine::new_with_models_dir(Some(data_dir.join("models"))).unwrap();
        engine.discover_models().await.unwrap();
        engine.load_model(crate::config::DEFAULT_WHISPER_MODEL).await.unwrap();
        let snapshot = || async {
            let rows: Vec<(String, Option<String>)> = sqlx::query_as("SELECT transcript, speaker FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time")
                .bind(&meeting)
                .fetch_all(&pool)
                .await
                .unwrap();
            rows
        };
        let before = snapshot().await;
        // Stop when this stage has reached this percentage
        for (stage, at) in [("decoding", 5u32), ("diarizing", 22), ("transcribing", 85)] {
            let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let f = flag.clone();
            let started = std::time::Instant::now();
            let result = super::identify_with_stop(
                &pool,
                &models,
                &engine,
                Some("uk".into()),
                &meeting,
                |s, p| {
                    if s == stage && p >= at {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                },
                move || f.load(std::sync::atomic::Ordering::SeqCst),
            )
            .await;
            let err = result.err().map(|e| e.to_string());
            let unchanged = snapshot().await == before;
            println!("STOP at {stage} {at}%: {:?} after {:.0}s, transcript unchanged: {unchanged}", err, started.elapsed().as_secs_f64());
            assert_eq!(err.as_deref(), Some(super::super::diarize::STOPPED));
            assert!(unchanged);
        }
    }
}

#[cfg(test)]
mod folder_wait_tests {
    #[tokio::test]
    async fn a_just_saved_meeting_waits_for_its_sound_folder_and_an_old_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("t.sqlite");
        let manager = crate::database::manager::DatabaseManager::new(db.to_str().unwrap(), "/nonexistent-backend.db").await.unwrap();
        let pool = manager.pool().clone();
        // Saved by the first of two stops: no folder yet, it comes with the second save
        let now = chrono::Utc::now();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES ('new', 'Нарада', ?, ?)").bind(now).bind(now).execute(&pool).await.unwrap();
        let later = pool.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            sqlx::query("UPDATE meetings SET folder_path = '/tmp/Нарада' WHERE id = 'new'").execute(&later).await.unwrap();
        });
        let started = std::time::Instant::now();
        assert_eq!(super::recording_folder(&pool, "new", &|| false).await.unwrap(), "/tmp/Нарада");
        assert!(started.elapsed().as_secs() >= 2);
        // An old meeting without a folder has no sound: no waiting
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES ('old', 'Нарада', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')").execute(&pool).await.unwrap();
        let started = std::time::Instant::now();
        assert!(super::recording_folder(&pool, "old", &|| false).await.is_err());
        assert!(started.elapsed().as_secs() < 1);
        // «Зупинити» ends the wait
        let now = chrono::Utc::now();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES ('stopped', 'Нарада', ?, ?)").bind(now).bind(now).execute(&pool).await.unwrap();
        assert!(super::recording_folder(&pool, "stopped", &|| true).await.is_err());
    }
}

#[cfg(test)]
mod eta_tests {
    use super::minutes_left;

    #[test]
    fn the_wait_is_known_from_the_start_and_follows_the_run_after_a_fifth() {
        // 30 min of sound at 0.45 = 13.5 min expected; 1 min gone
        assert_eq!(minutes_left(60.0, 810.0, 5), Some(13));
        // After a fifth this run's own pace counts: 4 min for 25% → 12 min more
        assert_eq!(minutes_left(240.0, 810.0, 25), Some(12));
        // Never «0 хв» while it runs, nothing once done
        assert_eq!(minutes_left(900.0, 810.0, 10), Some(1));
        assert_eq!(minutes_left(900.0, 810.0, 100), None);
        // One slow run moves the kept pace only halfway, and never past the bounds
        assert!((super::next_pace(0.45, 0.85) - 0.65).abs() < 1e-9);
        assert_eq!(super::next_pace(0.45, 100.0), 3.0);
    }
}
