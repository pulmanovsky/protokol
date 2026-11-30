//! Takes the computer's sound out of the microphone channel.
//!
//! The loudspeakers play the call and the microphone hears it again a moment
//! later, so the microphone channel holds the guests next to the user. The
//! sound sent to the loudspeakers is known (the system channel), so what it
//! becomes in the microphone can be learnt and taken away:
//!
//! 1. the delay between the two channels is found from the rise and fall of
//!    their loudness in 32 bands;
//! 2. in every frequency bin a filter predicts the echo from the last 170 ms
//!    of the system channel, and the prediction is subtracted;
//! 3. what the filters could not predict is turned down, deeper while only
//!    the loudspeakers sound.
//!
//! Until an echo is found nothing is changed, so a recording made with
//! headphones passes as it is. Both channels come out later by the same
//! span, and that span is not lost: the start of the output is the start of
//! the input, and `finish` gives the end.

use std::collections::VecDeque;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// Seconds of the system channel a filter looks back over
const TAIL_S: f32 = 0.17;
/// Seconds the microphone waits, so that a system channel that comes late is
/// still in time for it
const AHEAD_S: f32 = 0.256;
/// The filters start this many frames before the delay that was found
const EARLY: isize = 4;
/// The longest delay looked for, seconds
const LATEST_S: f32 = 1.0;

/// How sure a filter is of a tap at the start (as a share of the system
/// channel's power)
const UNSURE: f32 = 1.0;
/// How much of a tap is kept from frame to frame: below 1 the room is taken
/// to change slowly
const KEPT: f32 = 0.9997;
/// The step of the hasty filters
const HASTE: f32 = 0.3;
/// How fast the errors of both sets of filters are followed, per frame
const OFF_RATE: f32 = 0.15;
/// Frames the hasty filters must stay clearly better before they are followed
const BETTER_FOR: u32 = 30;
/// The system channel counts as sounding above this power
const SOUNDING: f32 = 1e-7;

/// Deepest cut while only the loudspeakers sound, and while the user speaks too
const CUT_ALONE: f32 = 0.01;
const CUT_WITH_VOICE: f32 = 0.18;
/// The room's noise is the least the microphone held in this many
/// half-seconds (and the one that runs)
const NOISE_OVER: usize = 6;
/// Frames the microphone's mean needs after the microphone is switched on
const AWAKE: u32 = 20;
/// An echo fades this much from frame to frame after its cause stopped
const FADE: f32 = 0.873;

pub struct EchoCanceller {
    sample_rate: u32,
    n: usize,
    hop: usize,
    bins: usize,
    taps: usize,
    ahead: usize,
    rows: usize,
    window: Vec<f32>,
    scale: f32,
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
    time: Vec<f32>,
    spectrum: Vec<Complex32>,

    /// The last frame's worth of each channel, and what has not filled a hop yet
    mic_last: Vec<f32>,
    sys_last: Vec<f32>,
    mic_new: Vec<f32>,
    sys_new: Vec<f32>,
    /// The system channel waits as long as the microphone does
    sys_wait: VecDeque<f32>,

    /// Spectra kept: `rows` frames of the system channel, `ahead + 1` of the microphone
    sys_frames: Vec<Complex32>,
    mic_frames: Vec<Complex32>,
    sys_power: Vec<f32>,
    frames: usize,

    delay: DelayFinder,
    lag: Option<isize>,

    /// Filter taps and how unsure each is, `bins × taps`; the system channel
    /// as the taps see it sits in `seen` as a ring with its newest frame at `head`
    w: Vec<Complex32>,
    p: Vec<f32>,
    seen: Vec<Complex32>,
    seen_power: Vec<f32>,
    head: usize,
    /// The power of what is not echo, by bin
    other: Vec<f32>,
    worse: u32,
    /// A second, hasty set of filters for the bins under 8 kHz. The careful
    /// filters take a sudden change of the room for a voice and follow it
    /// slowly; when the hasty ones predict the echo better for a while, the
    /// careful ones take their taps over.
    hasty: Vec<Complex32>,
    hasty_bins: usize,
    /// How far off both sets of filters have been lately (bins under 8 kHz)
    careful_off: f32,
    hasty_off: f32,
    hasty_better: u32,
    hasty_worse: u32,

    /// What is left of the echo after the filters
    error_mean: Vec<f32>,
    echo_mean: Vec<f32>,
    leak_top: f32,
    leak_bottom: f32,
    left: Vec<f32>,
    error_power: Vec<f32>,
    gain: Vec<f32>,
    alone: f32,
    /// The room's own noise, by bin: the least that the microphone held,
    /// apart from the echo the filters took, in the last three seconds or so
    mic_mean: Vec<f32>,
    noise: Vec<f32>,
    low_now: Vec<f32>,
    lows: Vec<f32>,
    low_at: usize,
    low_frames: usize,
    awake: u32,

    /// For the journal: the microphone's power while the system channel
    /// sounded, what the filters left of it, and what was given out; how
    /// often the filters followed a change and how often they started again
    heard: [f64; 3],
    followed: u32,
    restarted: u32,

    add: Vec<f32>,
    lead: usize,
    taken: usize,
    given: usize,
    finished: bool,
}

