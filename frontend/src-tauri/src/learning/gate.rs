//! Whether a newly trained model replaces the one in use.
//!
//! Both models hear the same control meetings (checked by the user, never
//! trained on, see [`super::dataset`]) with the same prompt and no learned
//! corrections. The new model is taken only when, over all those meetings,
//! it makes at least [`MIN_GAIN`] fewer mistakes per 100 words, that gain is
//! not chance (it holds in 95 of 100 resamplings of the pieces, see
//! [`gain_low`]), no single long meeting gets more than [`MAX_LOSS`] worse,
//! and there are enough words to tell.
//!
//! Lower training loss alone is not enough: in the pilot a model with lower
//! loss made more mistakes (v1, 14.11).

use serde::{Deserialize, Serialize};

/// Points (mistakes per 100 words) the new model must gain overall
pub const MIN_GAIN: f64 = 0.3;
/// Points any one control meeting of [`MIN_WORDS`] words or more may lose
pub const MAX_LOSS: f64 = 1.0;
/// Fewer words than this say too little (about 10 minutes of speech)
pub const MIN_WORDS: usize = 1_000;
/// Resamplings of the pieces for [`gain_low`]
const RESAMPLES: usize = 2_000;

/// Mistakes on one control meeting
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Score {
    /// Words of the checked text
    pub words: usize,
    /// Wrong, extra and missing words
    pub mistakes: usize,
}

impl Score {
    pub fn wer(&self) -> f64 {
        100.0 * self.mistakes as f64 / self.words.max(1) as f64
    }
}

/// One piece of a control meeting as both models heard it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub words: usize,
    /// Mistakes of the model in use and of the new one
    pub before: usize,
    pub after: usize,
}

fn pooled(scores: &[Score]) -> f64 {
    let words: usize = scores.iter().map(|s| s.words).sum();
    let mistakes: usize = scores.iter().map(|s| s.mistakes).sum();
    100.0 * mistakes as f64 / words.max(1) as f64
}

/// The gain (points) the new model surely has: the pieces drawn again at
/// random (with repeats) [`RESAMPLES`] times, the gain counted each time;
/// 95 of 100 draws gain at least this much. The same pieces always give the
/// same number.
pub fn gain_low(pairs: &[Pair]) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    // A fixed sequence (xorshift): the verdict never depends on luck at the moment
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut gains: Vec<f64> = (0..RESAMPLES)
        .map(|_| {
            let (mut words, mut gained) = (0usize, 0i64);
            for _ in 0..pairs.len() {
                let p = pairs[next(pairs.len())];
                words += p.words;
                gained += p.before as i64 - p.after as i64;
            }
            100.0 * gained as f64 / words.max(1) as f64
        })
        .collect();
    gains.sort_by(|a, b| a.total_cmp(b));
    gains[RESAMPLES / 20]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Better,
    NotBetter,
    /// Fewer mistakes, but no more than chance could give
    NotSure,
    OneMeetingWorse,
    TooLittleToTell,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub accept: bool,
    pub reason: Reason,
    /// Mistakes per 100 words over all control meetings
    pub before: f64,
    pub after: f64,
    /// See [`gain_low`]
    pub gain_low: f64,
    /// Per meeting (before, after), in the order given
    pub per_meeting: Vec<(f64, f64)>,
}

