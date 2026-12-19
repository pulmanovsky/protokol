//! What a run learns from and what it is checked on.
//!
//! Only lines checked by hand count (read, listened through, fixed or marked
//! «перевірено»; not marked all at once, not left out of the document), cut
//! into pieces of the recording by
//! [`crate::quality::pairs`]. Pieces the user rewrote rather than corrected
//! (more than half the words differ from what was recognised) are left out
//! of training, as in the pilot.
//!
//! Some meetings are kept for control: no run ever trains on them, and every
//! new model is judged on them against the model in use. They stay the same
//! from run to run (`tuned/control.json`), so the results of the runs can be
//! compared with each other; only once there is more speech is the set
//! topped up, with meetings the model in use has not heard while training
//! (recorded after its run began). About a tenth of all checked speech,
//! from half an hour up to an hour and a half, goes to control; everything
//! else (up to [`MAX_TRAIN_HOURS`], newest first) is trained on.
//!
//! Meetings recorded before 0.4.0 are left out altogether: until then every
//! learned correction changed the text by itself, also where the word was
//! right, and what nobody put back stayed in the checked text. A model
//! trained on those meetings learned the damage and was judged on newer
//! meetings without it, so a new model came out worse than the one in use.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Control speech wanted: this share of all checked speech, within
/// [`MIN_HELD_MINUTES`]..[`HELD_MINUTES`], in at most [`MAX_HELD_MEETINGS`] meetings
pub const HELD_SHARE: f64 = 0.15;
pub const MIN_HELD_MINUTES: f64 = 30.0;
/// (19.12: on 1.3 h in 8 meetings a 0.37-point gain was still within
/// chance; about twice the speech narrows that by a third)
pub const HELD_MINUTES: f64 = 180.0;
pub const MAX_HELD_MEETINGS: usize = 16;
/// Speech to train on (hours): less is not worth a run; more does not fit a night
pub const MIN_TRAIN_HOURS: f64 = 1.5;
pub const MAX_TRAIN_HOURS: f64 = 30.0;
/// Up to this much speech (hours) the trainer goes through it twice, beyond it once
pub const TWO_EPOCHS_UP_TO_HOURS: f64 = 6.0;
/// A piece whose checked text differs from the recognised one in more than
/// this share of words was rewritten, not corrected
pub const MAX_REWRITE: f64 = 0.5;
/// Meetings recorded from this moment on are learned from: 0.4.0 was
/// published then, and from 0.4.0 only names and abbreviations change by
/// themselves
pub const LEARN_FROM: &str = "2026-11-15T21:33:00Z";
/// How checked speech is counted for learning. A run made under an older
/// count says nothing about how much of the speech is new now.
pub const DATA_RULE: u32 = 1;
/// How a run trains and is judged: 1 up to 0.4.30 (the two newest meetings
/// held out, up to 10 h trained on, a fixed gain), 2 with the control
/// meetings, all speech up to [`MAX_TRAIN_HOURS`], the Meet call's own
/// sound and the gain checked against chance; 3 the same with about twice
/// the control speech. A run under an older recipe does not hold the next
/// one back.
pub const RECIPE: u32 = 3;

/// Whether a meeting recorded at `created_at` is learned from
pub fn recorded_to_learn_from(created_at: &str) -> bool {
    let from = chrono::DateTime::parse_from_rfc3339(LEARN_FROM).expect("LEARN_FROM").with_timezone(&chrono::Utc);
    super::corrected::parse_time(created_at).is_some_and(|t| t >= from)
}

/// A meeting with checked speech
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meeting {
    pub id: String,
    /// RFC 3339; orders the meetings
    pub created_at: String,
    /// Checked speech (seconds)
    pub checked_s: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub train: Vec<String>,
    /// The control meetings, oldest first
    pub held: Vec<String>,
    pub train_hours: f64,
    pub held_hours: f64,
}

