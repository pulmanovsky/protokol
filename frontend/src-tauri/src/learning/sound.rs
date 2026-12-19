//! The sound a run cuts a meeting's pieces from.
//!
//! A Meet call whose separate streams were kept is recognised stream by
//! stream (`speakers::slots`): each person's speech is heard from the
//! stream that carried it, without the microphone and without the others.
//! A run learns and is judged on the same sound. A line's time is taken
//! back the way recognition brought it there: from the mix's timeline to
//! the call recording's where the call's words were moved onto the mix
//! (`speakers::time_map`, or the aligner), then to the streams by the clock
//! recognition used (`speakers::slots::Clock`). That gives the very samples
//! recognition heard; nothing is guessed from the sound. A piece is taken
//! from a stream only when that stream carries most of the streams' sound
//! there and is not near silence.
//! Everything else (the user's own speech, other recordings, a piece no
//! stream holds alone) is cut from the mixed recording, as before.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};

use crate::speakers::slots::{self, Clock, Streams};
use crate::speakers::time_map::{self, TimeMap};
use crate::speakers::words::PieceWords;

const RATE: usize = 16_000;
/// Loudness is compared in 10 ms frames
const HOP: usize = 160;
/// A stream holds the piece alone when it carries this share of all the
/// streams' sound there ...
const ALONE: f64 = 0.8;
/// ... and is not near silence (RMS)
const MIN_LEVEL: f64 = 0.005;
/// A shorter piece is not looked for (s)
const MIN_S: f64 = 1.0;

/// Where the call's words are on the lines' timeline
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    /// The call recording on the mix, when known
    pub call_to_mix: Option<TimeMap>,
    /// All the call's words were moved onto the mix through it
    pub moved: bool,
    /// Pieces whose words the aligner placed on the mix before the lines
    /// were made of them (mix seconds): on the mix's timeline even when the
    /// rest was not moved
    pub on_mix: Vec<(f64, f64)>,
}

impl Timeline {
    /// From what recognition kept: the meeting's `time_map_applied` flag,
    /// the call/mix map and the words file
    pub fn of(flag: Option<&str>, call_to_mix: Option<TimeMap>, words: Option<&[PieceWords]>) -> Self {
        let on_mix = words.unwrap_or_default().iter().filter(|p| p.aligned && p.heard.is_empty()).map(|p| (p.start, p.end)).collect();
        Timeline { call_to_mix, moved: moved_onto_mix(flag), on_mix }
    }
}

/// Whether recognition moved the call's words onto the mix
/// (`speakers::time_map::migrate`, `speakers::commands`)
fn moved_onto_mix(flag: Option<&str>) -> bool {
    matches!(flag, Some("mapped" | "new-mapped"))
}

/// A Meet call's streams and where they are
struct Call {
    streams: Streams,
    /// Each stream's loudness per frame
    levels: Vec<Vec<f32>>,
    clock: Clock,
    /// Mix moments on the call recording's timeline (none when the two are one)
    mix_to_call: Option<TimeMap>,
    moved: bool,
    on_mix: Vec<(f64, f64)>,
}

/// A meeting's sound: the mixed recording, and the call's streams when they
/// were kept and fit it
pub struct Sound {
    mix: Vec<f32>,
    call: Option<Call>,
}

/// Where a piece's sound came from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mix,
    Stream,
}

/// Why a piece is left to the mix
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    NoStreams,
    /// Under [`MIN_S`]
    Short,
    /// Before or past the streams
    Outside,
    /// No stream carries most of the sound there (two people at once, the
    /// user's own speech, silence on the streams)
    NotAlone,
}

/// Loudness (RMS) per frame
fn levels(x: impl ExactSizeIterator<Item = f32>) -> Vec<f32> {
    let mut out = Vec::with_capacity(x.len() / HOP + 1);
    let (mut sum, mut n) = (0f32, 0usize);
    for v in x {
        sum += v * v;
        n += 1;
        if n == HOP {
            out.push((sum / HOP as f32).sqrt());
            sum = 0.0;
            n = 0;
        }
    }
    out
}

impl Sound {
    pub fn mix_only(mix: Vec<f32>) -> Self {
        Sound { mix, call: None }
    }

    /// `clock`: the streams on the call recording; `timeline`: the call's
    /// words on the lines' timeline
    pub fn with_streams(mix: Vec<f32>, streams: Streams, clock: Clock, timeline: Timeline) -> Self {
        let levels = streams.sound.iter().map(|x| levels(x.iter().map(|v| *v as f32 / 32_768.0))).collect();
        let mix_to_call = timeline.call_to_mix.as_ref().filter(|m| !m.is_identity()).map(TimeMap::inverse);
        Sound { mix, call: Some(Call { streams, levels, clock, mix_to_call, moved: timeline.moved, on_mix: timeline.on_mix }) }
    }

