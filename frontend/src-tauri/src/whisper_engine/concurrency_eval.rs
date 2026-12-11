//! Experiment (ignored): one loaded model heard by two threads at once,
//! each with its own state, as happened when a recording's live text ran
//! while the speakers of the previous recording were recognised. The same pieces are heard one at a time twice (is Whisper
//! steady here at all), then while another thread hears short pieces, then
//! while another thread hears the same long pieces. Prints counts and how
//! much of each text stayed the same, never the text itself.
//!
//! PROTOKOL_CONC_PCM=sound (16 kHz mono s16le, a few minutes of speech)
//! PROTOKOL_CONC_MODEL=ggml-large-v3.bin [PROTOKOL_CONC_PIECES=10]

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    const RATE: usize = 16_000;

    /// The app's settings (`transcribe_audio_inner`), at temperature 0 so
    /// that a piece heard twice the same way gives the same text
    fn params<'a>() -> FullParams<'a, 'a> {
        let mut p = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: 1.0 });
        p.set_language(Some("uk"));
        p.set_no_timestamps(true);
        p.set_token_timestamps(true);
        p.set_print_special(false);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_temperature(0.0);
        p.set_max_initial_ts(1.0);
        p.set_entropy_thold(2.4);
        p.set_logprob_thold(-1.0);
        p.set_no_speech_thold(0.55);
        p.set_max_len(200);
        p.set_split_on_word(true);
        p
    }

    fn hear(ctx: &WhisperContext, samples: &[f32]) -> Vec<String> {
        let mut state = ctx.create_state().unwrap();
        state.full(params(), samples).unwrap();
        let mut text = String::new();
        for seg in state.as_iter() {
            text.push_str(&seg.to_str_lossy().unwrap_or_default());
        }
        text.split_whitespace().map(|w| w.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|w| !w.is_empty()).collect()
    }

    /// Share of the words that stayed the same (1 − word edit distance / longer)
    fn same(a: &[String], b: &[String]) -> f64 {
        if a.is_empty() && b.is_empty() {
            return 1.0;
        }
        let mut prev: Vec<usize> = (0..=b.len()).collect();
        for i in 1..=a.len() {
            let mut cur = vec![i; b.len() + 1];
            for j in 1..=b.len() {
                cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            }
            prev = cur;
        }
        1.0 - prev[b.len()] as f64 / a.len().max(b.len()) as f64
    }

    fn report(name: &str, base: &[Vec<String>], got: &[Vec<String>]) {
        let scores: Vec<f64> = base.iter().zip(got).map(|(a, b)| same(a, b)).collect();
        let lost: usize = base.iter().zip(got).filter(|(a, b)| a.len() >= 10 && b.len() * 2 < a.len()).count();
        let empty = got.iter().filter(|w| w.is_empty()).count();
        let differ = scores.iter().filter(|s| **s < 0.9).count();
        let mean = scores.iter().sum::<f64>() / scores.len().max(1) as f64;
        let words: usize = got.iter().map(|w| w.len()).sum();
        let min = scores.iter().cloned().fold(1.0, f64::min);
        println!("{name}: {} piece(s), {words} word(s); same words {:.1}% on average (lowest {:.1}%); {differ} differ by more than 10%, {lost} lost more than half their words, {empty} empty", got.len(), mean * 100.0, min * 100.0);
    }

    #[test]
    #[ignore = "needs a recording and the model"]
    fn one_model_heard_by_two_threads_at_once() {
        let raw = std::fs::read(std::env::var("PROTOKOL_CONC_PCM").unwrap()).unwrap();
        let sound: Vec<f32> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        let n: usize = std::env::var("PROTOKOL_CONC_PIECES").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
        let long: Vec<&[f32]> = sound.chunks_exact(25 * RATE).take(n).collect();
        // Live text: pieces of 2–4 s from the rest of the sound
        let short: Vec<&[f32]> = sound.chunks_exact(3 * RATE).skip(long.len() * 25 / 3).take(40).collect();
        assert!(long.len() >= 3 && !short.is_empty(), "too little sound: {} s", sound.len() / RATE);
        let mut cp = WhisperContextParameters::default();
        cp.use_gpu = true;
        cp.flash_attn = true;
        let ctx = WhisperContext::new_with_params(&std::env::var("PROTOKOL_CONC_MODEL").unwrap(), cp).unwrap();

        let t = std::time::Instant::now();
        let base: Vec<Vec<String>> = long.iter().map(|s| hear(&ctx, s)).collect();
        println!("one at a time: {:.0} s", t.elapsed().as_secs_f64());
        let again: Vec<Vec<String>> = long.iter().map(|s| hear(&ctx, s)).collect();
        report("one at a time, again", &base, &again);

        // Long pieces while another thread hears short ones the whole time
        let done = AtomicBool::new(false);
        let t = std::time::Instant::now();
        let (with_live, live_heard) = std::thread::scope(|sc| {
            let live = sc.spawn(|| {
                let mut k = 0usize;
                while !done.load(Ordering::Relaxed) {
                    let _ = hear(&ctx, short[k % short.len()]);
                    k += 1;
                }
                k
            });
            let got: Vec<Vec<String>> = long.iter().map(|s| hear(&ctx, s)).collect();
            done.store(true, Ordering::Relaxed);
            (got, live.join().unwrap())
        });
        println!("with live pieces beside: {:.0} s, {live_heard} short piece(s) heard meanwhile", t.elapsed().as_secs_f64());
        report("with live pieces beside", &base, &with_live);

        // Two threads on the long pieces (the second from the end)
        let (first, second) = std::thread::scope(|sc| {
            let other = sc.spawn(|| long.iter().rev().map(|s| hear(&ctx, s)).collect::<Vec<_>>());
            let got: Vec<Vec<String>> = long.iter().map(|s| hear(&ctx, s)).collect();
            let mut back = other.join().unwrap();
            back.reverse();
            (got, back)
        });
        report("two threads, first", &base, &first);
        report("two threads, second", &base, &second);
    }
}