impl EchoCanceller {
    pub fn new(sample_rate: u32) -> Self {
        let n = ((sample_rate as f32 / 48_000.0 * 1024.0) as usize).next_power_of_two().max(256);
        let hop = n / 4;
        let bins = n / 2 + 1;
        let per_second = sample_rate as f32 / hop as f32;
        let taps = (TAIL_S * per_second).ceil() as usize;
        let ahead = (AHEAD_S * per_second).ceil() as usize;
        let latest = (LATEST_S * per_second).ceil() as usize;
        let rows = ahead + latest + taps + 16;
        let mut planner = RealFftPlanner::<f32>::new();
        let window: Vec<f32> = (0..n)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos())
            .collect();
        Self {
            sample_rate,
            n,
            hop,
            bins,
            taps,
            ahead,
            rows,
            scale: 4.0 / n as f32,
            fft: planner.plan_fft_forward(n),
            ifft: planner.plan_fft_inverse(n),
            time: vec![0.0; n],
            spectrum: vec![Complex32::default(); bins],
            mic_last: vec![0.0; n],
            sys_last: vec![0.0; n],
            mic_new: Vec::new(),
            sys_new: Vec::new(),
            sys_wait: VecDeque::new(),
            sys_frames: vec![Complex32::default(); rows * bins],
            mic_frames: vec![Complex32::default(); (ahead + 1) * bins],
            sys_power: vec![0.0; rows],
            frames: 0,
            delay: DelayFinder::new(sample_rate, n, (ahead as isize - EARLY - 2).max(0) as usize / 2, latest / 2),
            lag: None,
            w: vec![Complex32::default(); bins * taps],
            p: vec![UNSURE; bins * taps],
            seen: vec![Complex32::default(); bins * taps],
            seen_power: vec![0.0; taps],
            head: 0,
            other: vec![0.0; bins],
            worse: 0,
            hasty: vec![Complex32::default(); (8000 * n / sample_rate as usize).min(bins) * taps],
            hasty_bins: (8000 * n / sample_rate as usize).min(bins),
            careful_off: 0.0,
            hasty_off: 0.0,
            hasty_better: 0,
            hasty_worse: 0,
            error_mean: vec![0.0; bins],
            echo_mean: vec![0.0; bins],
            leak_top: 1e-12,
            leak_bottom: 1e-12,
            left: vec![0.0; bins],
            error_power: vec![0.0; bins],
            gain: vec![1.0; bins],
            alone: 0.0,
            mic_mean: vec![0.0; bins],
            noise: vec![0.0; bins],
            low_now: vec![f32::INFINITY; bins],
            lows: vec![f32::INFINITY; NOISE_OVER * bins],
            low_at: 0,
            low_frames: 0,
            awake: 0,
            heard: [0.0; 3],
            followed: 0,
            restarted: 0,
            add: vec![0.0; n],
            lead: n - hop,
            taken: 0,
            given: 0,
            finished: false,
            window,
        }
    }

    /// The delay of the echo that was found, in milliseconds: how much later
    /// the microphone hears what the system channel holds
    pub fn delay_ms(&self) -> Option<f32> {
        self.lag.map(|lag| lag as f32 * self.hop as f32 * 1000.0 / self.sample_rate as f32)
    }

    /// Takes the same span of both channels and gives back what is ready of
    /// both: the microphone without the echo and the system channel as it was
    pub fn process(&mut self, mic: &[f32], sys: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let len = mic.len().max(sys.len());
        if self.finished {
            // Sound that still comes after the end passes as it is
            let whole = |sound: &[f32]| sound.iter().copied().chain(std::iter::repeat(0.0)).take(len).collect();
            return (whole(mic), whole(sys));
        }
        self.taken += len;
        self.mic_new.extend_from_slice(mic);
        self.mic_new.resize(self.mic_new.len() + len - mic.len(), 0.0);
        self.sys_new.extend_from_slice(sys);
        self.sys_new.resize(self.sys_new.len() + len - sys.len(), 0.0);
        self.sys_wait.extend(sys.iter().copied());
        self.sys_wait.extend(std::iter::repeat(0.0).take(len - sys.len()));

        let mut out = Vec::with_capacity(len);
        let mut at = 0;
        while self.mic_new.len() - at >= self.hop {
            self.step(at, &mut out);
            at += self.hop;
        }
        self.mic_new.drain(..at);
        self.sys_new.drain(..at);

        self.given += out.len();
        let sys_out = self.sys_wait.drain(..out.len()).collect();
        (out, sys_out)
    }

    /// The end of both channels that was still waiting. After it nothing
    /// waits any more: what is given later comes back as it is.
    pub fn finish(&mut self) -> (Vec<f32>, Vec<f32>) {
        if self.finished {
            return (Vec::new(), Vec::new());
        }
        let owed = self.taken - self.given;
        let taken = self.taken;
        let (mut mic, mut sys) = (Vec::with_capacity(owed), Vec::with_capacity(owed));
        let silence = vec![0.0; self.hop];
        while mic.len() < owed {
            let (m, s) = self.process(&silence, &silence);
            mic.extend(m);
            sys.extend(s);
        }
        mic.truncate(owed);
        sys.truncate(owed);
        self.taken = taken;
        self.given = taken;
        self.finished = true;
        if self.heard[0] > 0.0 {
            let down = |left: f64| -10.0 * (left / self.heard[0]).max(1e-12).log10();
            log::info!(
                "Echo: where only the computer's sound was heard, the microphone went down by {:.0} dB after the filters and by {:.0} dB in all; the filters followed a change {} times and started again {} times",
                down(self.heard[1]), down(self.heard[2]), self.followed, self.restarted
            );
        }
        (mic, sys)
    }

    /// One more hop of both channels (it starts at `at` in what is new)
    fn step(&mut self, at: usize, out: &mut Vec<f32>) {
        let (n, hop, bins) = (self.n, self.hop, self.bins);

        // Spectra of the newest frame of both channels
        self.mic_last.copy_within(hop.., 0);
        self.mic_last[n - hop..].copy_from_slice(&self.mic_new[at..at + hop]);
        self.sys_last.copy_within(hop.., 0);
        self.sys_last[n - hop..].copy_from_slice(&self.sys_new[at..at + hop]);

        let row = self.frames % self.rows;
        for (t, (s, w)) in self.time.iter_mut().zip(self.sys_last.iter().zip(&self.window)) {
            *t = s * w;
        }
        let sys_row = &mut self.sys_frames[row * bins..(row + 1) * bins];
        let _ = self.fft.process(&mut self.time, sys_row);
        let mut power = 0.0;
        for x in sys_row.iter_mut() {
            *x *= self.scale;
            power += x.norm_sqr();
        }
        self.sys_power[row] = power;

        let mic_at = self.frames % (self.ahead + 1);
        for (t, (s, w)) in self.time.iter_mut().zip(self.mic_last.iter().zip(&self.window)) {
            *t = s * w;
        }
        let mic_row = &mut self.mic_frames[mic_at * bins..(mic_at + 1) * bins];
        let _ = self.fft.process(&mut self.time, mic_row);
        for y in mic_row.iter_mut() {
            *y *= self.scale;
        }

        let found = self.delay.push(
            &self.sys_frames[row * bins..(row + 1) * bins],
            &self.mic_frames[mic_at * bins..(mic_at + 1) * bins],
        );

        // The microphone frame that has waited long enough
        if self.frames >= self.ahead {
            let frame = self.frames - self.ahead;
            if found != self.lag {
                let moved = found.zip(self.lag).map(|(new, old)| new - old);
                self.lag = found;
                if let Some(ms) = self.delay_ms() {
                    log::info!("The computer's sound is heard in the microphone {ms:.0} ms later; it is taken out of the microphone channel");
                }
                self.start_filters(frame, moved);
            }
            self.cancel(frame);

            // Back to samples
            self.spectrum[0].im = 0.0;
            self.spectrum[bins - 1].im = 0.0;
            let _ = self.ifft.process(&mut self.spectrum, &mut self.time);
            let back = 1.0 / (n as f32 * self.scale * 1.5);
            for ((a, t), w) in self.add.iter_mut().zip(&self.time).zip(&self.window) {
                *a += t * w * back;
            }
            let skip = self.lead.min(hop);
            self.lead -= skip;
            out.extend_from_slice(&self.add[skip..hop]);
            self.add.copy_within(hop.., 0);
            self.add[n - hop..].fill(0.0);
        }
        self.frames += 1;
    }

    /// The system frame that tap `tap` sees while microphone frame `frame` is cleaned
    fn row_for(&self, frame: usize, tap: usize) -> Option<usize> {
        let lag = self.lag?;
        let at = frame as isize - lag + EARLY - tap as isize;
        (at >= 0 && at as usize <= self.frames && self.frames - (at as usize) < self.rows).then(|| at as usize % self.rows)
    }

    /// The system channel is laid out for the delay that was found. The
    /// filters start from nothing, or, when the delay only moved by `moved`
    /// frames, keep what they learnt, moved by as much.
    fn start_filters(&mut self, frame: usize, moved: Option<isize>) {
        let taps = self.taps;
        match moved {
            Some(moved) if moved.unsigned_abs() < taps => {
                // A tap that saw the system channel `j` frames back now sees it `j - moved` back
                let from = |j: usize| j.checked_add_signed(moved).filter(|&from| from < taps);
                for k in 0..self.bins {
                    let old_w = self.w[k * taps..(k + 1) * taps].to_vec();
                    let old_p = self.p[k * taps..(k + 1) * taps].to_vec();
                    let size = old_w.iter().map(|w| w.norm_sqr()).sum::<f32>() / taps as f32;
                    for j in 0..taps {
                        self.w[k * taps + j] = from(j).map_or(Complex32::default(), |from| old_w[from]);
                        self.p[k * taps + j] = from(j).map_or(size.max(1e-6), |from| old_p[from].max(0.03 * size));
                    }
                }
                for k in 0..self.hasty_bins {
                    let old = self.hasty[k * taps..(k + 1) * taps].to_vec();
                    for j in 0..taps {
                        self.hasty[k * taps + j] = from(j).map_or(Complex32::default(), |from| old[from]);
                    }
                }
            }
            _ => {
                self.w.fill(Complex32::default());
                self.p.fill(UNSURE);
                self.hasty.fill(Complex32::default());
            }
        }
        self.other.fill(0.0);
        self.worse = 0;
        self.careful_off = 0.0;
        self.hasty_off = 0.0;
        self.hasty_better = 0;
        self.hasty_worse = 0;
        self.head = 0;
        // `cancel` moves `head` on by one and puts the newest frame there, so
        // tap `tap` of that frame belongs in slot `1 - tap`
        for tap in 1..self.taps {
            let slot = (1 + self.taps - tap) % self.taps;
            let row = self.row_for(frame, tap);
            self.seen_power[slot] = row.map_or(0.0, |row| self.sys_power[row]);
            for k in 0..self.bins {
                self.seen[k * self.taps + slot] = row.map_or(Complex32::default(), |row| self.sys_frames[row * self.bins + k]);
            }
        }
    }

    /// Leaves microphone frame `frame`, without the echo, in `self.spectrum`
    fn cancel(&mut self, frame: usize) {
        let (bins, taps) = (self.bins, self.taps);
        let mic_at = frame % (self.ahead + 1);
        self.spectrum.copy_from_slice(&self.mic_frames[mic_at * bins..(mic_at + 1) * bins]);
        // A microphone that is switched off gives exact silence
        let off = self.spectrum.iter().all(|y| y.norm_sqr() < 1e-18);
        if off {
            self.awake = 0;
        }
        if self.lag.is_none() {
            if !off {
                self.hear_the_room();
            }
            return;
        }

        // The newest system frame the taps see
        self.head = (self.head + 1) % taps;
        let row = self.row_for(frame, 0);
        self.seen_power[self.head] = row.map_or(0.0, |row| self.sys_power[row]);
        for k in 0..bins {
            self.seen[k * taps + self.head] = row.map_or(Complex32::default(), |row| self.sys_frames[row * bins + k]);
        }
        let sounding = self.seen_power.iter().any(|&power| power > SOUNDING);
        // Switched off: nothing to clean, and nothing about the room to learn from
        if off {
            return;
        }

        let mut echo = vec![Complex32::default(); bins];
        let mut heard = (0.0f32, 0.0f32);
        if sounding {
            let (mut mic_power, mut error_power) = (0.0, 0.0);
            let (mut careful_error, mut hasty_error) = (0.0, 0.0);
            let drift = 1.0 - KEPT * KEPT;
            for k in 1..bins {
                let w = &mut self.w[k * taps..(k + 1) * taps];
                let p = &mut self.p[k * taps..(k + 1) * taps];
                let x = &self.seen[k * taps..(k + 1) * taps];
                let y = self.spectrum[k];

                // Tap `j` sees the frame in slot `head - j`
                let slot = |j: usize| (self.head + taps - j) % taps;
                let (mut guess, mut spread, mut power) = (Complex32::default(), 0.0, 0.0);
                for j in 0..taps {
                    let x = x[slot(j)];
                    guess += w[j] * x;
                    spread += p[j] * x.norm_sqr();
                    power += x.norm_sqr();
                }
                let error = y - guess;
                let error_sq = error.norm_sqr();

                if k < self.hasty_bins {
                    let hasty = &mut self.hasty[k * taps..(k + 1) * taps];
                    let mut guess = Complex32::default();
                    for j in 0..taps {
                        guess += hasty[j] * x[slot(j)];
                    }
                    let error = y - guess;
                    let step = error * (HASTE / (power + 1e-20));
                    for j in 0..taps {
                        hasty[j] += x[slot(j)].conj() * step;
                    }
                    careful_error += error_sq;
                    hasty_error += error.norm_sqr();
                }
                let other = self.other[k].max(error_sq);
                let whole = spread + other + 1e-20;
                let mut size = 0.0;
                for j in 0..taps {
                    size += w[j].norm_sqr();
                }
                let least = drift * 0.01 * size / taps as f32 + 1e-12;
                for j in 0..taps {
                    let x = x[slot(j)];
                    let share = p[j] / whole;
                    w[j] = (w[j] + x.conj() * error * share) * KEPT;
                    p[j] = KEPT * KEPT * (1.0 - share * x.norm_sqr()) * p[j] + (drift * w[j].norm_sqr()).max(least);
                }
                self.other[k] = 0.9 * self.other[k] + 0.1 * error_sq;

                echo[k] = guess;
                self.spectrum[k] = error;
                mic_power += y.norm_sqr();
                error_power += error_sq;
            }

            // The hasty filters have predicted the echo clearly better for a
            // while: the room or the delay has changed
            self.careful_off += OFF_RATE * (careful_error - self.careful_off);
            self.hasty_off += OFF_RATE * (hasty_error - self.hasty_off);
            self.hasty_better = if self.hasty_off < 0.5 * self.careful_off { self.hasty_better + 1 } else { 0 };
            self.hasty_worse = if self.hasty_off > 2.0 * self.careful_off { self.hasty_worse + 1 } else { 0 };
            if self.hasty_better >= BETTER_FOR {
                log::debug!("Echo: the room or the delay changed, the filters follow");
                self.followed += 1;
                self.hasty_better = 0;
                let low = self.hasty_bins * taps;
                self.w[..low].copy_from_slice(&self.hasty);
                for k in 1..bins {
                    let size: f32 = self.w[k * taps..(k + 1) * taps].iter().map(|w| w.norm_sqr()).sum::<f32>() / taps as f32;
                    let unsure = if k < self.hasty_bins { 0.03 * size } else { 0.3 * size + 1e-6 };
                    for p in &mut self.p[k * taps..(k + 1) * taps] {
                        *p = p.max(unsure);
                    }
                }
            } else if self.hasty_worse >= 60 {
                self.hasty_worse = 0;
                let low = self.hasty_bins * taps;
                self.hasty.copy_from_slice(&self.w[..low]);
            }

            // Filters that make the microphone louder have lost the room: start again
            if error_power > 2.0 * mic_power {
                self.worse += 1;
                if self.worse > 40 {
                    log::debug!("Echo: the filters made the microphone louder and start again");
                    self.restarted += 1;
                    self.spectrum.copy_from_slice(&self.mic_frames[mic_at * bins..(mic_at + 1) * bins]);
                    self.start_filters(frame + 1, None);
                    return;
                }
            } else {
                self.worse = 0;
            }
            heard = (mic_power, error_power);
        }

        self.hear_the_room();
        self.turn_down(&echo, sounding);
        // The journal counts where only the computer's sound was heard
        if sounding && self.alone >= 0.9 {
            self.heard[0] += heard.0 as f64;
            self.heard[1] += heard.1 as f64;
            self.heard[2] += self.spectrum[1..].iter().map(|y| y.norm_sqr() as f64).sum::<f64>();
        }
    }

    /// The room's noise is taken from `self.spectrum`: the microphone as it
    /// came, or what the filters left of it
    fn hear_the_room(&mut self) {
        let bins = self.bins;
        self.awake += 1;
        for k in 1..bins {
            let power = self.spectrum[k].norm_sqr();
            self.mic_mean[k] = if self.awake == 1 { power } else { self.mic_mean[k] + 0.1 * (power - self.mic_mean[k]) };
        }
        // The frames in which the microphone was switched on are not the room
        if self.awake < AWAKE {
            return;
        }
        for k in 1..bins {
            self.low_now[k] = self.low_now[k].min(self.mic_mean[k]);
            let low = (0..NOISE_OVER).fold(self.low_now[k], |low, i| low.min(self.lows[i * bins + k]));
            self.noise[k] = low;
        }
        self.low_frames += 1;
        if self.low_frames * self.hop * 2 >= self.sample_rate as usize {
            self.lows[self.low_at * bins..(self.low_at + 1) * bins].copy_from_slice(&self.low_now);
            self.low_at = (self.low_at + 1) % NOISE_OVER;
            self.low_now.fill(f32::INFINITY);
            self.low_frames = 0;
        }
    }

    /// Turns down what the filters left of the echo in `self.spectrum`
    fn turn_down(&mut self, echo: &[Complex32], sounding: bool) {
        let bins = self.bins;
        let per_frame = self.hop as f32 / self.sample_rate as f32;

        // How much of the predicted echo is still in the error: where the
        // error's power rises and falls with the prediction's, it is echo
        if sounding {
            let (mut top, mut bottom, mut errors, mut echoes) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for k in 1..bins {
                let error = self.spectrum[k].norm_sqr();
                let guess = echo[k].norm_sqr();
                let (de, dy) = (error - self.error_mean[k], guess - self.echo_mean[k]);
                top += de * dy;
                bottom += dy * dy;
                self.error_mean[k] += per_frame * de;
                self.echo_mean[k] += per_frame * dy;
                errors += error;
                echoes += guess;
            }
            let bottom = bottom.sqrt();
            if bottom > 0.0 && errors > 0.0 {
                let rate = (2.0 * per_frame * echoes / errors).min(0.5 * per_frame);
                self.leak_top += rate * (top / bottom - self.leak_top);
                self.leak_bottom += rate * (bottom - self.leak_bottom);
                self.leak_bottom = self.leak_bottom.max(1e-12);
                self.leak_top = self.leak_top.clamp(0.005 * self.leak_bottom, self.leak_bottom);
            }
        }
        let leak = (2.0 * self.leak_top / self.leak_bottom).min(1.0);

        // The echo that is left, by bin; it fades after its cause stopped
        let from = (200.0 * self.n as f32 / self.sample_rate as f32) as usize;
        let to = ((4000.0 * self.n as f32 / self.sample_rate as f32) as usize).min(bins);
        let (mut left, mut all) = (0.0, 0.0);
        for k in 1..bins {
            self.left[k] = (FADE * self.left[k]).max(leak * echo[k].norm_sqr());
            let error = self.spectrum[k].norm_sqr();
            self.error_power[k] = 0.5 * self.error_power[k] + 0.5 * error;
            if (from..to).contains(&k) {
                left += self.left[k];
                all += self.error_power[k];
            }
        }
        // Is anything in the microphone besides the echo?
        let alone = if all > 0.0 { ((left / all - 0.15) / 0.35).clamp(0.0, 1.0) } else { 0.0 };
        self.alone = 0.6 * self.alone + 0.4 * alone;
        let cut = CUT_WITH_VOICE + (CUT_ALONE - CUT_WITH_VOICE) * self.alone;

        for k in 1..bins {
            let gain = if self.left[k] > 0.0 {
                // Never under the room's own noise: a channel that falls silent
                // whenever the loudspeakers sound would be heard to pump
                let least = (1.5 * self.noise[k] / (self.error_power[k] + 1e-20)).sqrt().clamp(cut, 1.0);
                (1.0 - self.left[k] / (self.error_power[k] + 1e-20)).max(least)
            } else {
                1.0
            };
            self.gain[k] = if gain < self.gain[k] { gain } else { self.gain[k] + 0.3 * (gain - self.gain[k]) };
            self.spectrum[k] *= self.gain[k];
        }
    }
}