    pub fn has_streams(&self) -> bool {
        self.call.is_some()
    }

    /// The sound of [start, end) (seconds on the lines' timeline) and where
    /// it came from. `user`: the user's own line, always from the mix (the
    /// streams carry only the others).
    pub fn cut(&self, start: f64, end: f64, user: bool) -> (Vec<f32>, Source) {
        let located = if user { None } else { self.locate(start, end).ok() };
        match located {
            Some((s, from)) => (self.stream_samples(s, from, start, end), Source::Stream),
            None => (self.mix_samples(start, end).to_vec(), Source::Mix),
        }
    }

    fn mix_samples(&self, start: f64, end: f64) -> &[f32] {
        let a = ((start.max(0.0) * RATE as f64) as usize).min(self.mix.len());
        let b = ((end.max(0.0) * RATE as f64) as usize).min(self.mix.len()).max(a);
        &self.mix[a..b]
    }

    fn stream_samples(&self, s: usize, from: usize, start: f64, end: f64) -> Vec<f32> {
        let call = self.call.as_ref().expect("located on a stream");
        call.streams.sound[s][from..from + samples_in(start, end)].iter().map(|v| *v as f32 / 32_768.0).collect()
    }

    /// Whether the line at [start, end) is on the mix's timeline (else on
    /// the call recording's)
    fn on_mix(&self, start: f64, end: f64) -> bool {
        let Some(call) = &self.call else { return false };
        let mid = (start + end) / 2.0;
        call.moved || call.on_mix.iter().any(|(a, b)| *a <= mid && mid <= *b)
    }

    /// The stream that holds [start, end) of the lines' timeline alone, and
    /// the sample it starts at there
    fn locate(&self, start: f64, end: f64) -> Result<(usize, usize), Miss> {
        self.locate_as(start, end, self.on_mix(start, end))
    }

    fn locate_as(&self, start: f64, end: f64, on_mix: bool) -> Result<(usize, usize), Miss> {
        let call = self.call.as_ref().ok_or(Miss::NoStreams)?;
        if end - start < MIN_S {
            return Err(Miss::Short);
        }
        let on_call = match (&call.mix_to_call, on_mix) {
            (Some(back), true) => back.map(start),
            _ => start,
        };
        let from = (call.clock.to_streams(on_call) * RATE as f64).round();
        if from < 0.0 {
            return Err(Miss::Outside);
        }
        let (from, n) = (from as usize, samples_in(start, end));
        let (f0, frames) = (from / HOP, (n / HOP).max(1));
        // Each stream's sound there
        let energy: Vec<Option<f64>> = call.levels.iter().map(|lv| lv.get(f0..f0 + frames).map(|w| w.iter().map(|x| (*x as f64) * (*x as f64)).sum())).collect();
        let all: f64 = energy.iter().flatten().sum();
        let (s, most) = energy.iter().enumerate().filter_map(|(s, e)| e.map(|e| (s, e))).max_by(|x, y| x.1.total_cmp(&y.1)).ok_or(Miss::Outside)?;
        if call.streams.sound[s].len() < from + n {
            return Err(Miss::Outside);
        }
        if all <= 0.0 || most < ALONE * all || (most / frames as f64).sqrt() < MIN_LEVEL {
            return Err(Miss::NotAlone);
        }
        Ok((s, from))
    }
}

/// Samples in [start, end)
fn samples_in(start: f64, end: f64) -> usize {
    ((end - start).max(0.0) * RATE as f64).round() as usize
}

/// The call's streams of a recording folder and where they are, when they
/// were kept with it and fit its call recording
fn streams_of(folder: &Path) -> Option<(Streams, Clock)> {
    let system = folder.join(crate::audio::channel_track::SYSTEM_AUDIO_FILE);
    if !folder.join(slots::FOLDER_FILE).exists() || !system.exists() {
        return None;
    }
    // Only the recording's own copy: nothing of the Meet window's files is touched
    let streams = slots::load_folder(folder)?;
    let start = crate::meet::frames::recording_start_ms(folder)?;
    let system = crate::speakers::commands::decode_16k(&system).ok()?;
    let clock = slots::clock(&streams, &system, start)?;
    Some((streams, clock))
}