/// Why there is no run
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Short {
    /// Too little speech to train on once control is kept aside
    Train,
    /// No meeting to judge the new model on
    Control,
}

/// Control speech wanted (seconds) for `total_s` of checked speech
pub fn held_wanted_s(total_s: f64) -> f64 {
    (total_s * HELD_SHARE).clamp(MIN_HELD_MINUTES * 60.0, HELD_MINUTES * 60.0)
}

/// The control meetings and the meetings to train on. `control`: the
/// control meetings so far; `unheard_after`: when the run that made the
/// model in use began (meetings recorded before it may have been trained
/// on), `None` for the original model.
pub fn split(meetings: &[Meeting], control: &[String], unheard_after: Option<chrono::DateTime<chrono::Utc>>) -> Result<Split, Short> {
    let mut m: Vec<&Meeting> = meetings.iter().filter(|m| m.checked_s > 0.0).collect();
    m.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let total_s: f64 = m.iter().map(|x| x.checked_s).sum();
    let wanted = held_wanted_s(total_s);
    // The control meetings kept so far (gone or no longer checked: dropped)
    let mut held: Vec<&Meeting> = m.iter().rev().filter(|x| control.contains(&x.id)).copied().collect();
    let mut held_s: f64 = held.iter().map(|x| x.checked_s).sum();
    // Topped up with the newest meetings the model in use has not heard
    let unheard = |x: &Meeting| unheard_after.map_or(true, |t| super::corrected::parse_time(&x.created_at).is_some_and(|c| c > t));
    let mut added: Vec<&Meeting> = Vec::new();
    for x in m.iter().filter(|x| !control.contains(&x.id) && unheard(x)) {
        if held_s >= wanted || held.len() + added.len() >= MAX_HELD_MEETINGS {
            break;
        }
        added.push(x);
        held_s += x.checked_s;
    }
    held.extend(added);
    held.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    if held.is_empty() {
        return Err(Short::Control);
    }
    let mut train = Vec::new();
    let mut train_s = 0.0;
    for x in m.iter().filter(|x| !held.iter().any(|h| h.id == x.id)) {
        if train_s >= MAX_TRAIN_HOURS * 3600.0 {
            break;
        }
        train.push(x.id.clone());
        train_s += x.checked_s;
    }
    if train_s < MIN_TRAIN_HOURS * 3600.0 {
        return Err(Short::Train);
    }
    Ok(Split { train, held: held.iter().map(|x| x.id.clone()).collect(), train_hours: train_s / 3600.0, held_hours: held_s / 3600.0 })
}

/// Times through the speech: twice for a little, once for much
pub fn epochs_for(train_hours: f64) -> u32 {
    if train_hours <= TWO_EPOCHS_UP_TO_HOURS {
        2
    } else {
        1
    }
}

/// Share of the checked words that recognition got wrong (wrong, extra or missing)
pub fn changed_share(checked: &str, recognised: &str) -> f64 {
    use crate::quality::score::{align, norm};
    let r: Vec<String> = checked.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
    let h: Vec<String> = recognised.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    let a = align(&r, &h);
    (a.substituted + a.deleted + a.inserted) as f64 / r.len() as f64
}

/// Whether a piece is fit to learn from
pub fn keep_for_training(checked: &str, recognised: &str) -> bool {
    changed_share(checked, recognised) <= MAX_REWRITE
}

/// One piece written for the trainer or the check
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PieceFile {
    pub file: PathBuf,
    pub text: String,
    pub seconds: f64,
    /// Cut from a Meet call's own stream rather than the mixed recording
    #[serde(default)]
    pub stream: bool,
}

