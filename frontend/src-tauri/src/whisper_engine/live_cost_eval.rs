//! Experiment (ignored): what one live piece of a recording costs, and what
//! can be spared on it. The recording is cut into live pieces the way a
//! running recording cuts it, and the same pieces are heard with several
//! settings: a narrower beam, a shorter sound window (Whisper always looks
//! at 30 s, a live piece has at most 5), one state for all pieces instead of
//! a new one for each, several pieces joined into one sound (`together.rs`,
//! as when pieces wait). Prints times and how many words differ, never the text.
//!
//! PROTOKOL_COST_AUDIO=recording, PROTOKOL_COST_MODEL=ggml-large-v3.bin
//! [PROTOKOL_COST_GLOSSARY=folder with glossary.txt …] [PROTOKOL_COST_PIECES=60]
//! [PROTOKOL_COST_SKIP=0] [PROTOKOL_COST_WAYS=0,3,7 (numbers in WAYS)]
//! [PROTOKOL_COST_LINES=checked lines «start_s<TAB>end_s<TAB>text»]

#[cfg(test)]
mod tests {
    use crate::audio::recording_state::{AudioChunk, DeviceType};
    use crate::audio::transcription::together::{fits, join};
    use crate::quality::score::{align, norm};
    use std::time::Instant;
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

    /// (name, beam, the sound window in encoder frames of 20 ms or 0 for all,
    /// one state for all pieces, seconds joined into one pass or 0 for each alone)
    const WAYS: [(&str, i32, i32, bool, f64); 16] = [
        ("beam 5, as now", 5, 0, false, 0.0),
        ("beam 5, one state", 5, 0, true, 0.0),
        ("beam 3", 3, 0, true, 0.0),
        ("beam 2", 2, 0, true, 0.0),
        ("beam 1", 1, 0, true, 0.0),
        ("beam 5, window 15 s", 5, 750, true, 0.0),
        ("beam 5, window 10 s", 5, 500, true, 0.0),
        ("beam 2, window 15 s", 2, 750, true, 0.0),
        ("beam 2, window 10 s", 2, 500, true, 0.0),
        ("beam 1, window 15 s", 1, 750, true, 0.0),
        ("beam 5, as now, again", 5, 0, false, 0.0),
        ("beam 5, joined up to 10 s", 5, 0, false, 10.0),
        ("beam 5, joined up to 15 s", 5, 0, false, 15.0),
        ("beam 5, joined up to 20 s", 5, 0, false, 20.0),
        ("beam 5, joined up to 25 s", 5, 0, false, 25.0),
        ("beam 2, joined up to 20 s", 2, 0, false, 20.0),
    ];