/// A meeting's sound, 16 kHz mono
pub async fn load(pool: &sqlx::SqlitePool, meeting_id: &str) -> Result<Sound> {
    let folder: Option<String> = sqlx::query_scalar("SELECT folder_path FROM meetings WHERE id = ?").bind(meeting_id).fetch_optional(pool).await?.flatten();
    let folder = PathBuf::from(folder.ok_or_else(|| anyhow!("the meeting has no recording folder"))?);
    let audio = crate::audio::retranscription::find_audio_file(&folder)?;
    let flag = crate::database::repositories::setting::SettingsRepository::get_flag(pool, &format!("time_map_applied:{meeting_id}")).await?;
    // Decoding an hour of audio takes a while: off the async threads
    tokio::task::spawn_blocking(move || {
        let mix = crate::speakers::commands::decode_16k(&audio)?;
        Ok(match streams_of(&folder) {
            Some((streams, clock)) => {
                let timeline = Timeline::of(flag.as_deref(), time_map::load(&folder), crate::speakers::words::load(&folder).as_deref());
                Sound::with_streams(mix, streams, clock, timeline)
            }
            None => Sound::mix_only(mix),
        })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like bursts: a voice of `seed` sounding where `on(second)`
    fn voice(secs: usize, seed: u32, on: impl Fn(usize) -> bool) -> Vec<f32> {
        let mut s = seed;
        (0..secs * RATE)
            .map(|i| {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = ((s >> 16) as f32 / 32_768.0) - 1.0;
                // Syllables: loudness rising and falling four times a second, unevenly
                let k = i / (RATE / 4);
                let level = if on(i / RATE) { 0.1 + 0.25 * (((k as u32).wrapping_mul(2_654_435_761).wrapping_add(seed) >> 28) as f32 / 16.0) } else { 0.0 };
                noise * level
            })
            .collect()
    }

    fn to_i16(x: &[f32]) -> Vec<i16> {
        x.iter().map(|v| (v * 32_767.0).clamp(-32_768.0, 32_767.0) as i16).collect()
    }

    /// Two people on two streams (A in the first half, B in the second, both
    /// at 31–33 s of the streams), the user on the microphone at 50–56 s of
    /// the mix; the streams start 3 s before the call recording, and the mix
    /// runs 0.5 s behind it
    fn call(timeline: Timeline) -> (Sound, Vec<f32>) {
        let secs = 60;
        let a = voice(secs + 3, 7, |t| (3..33).contains(&t));
        let b = voice(secs + 3, 11, |t| (31..53).contains(&t));
        let me = voice(secs, 23, |t| (50..56).contains(&t));
        let lag = RATE / 2;
        // The mix: the call 3 s into the streams, 0.5 s late, plus the user
        let mix: Vec<f32> = (0..secs * RATE)
            .map(|i| {
                let j = (i + 3 * RATE).saturating_sub(lag);
                a[j] + b[j] + me[i] + 0.002
            })
            .collect();
        let streams = Streams { t0: 0.0, sound: vec![to_i16(&a), to_i16(&b)], src: vec![Vec::new(), Vec::new()] };
        let clock = Clock { shift: 30, fine: TimeMap::default(), corr: 0.9, by_clocks: false };
        (Sound::with_streams(mix.clone(), streams, clock, timeline), mix)
    }

    fn mapped() -> Timeline {
        Timeline { call_to_mix: Some(TimeMap { points: vec![(0.0, 0.5), (100.0, 100.5)] }), moved: true, on_mix: Vec::new() }
    }

    #[test]
    fn a_piece_of_one_voice_comes_from_its_stream_where_recognition_heard_it() {
        let (sound, _) = call(mapped());
        // 5–15 s of the mix = 4.5–14.5 s of the call recording = 7.5 s of the streams
        assert_eq!(sound.locate(5.0, 15.0), Ok((0, 120_000)));
        let (piece, from) = sound.cut(5.0, 15.0, false);
        assert_eq!(from, Source::Stream);
        let a: Vec<f32> = sound.call.as_ref().unwrap().streams.sound[0][120_000..120_000 + 10 * RATE].iter().map(|v| *v as f32 / 32_768.0).collect();
        assert_eq!(piece, a, "the stream's own samples");
        // B alone at 35–45 s of the mix
        assert_eq!(sound.locate(35.0, 45.0), Ok((1, 600_000)));
        // The words left on the call recording's timeline: no step back
        let (kept, _) = call(Timeline { moved: false, ..mapped() });
        assert_eq!(kept.locate(5.0, 15.0), Ok((0, 128_000)));
        // ... except those the aligner put on the mix
        let (aligned, _) = call(Timeline { moved: false, on_mix: vec![(4.0, 16.0)], ..mapped() });
        assert_eq!(aligned.locate(5.0, 15.0), Ok((0, 120_000)));
        assert_eq!(aligned.locate(35.0, 45.0), Ok((1, 608_000)));
    }

    #[test]
    fn the_users_own_speech_two_voices_and_short_pieces_stay_on_the_mix() {
        let (sound, mix) = call(mapped());
        // the user's own line, even where a stream holds someone alone
        assert_eq!(sound.cut(5.0, 15.0, true), (mix[5 * RATE..15 * RATE].to_vec(), Source::Mix));
        // the user's speech, not known as such: no stream holds it
        assert_eq!(sound.cut(51.0, 55.0, false), (mix[51 * RATE..55 * RATE].to_vec(), Source::Mix));
        assert_eq!(sound.locate(51.0, 55.0), Err(Miss::NotAlone));
        // A and B at once (streams 31–33 s = the mix 28.5–30.5 s)
        assert_eq!(sound.locate(28.6, 30.4), Err(Miss::NotAlone));
        // under a second
        assert_eq!(sound.locate(10.0, 10.8), Err(Miss::Short));
        // past the streams
        assert_eq!(sound.locate(58.0, 61.0), Err(Miss::Outside));
        // a recording without streams
        let plain = Sound::mix_only(mix.clone());
        assert_eq!(plain.cut(5.0, 15.0, false), (mix[5 * RATE..15 * RATE].to_vec(), Source::Mix));
    }

    #[test]
    fn the_timeline_follows_what_recognition_did() {
        for (flag, moved) in [(Some("mapped"), true), (Some("new-mapped"), true), (Some("new-mix"), false), (Some("mix"), false), (Some("identity"), false), (Some("none"), false), (None, false)] {
            assert_eq!(Timeline::of(flag, None, None).moved, moved, "{flag:?}");
        }
        let piece = |start: f64, aligned: bool, heard: Vec<(f64, f64)>| PieceWords { start, end: start + 2.0, aligned, heard, ..Default::default() };
        let words = [piece(1.0, true, Vec::new()), piece(5.0, false, Vec::new()), piece(9.0, true, vec![(9.0, 9.4)])];
        // Only words aligned before the lines were made of them
        assert_eq!(Timeline::of(Some("new-mix"), None, Some(&words)).on_mix, vec![(1.0, 3.0)]);
    }

    #[test]
    fn loudness_per_frame() {
        let x: Vec<f32> = (0..HOP * 10).map(|i| if (i / HOP) % 2 == 0 { 0.5 } else { 0.0 }).collect();
        let lv = levels(x.iter().copied());
        assert_eq!(lv.len(), 10);
        assert!((lv[0] - 0.5).abs() < 1e-6 && lv[1] == 0.0);
    }

    /// Words heard in `samples`, as compared
    async fn heard(engine: &crate::whisper_engine::WhisperEngine, samples: &[f32]) -> Vec<String> {
        let secs = samples.len() as f64 / RATE as f64;
        let piece = crate::speakers::words::transcribe_piece(engine, samples, 0.0, secs, Some("uk".into())).await.expect("whisper");
        piece.map(|p| p.words.iter().map(|w| crate::quality::score::norm(&w.0)).filter(|w| !w.is_empty()).collect()).unwrap_or_default()
    }

    /// Share of `right` heard (1 − word errors / words), 0..1
    fn alike(right: &[String], hyp: &[String]) -> f64 {
        if right.is_empty() {
            return 0.0;
        }
        let a = crate::quality::score::align(right, hyp);
        (1.0 - (a.substituted + a.deleted + a.inserted) as f64 / right.len() as f64).max(0.0)
    }

    fn median(v: &mut [f64]) -> f64 {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    }

    /// On the Mac, a Meet call recorded with its streams and recognised
    /// (`PROTOKOL_SOUND_FOLDER`: its recording folder with words.json;
    /// `PROTOKOL_SOUND_FLAG`: the meeting's `time_map_applied` flag; nothing
    /// in either is changed): Whisper hears in each piece cut for training
    /// the words recognition wrote for it. Also how a cut on the other
    /// timeline and the mix hear them, to compare.
    /// `PROTOKOL_SOUND_MODEL` (default large-v3), `PROTOKOL_SOUND_MODELS_DIR`
    /// (default the app's), `PROTOKOL_SOUND_PIECES` (pieces heard, default 30).
    #[tokio::test]
    #[ignore]
    async fn a_recorded_call_is_cut_where_recognition_heard_it() {
        let env = |k: &str| std::env::var(k).ok();
        let folder = PathBuf::from(env("PROTOKOL_SOUND_FOLDER").expect("PROTOKOL_SOUND_FOLDER"));
        let flag = env("PROTOKOL_SOUND_FLAG").filter(|f| !f.is_empty());
        let mix = crate::speakers::commands::decode_16k(&crate::audio::retranscription::find_audio_file(&folder).unwrap()).unwrap();
        let (streams, clock) = streams_of(&folder).expect("streams kept with the recording that fit it");
        let words = crate::speakers::words::load(&folder).expect("words.json");
        let map = time_map::load(&folder);
        let shift = map.as_ref().map_or(0.0, |m| m.map(0.0));
        let timeline = Timeline::of(flag.as_deref(), map, Some(&words));
        let (moved, aligned) = (timeline.moved, timeline.on_mix.len());
        let sound = Sound::with_streams(mix, streams, clock, timeline);
        // Pieces heard on a stream when recognition kept who; all others when not
        let by_stream = words.iter().any(|p| p.who.is_some());
        let call: Vec<&PieceWords> = words.iter().filter(|p| !p.words.is_empty() && (p.who.is_some() || !by_stream)).collect();
        let models = env("PROTOKOL_SOUND_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| dirs::data_dir().unwrap().join(crate::identity::IDENTIFIER).join("models"));
        let engine = crate::whisper_engine::WhisperEngine::new_with_models_dir(Some(models)).expect("engine");
        engine.discover_models().await.expect("models");
        engine.load_model(&env("PROTOKOL_SOUND_MODEL").unwrap_or_else(|| crate::config::DEFAULT_WHISPER_MODEL.into())).await.expect("model");
        let limit: usize = env("PROTOKOL_SOUND_PIECES").and_then(|x| x.parse().ok()).unwrap_or(30);
        let (mut short, mut over, mut stream, mut not_alone, mut outside) = (0, 0, 0, 0, 0);
        let (mut on_stream, mut other_timeline, mut on_mix) = (Vec::new(), Vec::new(), Vec::new());
        for p in &call {
            if p.end - p.start < MIN_S {
                short += 1;
                continue;
            }
            // Someone else's words over this piece: a run leaves those out
            if words.iter().any(|q| q.who.is_some() && q.who != p.who && q.start.max(p.start) + 0.2 < q.end.min(p.end)) {
                over += 1;
                continue;
            }
            let located = sound.locate(p.start, p.end);
            match located {
                Ok(_) => stream += 1,
                Err(Miss::NotAlone) => not_alone += 1,
                Err(_) => outside += 1,
            }
            let Ok((s, from)) = located else { continue };
            if on_stream.len() >= limit {
                continue;
            }
            let right: Vec<String> = p.words.iter().map(|w| crate::quality::score::norm(&w.0)).filter(|w| !w.is_empty()).collect();
            on_stream.push(alike(&right, &heard(&engine, &sound.stream_samples(s, from, p.start, p.end)).await));
            on_mix.push(alike(&right, &heard(&engine, sound.mix_samples(p.start, p.end)).await));
            let here = sound.on_mix(p.start, p.end);
            if let Some((s2, from2)) = sound.locate_as(p.start, p.end, !here).ok().filter(|x| *x != (s, from)) {
                other_timeline.push(alike(&right, &heard(&engine, &sound.stream_samples(s2, from2, p.start, p.end)).await));
            }
        }
        engine.unload_model().await;
        let good = |v: &[f64]| v.iter().filter(|x| **x >= 0.8).count();
        let n = on_stream.len();
        println!(
            "SOUND-CHECK flag {flag:?} (moved {moved}), call/mix shift {shift:+.2} s, {aligned} aligned piece(s); {} piece(s) {}: under 1 s {short}, someone else over {over}, from a stream {stream}, left to the mix: no stream alone {not_alone}, outside the streams {outside}",
            call.len(),
            if by_stream { "heard on a stream" } else { "in all (no stream kept in words.json)" }
        );
        println!(
            "SOUND-HEARD {n} piece(s) heard again, share of recognition's words: stream cut median {:.2} (0.8+ in {}), the mix median {:.2} (0.8+ in {}), the stream on the other timeline median {:.2} (0.8+ in {} of {})",
            median(&mut on_stream.clone()),
            good(&on_stream),
            median(&mut on_mix.clone()),
            good(&on_mix),
            median(&mut other_timeline.clone()),
            good(&other_timeline),
            other_timeline.len()
        );
        assert!(n > 0, "no piece taken from a stream");
        assert!(median(&mut on_stream) >= 0.8, "the stream cut holds recognition's words");
    }
}
