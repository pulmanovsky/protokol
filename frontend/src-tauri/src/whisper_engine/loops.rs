//! A phrase Whisper got stuck on: the same few words written over and over
//! instead of the speech that followed. whisper.cpp notices most of these by
//! itself and decodes again, but its last try is taken as it is.
//!
//! Such a run is written once, and the piece counts as not heard properly:
//! the caller hears it again otherwise (`speakers::words::transcribe_piece`).

use std::ops::Range;

/// The longest phrase looked for, in words
const MAX_PHRASE: usize = 16;

/// How many times in a row a phrase must stand to be a loop and not speech
/// («так, так, так» is said, a sentence is hardly ever said three times)
fn times_needed(phrase: usize) -> usize {
    match phrase {
        1 => 8,
        2..=4 => 4,
        _ => 3,
    }
}

/// With fewer words than this beside its loops a text is nothing but the
/// loop (Whisper does that over noise and silence)
const MIN_BESIDE: usize = 5;

/// One run of a repeated phrase, counted in words
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loop {
    /// The first word of the first copy
    pub from: usize,
    /// Words in the phrase
    pub phrase: usize,
    /// Whole copies in a row, the first one included
    pub times: usize,
    /// Words of a last copy cut short by the end of the text
    tail: usize,
}

impl Loop {
    /// The words left out: every copy but the first
    fn extra(&self) -> Range<usize> {
        self.from + self.phrase..self.from + self.phrase * self.times + self.tail
    }
}

/// The same word whatever its case and the punctuation around it
fn plain(word: &str) -> String {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    if core.is_empty() { word.to_string() } else { core.to_lowercase() }
}

/// Every loop of a text, in order
pub fn find(words: &[&str]) -> Vec<Loop> {
    let w: Vec<String> = words.iter().map(|x| plain(x)).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let found = (1..=MAX_PHRASE.min((w.len() - i) / 2)).find_map(|n| {
            let phrase = &w[i..i + n];
            let times = 1 + w[i + n..].chunks_exact(n).take_while(|c| *c == phrase).count();
            (times >= times_needed(n)).then_some((n, times))
        });
        let Some((phrase, times)) = found else {
            i += 1;
            continue;
        };
        let end = i + phrase * times;
        let rest = &w[end..];
        let tail = if rest.len() < phrase && *rest == w[i..i + rest.len()] { rest.len() } else { 0 };
        out.push(Loop { from: i, phrase, times, tail });
        i = end + tail;
    }
    out
}

/// A text with every loop written once, or empty when it was nothing but loops
pub struct Cut {
    pub text: String,
    pub loops: Vec<Loop>,
    /// What was left out: characters of the words joined with single spaces
    dropped: Vec<Range<usize>>,
    /// The copies that stayed, in characters of the same text
    kept: Vec<Range<usize>>,
}

/// Writes each loop of `text` once
pub fn cut(text: &str) -> Cut {
    let words: Vec<&str> = text.split_whitespace().collect();
    let loops = find(&words);
    // Where each word begins in the words joined with single spaces
    let mut at = Vec::with_capacity(words.len() + 1);
    let mut pos = 0;
    for w in &words {
        at.push(pos);
        pos += w.chars().count() + 1;
    }
    at.push(pos);
    let chars = |r: Range<usize>| at[r.start]..at[r.end];
    let dropped: Vec<Range<usize>> = loops.iter().map(|l| chars(l.extra())).collect();
    let kept = loops.iter().map(|l| chars(l.from..l.from + l.phrase)).collect();
    let beside = words.len() - loops.iter().map(|l| l.extra().end - l.from).sum::<usize>();
    let text = if !loops.is_empty() && beside < MIN_BESIDE {
        String::new()
    } else {
        (0..words.len()).filter(|i| !loops.iter().any(|l| l.extra().contains(i))).map(|i| words[i]).collect::<Vec<_>>().join(" ")
    };
    Cut { text, loops, dropped, kept }
}

impl Cut {
    /// Token marks (place in the raw text, seconds, probability) without
    /// those of the words left out, on the places of the text that stayed.
    /// The copy that stayed is not to be trusted: its probability is 0, so
    /// its words are underlined. `lead` = spaces before the raw text.
    pub fn marks(&self, marks: &[(usize, f64, f32)], lead: usize) -> Vec<(usize, f64, f32)> {
        marks
            .iter()
            .filter_map(|&(o, t, p)| {
                // A token's own space belongs to its word, not to the one before
                let word = (o + 1).saturating_sub(lead);
                if self.dropped.iter().any(|d| d.contains(&word)) {
                    return None;
                }
                let before: usize = self.dropped.iter().filter(|d| d.end <= word).map(|d| d.len()).sum();
                let p = if self.kept.iter().any(|k| k.contains(&word)) { 0.0 } else { p };
                Some((o - before, t, p))
            })
            .collect()
    }