const BANDS: usize = 32;
/// The share of a new step in the running score of a delay
const SCORE_RATE: f32 = 1.0 / 128.0;
/// Steps a delay must have been tried on before it can be chosen
const TRIED: u32 = 100;

/// Finds how much later the microphone hears the system channel. Both
/// channels are reduced to one bit per band and step (is the band louder than
/// usual?), and the delay at which the bits agree most often wins.
struct DelayFinder {
    edges: Vec<usize>,
    sys_sum: [f32; BANDS],
    mic_sum: [f32; BANDS],
    sys_mean: [f32; BANDS],
    mic_mean: [f32; BANDS],
    sys_floor: f32,
    mic_floor: f32,
    half: bool,
    sys_bits: Vec<u32>,
    mic_bits: Vec<u32>,
    sys_live: Vec<bool>,
    mic_live: Vec<bool>,
    steps: usize,
    /// How many steps the microphone may be ahead of the system channel
    back: usize,
    score: Vec<f32>,
    tried: Vec<u32>,
    lag: Option<isize>,
    rival: Option<(isize, u32)>,
}

impl DelayFinder {
    fn new(sample_rate: u32, n: usize, back: usize, fore: usize) -> Self {
        let bin = |hz: f32| (hz * n as f32 / sample_rate as f32).round() as usize;
        let (low, high) = (200.0f32, 6000.0f32.min(sample_rate as f32 * 0.45));
        let mut edges: Vec<usize> = (0..=BANDS)
            .map(|b| bin(low * (high / low).powf(b as f32 / BANDS as f32)))
            .collect();
        for b in 1..=BANDS {
            edges[b] = edges[b].max(edges[b - 1] + 1);
        }
        let span = back + fore + 2;
        Self {
            edges,
            sys_sum: [0.0; BANDS],
            mic_sum: [0.0; BANDS],
            sys_mean: [0.0; BANDS],
            mic_mean: [0.0; BANDS],
            sys_floor: 0.0,
            mic_floor: 0.0,
            half: false,
            sys_bits: vec![0; span],
            mic_bits: vec![0; span],
            sys_live: vec![false; span],
            mic_live: vec![false; span],
            steps: 0,
            back,
            score: vec![0.0; back + fore + 1],
            tried: vec![0; back + fore + 1],
            lag: None,
            rival: None,
        }
    }