    /// The app's settings (`transcribe_audio_inner`)
    fn params<'a>(prompt: Option<&str>, beam: i32, window: i32) -> FullParams<'a, 'a> {
        let mut p = FullParams::new(SamplingStrategy::BeamSearch { beam_size: beam, patience: 1.0 });
        p.set_language(Some("uk"));
        if let Some(prompt) = prompt {
            p.set_initial_prompt(prompt);
        }
        p.set_no_context(true);
        p.set_no_timestamps(true);
        p.set_token_timestamps(true);
        p.set_print_special(false);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_temperature(0.1);
        p.set_max_initial_ts(1.0);
        p.set_entropy_thold(2.4);
        p.set_logprob_thold(-1.0);
        p.set_no_speech_thold(0.55);
        p.set_max_len(200);
        p.set_split_on_word(true);
        if window > 0 {
            p.set_audio_ctx(window);
        }
        p
    }

    fn plain(text: &str) -> Vec<String> {
        text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect()
    }

    fn words(state: &WhisperState) -> Vec<String> {
        plain(&state.as_iter().map(|seg| seg.to_str_lossy().unwrap_or_default().into_owned()).collect::<String>())
    }

    fn at(sorted: &[f64], share: f64) -> f64 {
        sorted[((sorted.len() - 1) as f64 * share).round() as usize]
    }

    #[test]
    #[ignore = "needs a recording and the model"]
    fn a_live_piece_heard_in_several_ways() {
        let env = |name: &str| std::env::var(name).ok();
        let number = |name: &str, usual: usize| env(name).and_then(|v| v.parse().ok()).unwrap_or(usual);
        if let Some(dir) = env("PROTOKOL_COST_GLOSSARY") {
            crate::ukrainian::init_glossary(std::path::Path::new(&dir));
        }
        let sound = crate::speakers::commands::decode_16k(std::path::Path::new(&env("PROTOKOL_COST_AUDIO").unwrap())).unwrap();
        let mut vad = crate::audio::vad::ContinuousVadProcessor::new(16_000, 500)
            .unwrap()
            .with_max_segment_ms(crate::audio::vad::LIVE_MAX_SEGMENT_MS);
        let mut pieces = Vec::new();
        for part in sound.chunks(1600) {
            pieces.extend(vad.process_audio(part).unwrap());
        }
        pieces.extend(vad.flush().unwrap());
        let pieces: Vec<_> = pieces.into_iter().skip(number("PROTOKOL_COST_SKIP", 0)).take(number("PROTOKOL_COST_PIECES", 60)).collect();
        assert!(pieces.len() >= 10, "too few pieces: {}", pieces.len());
        let seconds: f64 = pieces.iter().map(|p| p.samples.len() as f64 / 16_000.0).sum();
        let chunks: Vec<AudioChunk> = pieces
            .iter()
            .enumerate()
            .map(|(i, p)| AudioChunk {
                data: p.samples.clone(),
                sample_rate: 16_000,
                timestamp: p.start_timestamp_ms / 1000.0,
                chunk_id: i as u64,
                device_type: DeviceType::Microphone,
            })
            .collect();
        let (from, to) = (pieces[0].start_timestamp_ms / 1000.0, pieces[pieces.len() - 1].end_timestamp_ms / 1000.0);
        let checked: Vec<String> = env("PROTOKOL_COST_LINES")
            .map(|p| {
                std::fs::read_to_string(p)
                    .unwrap()
                    .lines()
                    .filter_map(|l| {
                        let mut f = l.splitn(3, '\t');
                        let (a, b): (f64, f64) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
                        let middle = (a + b) / 2.0;
                        (middle >= from && middle <= to).then(|| f.next().unwrap_or("").to_string())
                    })
                    .flat_map(|t| plain(&t))
                    .collect()
            })
            .unwrap_or_default();

        let mut cp = WhisperContextParameters::default();
        cp.use_gpu = true;
        cp.flash_attn = true;
        let t = Instant::now();
        let ctx = WhisperContext::new_with_params(&env("PROTOKOL_COST_MODEL").unwrap(), cp).unwrap();
        println!("model loaded in {:.1} s", t.elapsed().as_secs_f64());
        let prompt = super::super::whisper_engine::initial_prompt_for(&ctx, Some("uk"));
        println!(
            "{} pieces, {:.1} s of speech in {:.1} s of the recording ({:.1} pieces a minute); prompt {} tokens; {} checked words",
            pieces.len(),
            seconds,
            to - from,
            pieces.len() as f64 * 60.0 / (to - from),
            prompt.as_deref().and_then(|p| ctx.tokenize(p, 1000).ok()).map_or(0, |t| t.len()),
            checked.len()
        );
        // Warm up
        let mut one = ctx.create_state().unwrap();
        one.full(params(prompt.as_deref(), 5, 0), &pieces[0].samples).unwrap();

        let mut usual: Vec<Vec<String>> = Vec::new();
        let only: Option<Vec<usize>> = env("PROTOKOL_COST_WAYS").map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect());
        for (_, (name, beam, window, one_state, join_s)) in WAYS.into_iter().enumerate().filter(|(i, _)| only.as_ref().map_or(true, |o| o.contains(i))) {
            let (mut took, mut made) = (Vec::new(), 0.0);
            let mut heard: Vec<Vec<String>> = Vec::new();
            // How many pieces each pass held
            let mut held: Vec<usize> = Vec::new();
            let mut left = &chunks[..];
            while !left.is_empty() {
                let mut n = 1;
                while join_s > 0.0 && n < left.len() && fits(&left[..n], &left[n], join_s) {
                    n += 1;
                }
                let (pass, rest) = left.split_at(n);
                left = rest;
                let t = Instant::now();
                let (sound, _) = join(pass.to_vec()).unwrap();
                let mut fresh = None;
                if !one_state {
                    fresh = Some(ctx.create_state().unwrap());
                    made += t.elapsed().as_secs_f64();
                }
                let state = fresh.as_mut().unwrap_or(&mut one);
                state.full(params(prompt.as_deref(), beam, window), &sound.data).unwrap();
                heard.push(words(state));
                held.push(n);
                drop(fresh);
                took.push(t.elapsed().as_secs_f64());
            }
            took.sort_by(f64::total_cmp);
            if usual.is_empty() {
                usual = heard.clone();
            }
            let all = |h: &[Vec<String>]| h.concat();
            let far = |a: &[String], b: &[String]| {
                let d = align(a, b);
                100.0 * (d.substituted + d.deleted + d.inserted) as f64 / a.len().max(1) as f64
            };
            // The usual words of each pass
            let mut from = 0;
            let usual_of: Vec<Vec<String>> = held
                .iter()
                .map(|n| {
                    from += n;
                    all(&usual[from - n..from])
                })
                .collect();
            // Passes far longer than usual: Whisper went round in circles
            let runaway = heard.iter().zip(&usual_of).filter(|(h, u)| h.len() > 2 * u.len() + 5).count();
            let lost = heard.iter().zip(&usual_of).filter(|(h, u)| u.len() >= 4 && h.len() * 2 < u.len()).count();
            println!(
                "{name}: {} passes; median {:.2} s, 9 of 10 within {:.2} s, longest {:.2} s, {:.0} pieces a minute; making the state {:.2} s; words {}; differ from now {:.1}%{}; {runaway} runaway, {lost} half lost",
                took.len(),
                at(&took, 0.5),
                at(&took, 0.9),
                at(&took, 1.0),
                60.0 * pieces.len() as f64 / took.iter().sum::<f64>(),
                made / took.len() as f64,
                all(&heard).len(),
                far(&all(&usual), &all(&heard)),
                if checked.is_empty() { String::new() } else { format!(", from the checked text {:.1}%", far(&checked, &all(&heard))) },
            );
        }
    }
}