/// `current` and `candidate`: the same meetings in the same order; `pairs`:
/// their pieces, both models' mistakes on each
pub fn decide(current: &[Score], candidate: &[Score], pairs: &[Pair]) -> Verdict {
    let (before, after) = (pooled(current), pooled(candidate));
    let per_meeting: Vec<(f64, f64)> = current.iter().zip(candidate).map(|(c, n)| (c.wer(), n.wer())).collect();
    let words: usize = current.iter().map(|s| s.words).sum();
    let same_meetings = current.len() == candidate.len() && current.iter().zip(candidate).all(|(c, n)| c.words == n.words);
    let low = gain_low(pairs);
    let reason = if !same_meetings || current.is_empty() || words < MIN_WORDS {
        Reason::TooLittleToTell
    } else if before - after < MIN_GAIN - 1e-9 {
        Reason::NotBetter
    } else if low <= 0.0 {
        Reason::NotSure
    } else if current.iter().zip(&per_meeting).any(|(c, (b, a))| c.words >= MIN_WORDS && a - b > MAX_LOSS + 1e-9) {
        Reason::OneMeetingWorse
    } else {
        Reason::Better
    };
    Verdict { accept: reason == Reason::Better, reason, before, after, gain_low: low, per_meeting }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: usize, mistakes: usize) -> Score {
        Score { words, mistakes }
    }

    /// `n` pieces of 50 words: `before` and `after` mistakes spread over them
    fn pieces(n: usize, before: usize, after: usize) -> Vec<Pair> {
        (0..n).map(|k| Pair { words: 50, before: before / n + usize::from(k < before % n), after: after / n + usize::from(k < after % n) }).collect()
    }

    #[test]
    fn the_pilot_result_is_accepted() {
        // v5 on the three meetings of 14.11 (words per meeting approximate)
        let pairs = [pieces(33, 269, 236), pieces(33, 292, 269), pieces(33, 305, 279)].concat();
        let v = decide(&[s(1650, 269), s(1650, 292), s(1650, 305)], &[s(1650, 236), s(1650, 269), s(1650, 279)], &pairs);
        assert!(v.accept, "{v:?}");
        assert!((v.before - 17.49).abs() < 0.01 && (v.after - 15.84).abs() < 0.01, "{v:?}");
        assert!(v.gain_low > 0.5, "{v:?}");
    }

    #[test]
    fn a_small_gain_is_not_enough() {
        let v = decide(&[s(5000, 875)], &[s(5000, 865)], &pieces(100, 875, 865));
        assert_eq!(v.reason, Reason::NotBetter);
        assert!(!v.accept);
    }

    #[test]
    fn a_gain_chance_could_give_is_not_taken() {
        // 0.4 points better overall, but one piece in ten swings either way by a lot
        let mut pairs: Vec<Pair> = (0..100).map(|_| Pair { words: 50, before: 8, after: 8 }).collect();
        for (k, p) in pairs.iter_mut().enumerate().filter(|(k, _)| k % 10 == 0) {
            *p = if k % 20 == 0 { Pair { words: 50, before: 2, after: 22 } } else { Pair { words: 50, before: 26, after: 2 } };
        }
        let (b, a): (usize, usize) = (pairs.iter().map(|p| p.before).sum(), pairs.iter().map(|p| p.after).sum());
        let v = decide(&[s(5000, b)], &[s(5000, a)], &pairs);
        assert!(v.before - v.after >= MIN_GAIN, "{v:?}");
        assert_eq!(v.reason, Reason::NotSure, "{v:?}");
        // The same gain spread evenly is sure
        let v = decide(&[s(5000, 800)], &[s(5000, 780)], &pieces(100, 800, 780));
        assert_eq!(v.reason, Reason::Better, "{v:?}");
    }

    #[test]
    fn the_sure_gain_is_the_same_every_time() {
        let pairs = pieces(60, 500, 440);
        assert_eq!(gain_low(&pairs), gain_low(&pairs));
        assert_eq!(gain_low(&[]), 0.0);
    }

    #[test]
    fn one_long_meeting_much_worse_blocks_it_a_short_one_does_not() {
        let pairs = [pieces(60, 600, 480), pieces(20, 150, 175)].concat();
        let v = decide(&[s(3000, 600), s(1000, 150)], &[s(3000, 480), s(1000, 175)], &pairs);
        assert_eq!(v.reason, Reason::OneMeetingWorse, "{v:?}");
        let pairs = [pieces(60, 600, 480), pieces(12, 90, 105)].concat();
        let v = decide(&[s(3000, 600), s(600, 90)], &[s(3000, 480), s(600, 105)], &pairs);
        assert_eq!(v.reason, Reason::Better, "{v:?}");
    }

    #[test]
    fn too_few_words_or_different_meetings_tell_nothing() {
        assert_eq!(decide(&[s(400, 80)], &[s(400, 40)], &pieces(8, 80, 40)).reason, Reason::TooLittleToTell);
        assert_eq!(decide(&[s(3000, 600)], &[s(2900, 400)], &pieces(60, 600, 400)).reason, Reason::TooLittleToTell);
        assert_eq!(decide(&[], &[], &[]).reason, Reason::TooLittleToTell);
    }
}