    /// Takes one frame of both channels; gives the delay in frames once it is known
    fn push(&mut self, sys: &[Complex32], mic: &[Complex32]) -> Option<isize> {
        for b in 0..BANDS {
            for k in self.edges[b]..self.edges[b + 1].min(sys.len()) {
                self.sys_sum[b] += sys[k].norm_sqr();
                self.mic_sum[b] += mic[k].norm_sqr();
            }
        }
        self.half = !self.half;
        if self.half {
            return self.lag.map(|lag| lag * 2);
        }

        let span = self.sys_bits.len();
        let at = self.steps % span;
        // One bit per band: is the band stronger than usual against the rest
        // of its own frame? Loudness itself is left out: two people who happen
        // to talk at once are both loud, without one being the other's echo.
        let bits = |sum: &mut [f32; BANDS], mean: &mut [f32; BANDS], floor: &mut f32| {
            let total: f32 = sum.iter().sum();
            *floor = if *floor == 0.0 || total < *floor { total } else { *floor * 1.002 };
            let live = total > 4.0 * *floor && total > 2.0 * SOUNDING * 1e-3;
            let mut shape = [0.0f32; BANDS];
            for b in 0..BANDS {
                shape[b] = (sum[b] + 1e-14).ln();
                sum[b] = 0.0;
            }
            let middle = shape.iter().sum::<f32>() / BANDS as f32;
            let mut bits = 0u32;
            for b in 0..BANDS {
                let shape = shape[b] - middle;
                if shape > mean[b] {
                    bits |= 1 << b;
                }
                if live {
                    mean[b] += (shape - mean[b]) / 32.0;
                }
            }
            (bits, total, live)
        };
        let (sys_bits, sys_total, _) = bits(&mut self.sys_sum, &mut self.sys_mean, &mut self.sys_floor);
        let (mic_bits, _, mic_live) = bits(&mut self.mic_sum, &mut self.mic_mean, &mut self.mic_floor);
        self.sys_bits[at] = sys_bits;
        self.mic_bits[at] = mic_bits;
        self.sys_live[at] = sys_total > 2.0 * SOUNDING;
        self.mic_live[at] = mic_live;

        if self.steps >= self.back {
            let mic_step = self.steps - self.back;
            if self.mic_live[mic_step % span] {
                let mic_bits = self.mic_bits[mic_step % span];
                for (i, (score, tried)) in self.score.iter_mut().zip(&mut self.tried).enumerate() {
                    let lag = i as isize - self.back as isize;
                    let sys_step = mic_step as isize - lag;
                    if sys_step < 0 || !self.sys_live[sys_step as usize % span] {
                        continue;
                    }
                    let differ = (mic_bits ^ self.sys_bits[sys_step as usize % span]).count_ones();
                    let agree = 1.0 - 2.0 * differ as f32 / BANDS as f32;
                    *score += SCORE_RATE * (agree - *score);
                    *tried = tried.saturating_add(1);
                }
                self.choose();
            }
        }
        self.steps += 1;
        self.lag.map(|lag| lag * 2)
    }