/// Cuts a meeting's checked pieces out of its sound into `dir`
/// (`NNNNN.wav`), as recognition hears them ([`super::sound`])
pub fn write_pieces(sound: &super::sound::Sound, pieces: &[crate::quality::pairs::Piece], dir: &Path) -> Result<Vec<PieceFile>> {
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for (k, p) in pieces.iter().enumerate() {
        // The user's own lines are never on a stream
        let user = p.speaker.as_deref() == Some(crate::speakers::commands::ME_LABEL);
        let (samples, from) = sound.cut(p.start, p.end, user);
        // Under 0.1 s: nothing to hear
        if samples.len() <= 1600 {
            continue;
        }
        let file = dir.join(format!("{k:05}.wav"));
        crate::quality::wav::write(&file, &samples)?;
        out.push(PieceFile { file, text: p.text.clone(), seconds: samples.len() as f64 / 16_000.0, stream: from == super::sound::Source::Stream });
    }
    Ok(out)
}

/// Pieces as the trainer reads them: one `{"file", "text"}` per line
pub fn write_jsonl(path: &Path, pieces: &[PieceFile]) -> Result<()> {
    let mut s = String::new();
    for p in pieces {
        s.push_str(&serde_json::json!({ "file": p.file, "text": p.text }).to_string());
        s.push('\n');
    }
    std::fs::write(path, s)?;
    Ok(())
}

/// Lines of a meeting the user rewrote rather than corrected: the text now
/// differs from what was recognised (`original_transcript`, kept from the
/// first edit) in more than [`MAX_REWRITE`] of the words. Pieces touching
/// them are not trained on.
pub async fn rewritten_lines(pool: &sqlx::SqlitePool, meeting_id: &str) -> Result<std::collections::HashSet<String>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, transcript, original_transcript FROM transcripts WHERE meeting_id = ? AND original_transcript IS NOT NULL",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().filter(|(_, now, recognised)| !keep_for_training(now, recognised)).map(|(id, ..)| id).collect())
}