    /// Characters left out
    pub fn dropped_len(&self) -> usize {
        self.dropped.iter().map(|d| d.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(before: usize, phrase: &str, times: usize, after: usize) -> String {
        let mut v: Vec<String> = (0..before).map(|i| format!("початок{i}")).collect();
        v.extend(std::iter::repeat(phrase.to_string()).take(times));
        v.extend((0..after).map(|i| format!("кінець{i}")));
        v.join(" ")
    }

    #[test]
    fn a_loop_is_written_once_however_long() {
        for times in [4, 5, 12, 26, 64] {
            let c = cut(&text(10, "дякую за увагу", times, 7));
            assert_eq!(c.text, text(10, "дякую за увагу", 1, 7), "{times} times");
            assert_eq!(c.loops.len(), 1);
            assert_eq!((c.loops[0].from, c.loops[0].phrase, c.loops[0].times), (10, 3, times));
        }
    }

    #[test]
    fn punctuation_and_case_do_not_hide_a_loop() {
        let c = cut("Отже, на цьому все на сьогодні, дякую за увагу. Дякую за увагу, дякую за увагу! дякую за увагу");
        assert_eq!(c.text, "Отже, на цьому все на сьогодні, дякую за увагу.");
    }

    #[test]
    fn nothing_but_a_loop_gives_no_text() {
        for t in [text(0, "дякую за увагу", 30, 0), text(2, "дякую", 40, 2), text(1, "до побачення", 9, 0)] {
            let c = cut(&t);
            assert_eq!(c.text, "");
            assert!(!c.loops.is_empty());
        }
    }

    #[test]
    fn a_copy_cut_short_at_the_end_goes_too() {
        let c = cut(&(text(6, "одне й те саме", 6, 0) + " одне й"));
        assert_eq!(c.text, text(6, "одне й те саме", 1, 0));
        // The same words after the loop with more text behind them stay
        let c = cut(&(text(2, "одне й те саме", 6, 0) + " одне й друге слово"));
        assert_eq!(c.text, text(2, "одне й те саме", 1, 0) + " одне й друге слово");
    }

    #[test]
    fn whole_sentences_and_two_loops_are_found() {
        let c = cut(&text(2, "наступна зустріч відбудеться у вівторок о десятій", 3, 5));
        assert_eq!(c.loops[0].phrase, 7);
        assert_eq!(c.text, text(2, "наступна зустріч відбудеться у вівторок о десятій", 1, 5));
        let two = format!("{} {}", text(1, "добрий день", 9, 1), text(1, "до побачення", 5, 1));
        assert_eq!(cut(&two).loops.len(), 2);
    }

    #[test]
    fn speech_that_repeats_a_little_is_no_loop() {
        for said in [
            "так так так добре",
            "ні ні ні ні ні зачекайте",
            "дуже дякую дуже дякую дуже дякую",
            "нуль нуль нуль один нуль нуль нуль два",
            "ми це зробимо ми це зробимо завтра",
            "",
            "слово",
        ] {
            let c = cut(said);
            assert!(c.loops.is_empty(), "{said}");
            assert_eq!(c.text, said);
        }
    }

    #[test]
    fn times_of_the_words_around_a_loop_stay_right() {
        // One token a word, a second apart; the raw text begins with a space
        let raw = text(3, "раз два три", 10, 3);
        let (mut marks, mut o) = (Vec::new(), 0);
        for (i, w) in raw.split(' ').enumerate() {
            marks.push((o, i as f64, 0.9f32));
            o += w.chars().count() + 1;
        }
        let c = cut(&raw);
        let left = c.marks(&marks, 1);
        let words: Vec<&str> = c.text.split(' ').collect();
        assert_eq!(left.len(), words.len());
        let times: Vec<f64> = left.iter().map(|m| m.1).collect();
        assert_eq!(times, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 33.0, 34.0, 35.0]);
        // The phrase itself is not to be trusted
        let probs: Vec<f32> = left.iter().map(|m| m.2).collect();
        assert_eq!(probs, [0.9, 0.9, 0.9, 0.0, 0.0, 0.0, 0.9, 0.9, 0.9]);
        // Places are those of the shorter text
        let mut at = 0;
        for (m, w) in left.iter().zip(&words) {
            assert_eq!(m.0, at);
            at += w.chars().count() + 1;
        }
        assert_eq!(o - c.dropped_len(), at);
    }
}