    /// The score of a delay, corrected for how few steps it has been tried on
    fn score_of(&self, i: usize) -> Option<f32> {
        (self.tried[i] >= TRIED).then(|| self.score[i] / (1.0 - (1.0 - SCORE_RATE).powi(self.tried[i] as i32)))
    }

    fn choose(&mut self) {
        let scores: Vec<(usize, f32)> = (0..self.score.len()).filter_map(|i| Some((i, self.score_of(i)?))).collect();
        let Some(&(best, top)) = scores.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else { return };
        // The best delay must stand out from the delays that are not its neighbours
        let others: Vec<f32> = scores.iter().filter(|s| s.0.abs_diff(best) > 8).map(|s| s.1).collect();
        if others.len() < 8 {
            return;
        }
        let usual = others.iter().sum::<f32>() / others.len() as f32;
        let spread = (others.iter().map(|s| (s - usual).powi(2)).sum::<f32>() / others.len() as f32).sqrt();
        if self.steps % 94 == 0 {
            log::trace!("Echo delay: best {} steps, score {top:.3}, the others {usual:.3} ± {spread:.3}", best as isize - self.back as isize);
        }
        if top < 0.35 || top - usual < (4.0 * spread).max(0.3) {
            self.rival = None;
            return;
        }
        let best = best as isize - self.back as isize;
        match self.lag {
            None => self.lag = Some(best),
            Some(lag) if (lag - best).abs() < 2 => self.rival = None,
            Some(lag) => {
                // Another delay must stay clearly better for a third of a second
                let now = self.score_of((lag + self.back as isize) as usize).unwrap_or(0.0);
                let count = match self.rival {
                    Some((rival, count)) if (rival - best).abs() < 2 && top > now + 0.1 => count + 1,
                    _ if top > now + 0.1 => 1,
                    _ => 0,
                };
                self.rival = (count > 0).then_some((best, count));
                if count >= 30 {
                    self.lag = Some(best);
                    self.rival = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 40) as f32) / (1u64 << 24) as f32
        }
        fn between(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.roll()
        }
        fn noise(&mut self) -> f32 {
            self.roll() + self.roll() + self.roll() + self.roll() - 2.0
        }
    }

