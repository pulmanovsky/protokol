//! Waiting live pieces heard in one pass.
//!
//! Whisper looks at 30 s of sound every time, however short the piece is, so
//! a live piece of 5 s costs nearly as much as twice the speech. When speech
//! comes faster than the model hears it, pieces wait; heard one by one they
//! never catch up, and the text falls further behind until the recording
//! ends. Joined, they are heard in about half the time, and with fewer
//! mistakes, since more is known around each word. Nothing changes while the
//! text keeps pace: then no piece waits and each is heard alone.
//!
//! The joined pieces make one line. Whisper gives no times to split it by:
//! without its timestamp tokens (they are off, see `transcribe_audio_inner`)
//! it spreads the words over the whole 30 s.

use crate::audio::AudioChunk;

/// The most sound heard in one pass, pauses included. Longer ones are heard
/// no faster, and the end of a recording waits for the pass that is running.
pub const TOGETHER_MAX_S: f64 = 15.0;
/// After a longer pause a new line begins
const NEW_LINE_AFTER_S: f64 = 3.0;
/// The longest silence kept between two pieces
const PAUSE_MAX_S: f64 = 0.5;
const RATE: u32 = 16_000;

fn seconds(piece: &AudioChunk) -> f64 {
    piece.data.len() as f64 / piece.sample_rate as f64
}

fn end(piece: &AudioChunk) -> f64 {
    piece.timestamp + seconds(piece)
}

/// The silence kept between two pieces
fn pause(before: &AudioChunk, after: &AudioChunk) -> f64 {
    (after.timestamp - end(before)).clamp(0.0, PAUSE_MAX_S)
}

/// Can `next` be heard in the same pass as `pieces` (up to `max_s` in all)?
pub fn fits(pieces: &[AudioChunk], next: &AudioChunk, max_s: f64) -> bool {
    let Some(last) = pieces.last() else { return true };
    let so_far: f64 = pieces.iter().map(seconds).sum::<f64>() + pieces.windows(2).map(|w| pause(&w[0], &w[1])).sum::<f64>();
    last.sample_rate == RATE
        && next.sample_rate == RATE
        && next.timestamp - end(last) <= NEW_LINE_AFTER_S
        && so_far + pause(last, next) + seconds(next) <= max_s
}

/// The pieces of one pass as one sound, and how long they last in the
/// recording. One piece stays as it is.
pub fn join(mut pieces: Vec<AudioChunk>) -> Option<(AudioChunk, f64)> {
    let lasts = end(pieces.last()?) - pieces[0].timestamp;
    let rest = pieces.split_off(1);
    let mut joined = pieces.pop()?;
    let mut upto = end(&joined);
    for piece in rest {
        let silence = (piece.timestamp - upto).clamp(0.0, PAUSE_MAX_S) * RATE as f64;
        joined.data.resize(joined.data.len() + silence as usize, 0.0);
        joined.data.extend_from_slice(&piece.data);
        upto = end(&piece);
    }
    Some((joined, lasts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::recording_state::DeviceType;

    fn piece(timestamp: f64, seconds: f64) -> AudioChunk {
        AudioChunk {
            data: vec![0.1; (seconds * RATE as f64) as usize],
            sample_rate: RATE,
            timestamp,
            chunk_id: 0,
            device_type: DeviceType::Microphone,
        }
    }

    #[test]
    fn joined_pieces_keep_their_place_and_a_short_pause() {
        // 4 s, right after it 3 s, then 2 s after a pause of 2 s (0.5 s of it is kept)
        let (joined, lasts) = join(vec![piece(100.0, 4.0), piece(104.0, 3.0), piece(109.0, 2.0)]).unwrap();
        assert_eq!((joined.timestamp, lasts), (100.0, 11.0));
        assert_eq!(joined.data.len(), (9.5 * RATE as f64) as usize);
        assert_eq!(joined.data.iter().filter(|s| **s == 0.0).count(), RATE as usize / 2);
    }

    #[test]
    fn a_piece_alone_stays_as_it_is() {
        let (joined, lasts) = join(vec![AudioChunk { sample_rate: 48_000, ..piece(7.0, 3.0) }]).unwrap();
        assert_eq!((joined.timestamp, joined.sample_rate, joined.data.len(), lasts), (7.0, 48_000, 48_000, 1.0));
        assert!(join(Vec::new()).is_none());
    }

    #[test]
    fn a_pass_holds_no_more_than_it_may() {
        let pieces = [piece(0.0, 5.0), piece(5.0, 5.0)];
        assert!(fits(&[], &piece(0.0, 60.0), 20.0), "a piece is always heard, however long");
        assert!(fits(&pieces, &piece(10.0, 5.0), 15.0));
        assert!(!fits(&pieces, &piece(10.0, 5.1), 15.0));
        // The pause counts too, but only the part that is kept
        assert!(!fits(&pieces, &piece(12.0, 5.0), 15.0));
        assert!(fits(&pieces, &piece(12.0, 4.5), 15.0));
        let other_rate = AudioChunk { sample_rate: 48_000, ..piece(10.0, 1.0) };
        assert!(!fits(&pieces, &other_rate, 15.0));
    }

    #[test]
    fn a_long_pause_begins_a_new_line() {
        assert!(fits(&[piece(0.0, 2.0)], &piece(5.0, 2.0), 15.0));
        assert!(!fits(&[piece(0.0, 2.0)], &piece(5.5, 2.0), 15.0));
    }
}