/// Every meeting to learn from (see [`LEARN_FROM`]) with checked lines and
/// how much checked speech it has
pub async fn meetings(pool: &sqlx::SqlitePool) -> Result<Vec<Meeting>> {
    let sql = format!(
        "SELECT DISTINCT m.id, m.created_at FROM meetings m JOIN transcripts t ON t.meeting_id = m.id WHERE {} ORDER BY m.created_at",
        crate::speakers::lines::CHECKED_BY_HAND
    );
    let rows: Vec<(String, String)> = sqlx::query_as(&sql)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::new();
    for (id, created_at) in rows.into_iter().filter(|(_, at)| recorded_to_learn_from(at)) {
        let pieces = crate::quality::pairs::checked_pieces(pool, &id).await?;
        let checked_s: f64 = pieces.iter().map(|p| p.end - p.start).sum();
        if checked_s > 0.0 {
            out.push(Meeting { id, created_at, checked_s });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, day: u32, minutes: f64) -> Meeting {
        Meeting { id: id.into(), created_at: format!("2026-11-{day:02}T09:00:00Z"), checked_s: minutes * 60.0 }
    }

    fn day(d: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-11-{d:02}T12:00:00Z")).unwrap().with_timezone(&chrono::Utc)
    }

    #[test]
    fn the_first_control_meetings_are_the_newest() {
        // the pilot: 13 meetings, 3.75 h: half an hour kept for control
        let ms: Vec<Meeting> = (0..13).map(|k| m(&format!("m{k}"), 2 + k, 17.3)).collect();
        let s = split(&ms, &[], None).unwrap();
        assert_eq!(s.held, vec!["m11", "m12"]);
        assert_eq!(s.train.len(), 11);
        assert_eq!(s.train[0], "m10", "the newest meetings are trained on first");
        assert!(!s.train.iter().any(|t| s.held.contains(t)));
        assert!((s.held_hours - 2.0 * 17.3 / 60.0).abs() < 1e-9);
    }

    #[test]
    fn control_stays_the_same_and_grows_with_the_speech() {
        // 14 h in 28 meetings: 15%, 126 min, wanted
        let ms: Vec<Meeting> = (0..28).map(|k| m(&format!("m{k:02}"), 1 + k, 30.0)).collect();
        let s = split(&ms, &["m05".into()], Some(day(20))).unwrap();
        // The one kept, then the newest the model in use has not heard
        assert_eq!(s.held, vec!["m05", "m24", "m25", "m26", "m27"]);
        assert!((s.held_hours - 2.5).abs() < 1e-9, "{}", s.held_hours);
        assert_eq!(s.train.len(), 23);
        assert!(!s.train.contains(&"m05".to_string()) && !s.train.contains(&"m27".to_string()));
        // Enough control already: nothing added, nothing taken out
        let again = split(&ms, &s.held, Some(day(28))).unwrap();
        assert_eq!(again.held, s.held);
        // A control meeting deleted since: dropped, and the set topped up
        let fewer: Vec<Meeting> = ms.iter().filter(|x| x.id != "m05").cloned().collect();
        let t = split(&fewer, &s.held, Some(day(20))).unwrap();
        assert_eq!(t.held, vec!["m23", "m24", "m25", "m26", "m27"]);
    }

    #[test]
    fn control_is_never_a_meeting_the_model_in_use_heard() {
        let ms: Vec<Meeting> = (0..10).map(|k| m(&format!("m{k}"), 1 + k, 60.0)).collect();
        // The model in use was trained on the 11th: nothing it may have heard joins
        assert_eq!(split(&ms, &[], Some(day(11))), Err(Short::Control));
        // Recorded on the 10th, after its run of the 9th: that one
        let s = split(&ms, &[], Some(day(9))).unwrap();
        assert_eq!(s.held, vec!["m9"]);
    }

    #[test]
    fn too_little_speech_means_no_run_and_too_much_is_capped() {
        assert_eq!(split(&[m("a", 1, 40.0), m("b", 2, 40.0), m("c", 3, 40.0)], &[], None), Err(Short::Train));
        let many: Vec<Meeting> = (0..28).map(|k| m(&format!("m{k:02}"), 1 + k, 90.0)).collect();
        let s = split(&many, &[], None).unwrap();
        assert!(s.train_hours >= MAX_TRAIN_HOURS && s.train_hours <= MAX_TRAIN_HOURS + 1.5, "{}", s.train_hours);
        assert_eq!(s.held, vec!["m26", "m27"], "two meetings of 1.5 h are control enough");
        assert_eq!(s.train[0], "m25");
    }

    #[test]
    fn much_speech_is_gone_through_once() {
        assert_eq!(epochs_for(3.0), 2);
        assert_eq!(epochs_for(6.0), 2);
        assert_eq!(epochs_for(17.0), 1);
        assert!((held_wanted_s(2.0 * 3600.0) - 1800.0).abs() < 1e-9);
        assert!((held_wanted_s(10.0 * 3600.0) - 5400.0).abs() < 1e-9);
        assert!((held_wanted_s(40.0 * 3600.0) - 10800.0).abs() < 1e-9);
    }

    #[test]
    fn meetings_recorded_before_0_4_0_are_not_learned_from() {
        assert!(!recorded_to_learn_from("2026-11-14T09:00:00Z"));
        assert!(!recorded_to_learn_from("2026-11-15T21:00:00+00:00"));
        assert!(recorded_to_learn_from("2026-11-16T07:30:00.123+00:00"));
        assert!(recorded_to_learn_from("2026-11-16 09:30:00"));
        assert!(!recorded_to_learn_from("не дата"));
    }

    #[test]
    fn a_rewritten_piece_is_left_out() {
        assert!(keep_for_training("Доповідає керівник першого відділу", "доповідає керівник першого відділу"));
        assert!(keep_for_training("Доповідає керівник першого відділу", "доповідав керівник першого відділі"));
        assert!(!keep_for_training("Коротко: усе за планом", "ну значить там у нас все як і планували"));
        assert_eq!(changed_share("", ""), 0.0);
    }
}