    /// A two-pole band-pass
    struct Band([f32; 3], [f32; 4]);
    impl Band {
        fn new(hz: f32, width: f32) -> Self {
            let w = 2.0 * std::f32::consts::PI * hz / RATE as f32;
            let alpha = w.sin() * width / (2.0 * hz);
            Self([alpha / (1.0 + alpha), -2.0 * w.cos() / (1.0 + alpha), (1.0 - alpha) / (1.0 + alpha)], [0.0; 4])
        }
        fn run(&mut self, x: f32) -> f32 {
            let ([b, a1, a2], [x1, x2, y1, y2]) = (self.0, self.1);
            let y = b * x - b * x2 - a1 * y1 - a2 * y2;
            self.1 = [x, x1, y, y1];
            y
        }
    }

    /// Something with the rhythm and the spectrum of speech: syllables of a
    /// buzzing voice through three resonances, hisses and pauses between them
    fn speech(seconds: f32, seed: u64, low: f32, high: f32) -> Vec<f32> {
        let mut dice = Dice(seed);
        let total = (seconds * RATE as f32) as usize;
        let mut out = Vec::with_capacity(total);
        while out.len() < total {
            let pause = if dice.roll() < 0.12 { dice.between(0.3, 0.7) } else { dice.between(0.01, 0.1) };
            out.resize(out.len() + (pause * RATE as f32) as usize, 0.0);
            if dice.roll() < 0.35 {
                let len = (dice.between(0.04, 0.09) * RATE as f32) as usize;
                let mut band = Band::new(dice.between(3000.0, 7000.0), 2500.0);
                let loud = dice.between(0.03, 0.12);
                for i in 0..len {
                    out.push(band.run(dice.noise()) * loud * (std::f32::consts::PI * i as f32 / len as f32).sin());
                }
            }
            let len = (dice.between(0.09, 0.3) * RATE as f32) as usize;
            let (pitch, glide, loud) = (dice.between(low, high), dice.between(-0.15, 0.15), dice.between(0.25, 0.6));
            let mut mouth = [
                Band::new(dice.between(300.0, 800.0), 90.0),
                Band::new(dice.between(900.0, 2300.0), 120.0),
                Band::new(dice.between(2400.0, 3300.0), 180.0),
            ];
            let mut phase = 0.0f32;
            for i in 0..len {
                let t = i as f32 / len as f32;
                phase = (phase + pitch * (1.0 + glide * t) / RATE as f32).fract();
                let buzz = (1.0 - 2.0 * phase) + 0.05 * dice.noise();
                let edge = (t.min(1.0 - t) * len as f32 / (0.02 * RATE as f32)).min(1.0);
                out.push(mouth.iter_mut().map(|band| band.run(buzz)).sum::<f32>() * loud * edge * edge);
            }
        }
        out.truncate(total);
        out
    }

    /// The loudspeakers' sound as the microphone hears it: `late` seconds
    /// later, coloured, with the reflections of a room
    fn echo_of(sound: &[f32], late: f32, loud: f32) -> Vec<f32> {
        let mut dice = Dice(5);
        let first = (late * RATE as f32) as usize;
        let mut taps = vec![(first, 1.0f32)];
        for i in 1..96 {
            taps.push((first + i, dice.noise() * 0.35 * (-(i as f32) / 30.0).exp()));
        }
        for _ in 0..200 {
            let after = dice.between(0.002, 0.3);
            taps.push((first + (after * RATE as f32) as usize, (-6.9 * after / 0.3).exp() * 0.25 * dice.noise()));
        }
        let scale = loud / taps.iter().map(|t| t.1 * t.1).sum::<f32>().sqrt();
        let mut out = vec![0.0; sound.len()];
        for (at, size) in taps {
            for i in at..sound.len() {
                out[i] += size * scale * sound[i - at];
            }
        }
        out
    }

    fn silent(sound: &mut [f32], from: f32, to: f32) {
        let to = ((to * RATE as f32) as usize).min(sound.len());
        sound[(from * RATE as f32) as usize..to].fill(0.0);
    }

    fn hiss(len: usize, loud: f32) -> Vec<f32> {
        let mut dice = Dice(77);
        (0..len).map(|_| loud * dice.noise()).collect()
    }

    fn sum(parts: &[&[f32]]) -> Vec<f32> {
        (0..parts[0].len()).map(|i| parts.iter().map(|part| part[i]).sum()).collect()
    }

    /// Power in decibels between two moments
    fn level(sound: &[f32], from: f32, to: f32) -> f32 {
        let part = &sound[(from * RATE as f32) as usize..((to * RATE as f32) as usize).min(sound.len())];
        10.0 * (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32 + 1e-20).log10()
    }

