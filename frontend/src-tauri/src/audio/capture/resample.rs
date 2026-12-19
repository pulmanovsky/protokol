// Bringing the computer's sound to the recording's rate: a capture made
// again on another output device may run at another rate than the one the
// recording began at

/// Turns samples at one rate into samples at another, one at a time, along
/// straight lines between neighbours (enough for speech). The same rate
/// passes as it comes
#[derive(Default)]
pub(crate) struct Resample {
    /// Where the next sample falls between `a` and `b`, in input samples
    t: f64,
    a: f32,
    b: f32,
    /// `b` holds an input sample
    primed: bool,
}

impl Resample {
    /// The next sample at `to` Hz from input at `from` Hz taken by `pull`;
    /// `None` when the input has run out for now (nothing is lost: the next
    /// call goes on from there)
    pub(crate) fn next(&mut self, from: u32, to: u32, mut pull: impl FnMut() -> Option<f32>) -> Option<f32> {
        if from == to || from == 0 || to == 0 {
            // A rate that comes back to the recording's starts afresh after it
            self.primed = false;
            return pull();
        }
        if !self.primed {
            self.b = pull()?;
            self.t = 1.0;
            self.primed = true;
        }
        while self.t >= 1.0 {
            let next = pull()?;
            self.a = self.b;
            self.b = next;
            self.t -= 1.0;
        }
        let sample = self.a + (self.b - self.a) * self.t as f32;
        self.t += from as f64 / to as f64;
        Some(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything `Resample` gives from `input`, taken `piece` samples at a time
    fn resampled(input: &[f32], from: u32, to: u32, piece: usize) -> Vec<f32> {
        let mut r = Resample::default();
        let mut out = Vec::new();
        let mut given = 0;
        loop {
            let upto = (given + piece).min(input.len());
            let mut queue: std::collections::VecDeque<f32> = input[given..upto].iter().copied().collect();
            given = upto;
            while let Some(x) = r.next(from, to, || queue.pop_front()) {
                out.push(x);
            }
            assert!(queue.is_empty(), "the input is all taken before it runs out");
            if given == input.len() {
                return out;
            }
        }
    }

    #[test]
    fn the_same_rate_passes_as_it_comes() {
        let input: Vec<f32> = (0..100).map(|i| i as f32).collect();
        assert_eq!(resampled(&input, 48_000, 48_000, 7), input);
    }

    #[test]
    fn a_headset_in_a_call_is_brought_to_the_recording_rate() {
        // 16 kHz to 48 kHz: three samples for each, along the lines between them
        let input: Vec<f32> = (0..1600).map(|i| i as f32).collect();
        let out = resampled(&input, 16_000, 48_000, 160);
        assert!((out.len() as i64 - 4797).abs() <= 3, "{}", out.len());
        for (k, y) in out.iter().enumerate() {
            assert!((y - k as f32 / 3.0).abs() < 1e-3, "sample {k}: {y}");
        }
    }

    #[test]
    fn a_faster_capture_is_brought_down() {
        let input: Vec<f32> = (0..4800).map(|i| i as f32).collect();
        let out = resampled(&input, 48_000, 16_000, 512);
        assert!((out.len() as i64 - 1600).abs() <= 1, "{}", out.len());
        for (k, y) in out.iter().enumerate() {
            assert!((y - 3.0 * k as f32).abs() < 1e-3, "sample {k}: {y}");
        }
    }

    #[test]
    fn pieces_of_any_size_give_the_same_sound() {
        // 44.1 kHz to 48 kHz, a tone; input that runs out mid-way loses nothing
        let input: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.05).sin()).collect();
        let whole = resampled(&input, 44_100, 48_000, input.len());
        assert!((whole.len() as i64 - 48_000).abs() <= 2, "{}", whole.len());
        for piece in [1, 3, 441, 1000] {
            assert_eq!(resampled(&input, 44_100, 48_000, piece), whole, "pieces of {piece}");
        }
    }

    #[test]
    fn a_rate_that_comes_back_passes_again() {
        let mut r = Resample::default();
        let mut queue: std::collections::VecDeque<f32> = (0..10).map(|i| i as f32).collect();
        assert_eq!(r.next(16_000, 48_000, || queue.pop_front()), Some(0.0));
        // Back at the recording's rate: the samples come as they are
        assert_eq!(r.next(48_000, 48_000, || queue.pop_front()), Some(2.0));
        assert_eq!(r.next(48_000, 48_000, || queue.pop_front()), Some(3.0));
    }
}