    fn apart(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(a, b)| a - b).collect()
    }

    /// Both channels through the canceller in the mixer's windows
    fn cleaned(mic: &[f32], sys: &[f32]) -> (Vec<f32>, Vec<f32>, Option<f32>) {
        let mut canceller = EchoCanceller::new(RATE);
        let (mut out, mut sys_out) = (Vec::new(), Vec::new());
        for (mic, sys) in mic.chunks(28_800).zip(sys.chunks(28_800)) {
            let (a, b) = canceller.process(mic, sys);
            out.extend(a);
            sys_out.extend(b);
        }
        let (a, b) = canceller.finish();
        out.extend(a);
        sys_out.extend(b);
        (out, sys_out, canceller.delay_ms())
    }

    #[test]
    fn without_an_echo_the_microphone_stays_as_it_is() {
        // Headphones: a guest in the system channel, the user in the microphone
        let guest = speech(8.0, 11, 95.0, 140.0);
        let user = speech(8.0, 29, 170.0, 230.0);
        let (out, sys, delay) = cleaned(&user, &guest);
        assert_eq!(delay, None);
        assert_eq!(sys, guest);
        assert_eq!(out.len(), user.len());
        assert!(level(&apart(&out, &user), 0.0, 8.0) < level(&user, 0.0, 8.0) - 100.0);
    }

    #[test]
    fn an_echo_is_taken_out_and_the_voice_stays() {
        // Loudspeakers for 8 s, the user alone for 3 s, then both
        let mut guest = speech(15.0, 11, 95.0, 140.0);
        let mut user: Vec<f32> = speech(15.0, 29, 170.0, 230.0).iter().map(|x| x * 0.5).collect();
        silent(&mut guest, 8.0, 11.0);
        silent(&mut user, 0.0, 8.0);
        let echo = echo_of(&guest, 0.06, 0.25);
        let mic = sum(&[&user, &echo, &hiss(user.len(), 0.0003)]);
        let (out, sys, delay) = cleaned(&mic, &guest);

        assert_eq!(sys, guest);
        assert_eq!(out.len(), mic.len());
        let delay = delay.expect("the echo is found");
        assert!((delay - 60.0).abs() < 22.0, "found {delay} ms");
        // Once the room is learnt, the loudspeakers alone leave next to nothing
        assert!(level(&out, 5.0, 8.0) < level(&mic, 5.0, 8.0) - 25.0, "{} dB", level(&mic, 5.0, 8.0) - level(&out, 5.0, 8.0));
        // The voice alone passes as it is
        assert!(level(&apart(&out, &user), 8.5, 11.0) < level(&user, 8.5, 11.0) - 30.0);
        // With both, the microphone is closer to the voice than it was
        let before = level(&apart(&mic, &user), 11.0, 15.0);
        let after = level(&apart(&out, &user), 11.0, 15.0);
        assert!(after < before - 6.0, "{before} dB before, {after} dB after");
        assert!((level(&out, 11.0, 15.0) - level(&user, 11.0, 15.0)).abs() < 2.0);
    }

    #[test]
    fn a_system_channel_that_comes_late_is_still_in_time() {
        // The mixer pairs the channels as they arrive: the microphone can
        // hold the echo before the system channel holds its cause
        let guest = speech(9.0, 11, 95.0, 140.0);
        let heard = echo_of(&guest, 0.02, 0.25);
        let early = (0.14 * RATE as f32) as usize;
        let mut echo = heard[early..].to_vec();
        echo.resize(guest.len(), 0.0);
        let mic = sum(&[&echo, &hiss(guest.len(), 0.0003)]);
        let (out, _, delay) = cleaned(&mic, &guest);
        let delay = delay.expect("the echo is found");
        assert!((delay + 120.0).abs() < 22.0, "found {delay} ms");
        assert!(level(&out, 5.0, 8.5) < level(&mic, 5.0, 8.5) - 25.0);
    }

    #[test]
    fn a_microphone_switched_off_does_not_unlearn_the_room() {
        let guest = speech(14.0, 11, 95.0, 140.0);
        let mut echo = echo_of(&guest, 0.06, 0.25);
        // Switched off from second 7 to second 11
        silent(&mut echo, 7.0, 11.0);
        let mut noise = hiss(guest.len(), 0.0003);
        silent(&mut noise, 7.0, 11.0);
        let mic = sum(&[&echo, &noise]);
        let (out, _, _) = cleaned(&mic, &guest);
        assert_eq!(level(&out, 7.5, 10.5), -200.0);
        // Right after it is switched on again the echo is still taken out
        assert!(level(&out, 11.1, 12.5) < level(&mic, 11.1, 12.5) - 25.0, "{} dB", level(&mic, 11.1, 12.5) - level(&out, 11.1, 12.5));
    }

    #[test]
    fn both_channels_come_out_whole_whatever_the_pieces() {
        let guest = speech(4.0, 11, 95.0, 140.0);
        let user = speech(4.0, 29, 170.0, 230.0);
        let mut canceller = EchoCanceller::new(RATE);
        let (mut out, mut sys_out) = (Vec::new(), Vec::new());
        let (mut at, mut dice) = (0, Dice(3));
        while at < user.len() {
            let to = (at + dice.between(1.0, 40_000.0) as usize).min(user.len());
            let (a, b) = canceller.process(&user[at..to], &guest[at..to]);
            assert_eq!(a.len(), b.len());
            out.extend(a);
            sys_out.extend(b);
            at = to;
        }
        // What was given so far is the start of the whole, nothing of it is late for good
        assert_eq!(sys_out[..], guest[..sys_out.len()]);
        let (a, b) = canceller.finish();
        out.extend(a);
        sys_out.extend(b);
        assert_eq!(sys_out, guest);
        assert_eq!(out.len(), user.len());
        // After the end sound passes as it is
        let (a, b) = canceller.process(&[0.5, 0.25], &[0.125]);
        assert_eq!((a, b), (vec![0.5, 0.25], vec![0.125, 0.0]));
        assert_eq!(canceller.finish(), (Vec::new(), Vec::new()));
    }
    /// How much of `sound` goes with the system channel, second by second:
    /// the share of its power that a filter of one frame's length could
    /// make from `sys` (taken `late` samples later). With some 50
    /// independent frames a second, a share under 3 % tells nothing.
    fn share_with(sys: &[f32], sound: &[f32], late: isize) -> Vec<f32> {
        let n = 1024;
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
        let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()).collect();
        let spectrum = |sound: &[f32], from: isize| -> Vec<Complex32> {
            let mut time: Vec<f32> = (0..n)
                .map(|i| usize::try_from(from + i as isize).ok().and_then(|at| sound.get(at)).copied().unwrap_or(0.0) * window[i])
                .collect();
            let mut out = vec![Complex32::default(); n / 2 + 1];
            let _ = fft.process(&mut time, &mut out);
            out
        };
        let mut shares = Vec::new();
        for second in 0..sound.len() / RATE as usize {
            let mut xx = vec![0.0f64; n / 2 + 1];
            let mut yy = vec![0.0f64; n / 2 + 1];
            let mut xy = vec![(0.0f64, 0.0f64); n / 2 + 1];
            for frame in 0..RATE as usize / 256 {
                let at = (second * RATE as usize + frame * 256) as isize;
                let (x, y) = (spectrum(sys, at - late), spectrum(sound, at));
                for k in 1..n / 2 + 1 {
                    xx[k] += x[k].norm_sqr() as f64;
                    yy[k] += y[k].norm_sqr() as f64;
                    let both = x[k].conj() * y[k];
                    xy[k].0 += both.re as f64;
                    xy[k].1 += both.im as f64;
                }
            }
            let with: f64 = (1..n / 2 + 1).map(|k| (xy[k].0 * xy[k].0 + xy[k].1 * xy[k].1) / (xx[k] + 1e-30)).sum();
            let all: f64 = yy.iter().sum();
            shares.push((with / (all + 1e-30)) as f32);
        }
        shares
    }

    /// The windows a test build kept (PROTOKOL_TEST_DUMP_WINDOWS=<folder>)
    /// through the canceller, with the levels of every second:
    /// PROTOKOL_ECHO_WINDOWS=<folder> cargo test --release --lib kept_windows -- --ignored --nocapture
    /// The cleaned microphone is left in <folder>/out.f32.
    #[test]
    #[ignore = "needs the windows a test build kept"]
    fn kept_windows_through_the_canceller() {
        let Some(folder) = std::env::var_os("PROTOKOL_ECHO_WINDOWS").map(std::path::PathBuf::from) else { return };
        let read = |name: &str| -> Vec<f32> {
            let bytes = std::fs::read(folder.join(name)).expect(name);
            bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
        };
        let (mic, sys) = (read("mic.f32"), read("sys.f32"));
        let len = mic.len().min(sys.len());
        let mut canceller = EchoCanceller::new(RATE);
        let (mut out, mut delay) = (Vec::with_capacity(len), None);
        // What the canceller says of itself, second by second
        let mut said = Vec::new();
        let (mut heard, mut followed, mut restarted) = ([0.0f64; 3], 0, 0);
        let piece = RATE as usize / 10;
        for (i, (mic, sys)) in mic[..len].chunks(piece).zip(sys[..len].chunks(piece)).enumerate() {
            out.extend(canceller.process(mic, sys).0);
            if canceller.delay_ms() != delay {
                delay = canceller.delay_ms();
                println!("at {:.1} s the delay is {delay:?} ms", (i + 1) as f32 * 0.1);
            }
            if i % 10 == 9 {
                let db = |x: f64| 10.0 * x.max(1e-30).log10();
                let now = canceller.heard;
                let [mic, filters, all] = [0, 1, 2].map(|j| now[j] - heard[j]);
                let frames = RATE as f64 / canceller.hop as f64;
                let noise: f64 = canceller.noise.iter().map(|&x| x as f64).sum();
                said.push(format!(
                    "{:7.1} {:7.1} {:7.1} {:7.1} {:5.2} {:5.2} {:3} {:3}",
                    if mic > 0.0 { db(mic / frames) } else { f64::NAN },
                    db(noise),
                    if mic > 0.0 { db(filters / mic) } else { f64::NAN },
                    if mic > 0.0 { db(all / mic) } else { f64::NAN },
                    (2.0 * canceller.leak_top / canceller.leak_bottom).min(1.0),
                    canceller.alone,
                    canceller.followed - followed,
                    canceller.restarted - restarted,
                ));
                (heard, followed, restarted) = (now, canceller.followed, canceller.restarted);
            }
        }
        // Where the room's answer lies among the taps, before the end is taken
        let taps = canceller.taps;
        let by_tap: Vec<f32> = (0..taps)
            .map(|j| (1..canceller.bins).map(|k| canceller.w[k * taps + j].norm_sqr()).sum::<f32>())
            .collect();
        out.extend(canceller.finish().0);
        assert_eq!(out.len(), len);

        let late = (delay.unwrap_or(0.0) * RATE as f32 / 1000.0).round() as isize;
        let (in_mic, in_out) = (share_with(&sys, &mic, late), share_with(&sys, &out, late));
        println!("Levels in dB. system, mic, out, down: the sound itself. In the canceller's own count, over the frames where");
        println!("the system channel sounded: heard = the microphone, room = the room's noise as it is taken, filters and all =");
        println!("what is left after the filters and after the turn-down, against the microphone. leak, alone: as the turn-down");
        println!("takes them. flw, rst: the filters followed a change, started again. with-sys: the share of the microphone's and");
        println!("of the output's power that goes with the system channel (echo), dB; under -15 it tells nothing.");
        println!("second  system     mic     out    down |   heard    room filters     all  leak alone flw rst | with-sys: mic     out");
        for second in 0..len / RATE as usize {
            let (from, to) = (second as f32, second as f32 + 1.0);
            let (system, before, after) = (level(&sys, from, to), level(&mic, from, to), level(&out, from, to));
            let share = |shares: &[f32]| 10.0 * shares[second].max(1e-6).log10();
            println!(
                "{second:6} {system:7.1} {before:7.1} {after:7.1} {:7.1} | {} | {:13.1} {:7.1}",
                before - after, said[second], share(&in_mic), share(&in_out)
            );
        }
        let whole: f32 = by_tap.iter().sum::<f32>().max(1e-30);
        println!("the careful filters' taps at the end, dB of their whole power, tap 0 first ({:.1} ms a tap, tap {EARLY} is the delay found):", canceller.hop as f32 * 1000.0 / RATE as f32);
        println!("{}", by_tap.iter().map(|&x| format!("{:.0}", 10.0 * (x / whole).max(1e-9).log10())).collect::<Vec<_>>().join(" "));
        let bytes: Vec<u8> = out.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::write(folder.join("out.f32"), bytes).expect("out.f32");
    }
}
