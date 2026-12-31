//! Experiment (ignored): how often Whisper gets stuck on a phrase over real
//! recordings, and which other way of hearing the same piece gets it out.
//! Prints counts and times, never the text.
//!
//! PROTOKOL_LOOPS_AUDIO=folder with recordings (or one file)
//! PROTOKOL_LOOPS_MODELS=the app's models folder
//! [PROTOKOL_LOOPS_CUTS=25,21,17] longest piece in seconds, one pass each
//! [PROTOKOL_EVAL_GLOSSARY_DIR=folder with glossary.txt] the dictionary whose
//! terms go into the initial prompt (a long list may itself lead to loops)
//! [PROTOKOL_LOOPS_WORSE=gaps,noise,muffled,babble,fading] the sound of every piece made
//! worse in these ways, one after another (real loops are rare on good
//! sound); each way of hearing is then compared with the good sound's text
//! [PROTOKOL_LOOPS_ONLY=85,106] only these recordings, heard as in a full run
//! [PROTOKOL_LOOPS_MINUTES=60] stop after this long

#[cfg(test)]
mod tests {
    use crate::whisper_engine::{Heard, Way, WhisperEngine};
    use std::path::PathBuf;
    use std::time::Instant;

    fn files(root: PathBuf) -> Vec<PathBuf> {
        if root.is_file() {
            return vec![root];
        }
        let mut out: Vec<PathBuf> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .flat_map(|e| if e.path().is_dir() { files(e.path()) } else { vec![e.path()] })
            .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("wav" | "mp4" | "m4a" | "mp3" | "flac")))
            .collect();
        out.sort();
        out
    }

    /// Words of `a` that stand in `b` in the same order, 0..1 of the longer one
    fn alike(a: &Heard, b: &Heard) -> f64 {
        let w = |h: &Heard| -> Vec<String> { h.text.split_whitespace().map(|x| x.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).collect() };
        let (a, b) = (w(a), w(b));
        let mut row = vec![0usize; b.len() + 1];
        for x in &a {
            let mut diagonal = 0;
            for (j, y) in b.iter().enumerate() {
                let up = row[j + 1];
                row[j + 1] = if x == y { diagonal + 1 } else { up.max(row[j]) };
                diagonal = up;
            }
        }
        row[b.len()] as f64 / a.len().max(b.len()).max(1) as f64
    }

    /// Numbers that look random and are the same in every run
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    /// The same sound over a bad connection («gaps»), in a loud room
    /// («noise»), from behind a wall («muffled»), under another voice
    /// (`other`, «babble») or going away into noise («fading»)
    fn worse(samples: &[f32], how: &str, seed: u64, other: &[f32]) -> Vec<f32> {
        let mut dice = Dice(seed);
        let mut out = samples.to_vec();
        let level = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt();
        match how {
            // A third of the 80 ms packets lost
            "gaps" => out.chunks_mut(1280).for_each(|c| {
                if dice.roll() < 0.33 {
                    c.fill(0.0);
                }
            }),
            // As loud as the speech itself
            "noise" => out.iter_mut().for_each(|v| *v += level * 1.7 * (dice.roll() * 2.0 - 1.0)),
            // Nothing above ~500 Hz, and little of it
            "muffled" => {
                let (mut a, mut b) = (0.0f32, 0.0f32);
                for v in &mut out {
                    a += 0.18 * (*v - a);
                    b += 0.18 * (a - b);
                    *v = b * 0.3 + level * 0.05 * (dice.roll() * 2.0 - 1.0);
                }
            }
            "babble" if !other.is_empty() => out.iter_mut().zip(other.iter().cycle()).for_each(|(v, o)| *v += o * 0.9),
            "fading" => {
                let n = out.len() as f32;
                for (i, v) in out.iter_mut().enumerate() {
                    let left = (1.4 - 2.0 * i as f32 / n).clamp(0.02, 1.0);
                    *v = *v * left + level * 0.15 * (dice.roll() * 2.0 - 1.0);
                }
            }
            _ => {}
        }
        out
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "needs recordings and the model"]
    async fn stuck_pieces_heard_otherwise() {
        let audio = files(PathBuf::from(std::env::var("PROTOKOL_LOOPS_AUDIO").unwrap()));
        if let Ok(dir) = std::env::var("PROTOKOL_EVAL_GLOSSARY_DIR") {
            crate::ukrainian::init_glossary(std::path::Path::new(&dir));
        }
        println!("dictionary terms: {}", crate::ukrainian::glossary_terms().len());
        let engine = WhisperEngine::new_with_models_dir(Some(PathBuf::from(std::env::var("PROTOKOL_LOOPS_MODELS").unwrap()))).unwrap();
        engine.discover_models().await.unwrap();
        engine.load_model(crate::config::DEFAULT_WHISPER_MODEL).await.unwrap();
        let cuts: Vec<usize> = std::env::var("PROTOKOL_LOOPS_CUTS").unwrap_or_else(|_| "25".into()).split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let minutes: f64 = std::env::var("PROTOKOL_LOOPS_MINUTES").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0);
        let uk = || Some("uk".to_string());
        let started = Instant::now();
        let (mut heard, mut stuck, mut usual_s) = (0usize, 0usize, 0.0);
        let only: Option<Vec<usize>> = std::env::var("PROTOKOL_LOOPS_ONLY").ok().map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect());
        let mut turn = 0usize;
        let mut before: Vec<f32> = Vec::new();
        let mut out_of_it = [0usize; 4];
        let mut near = [0.0f64; 4];
        let ways: Vec<String> = std::env::var("PROTOKOL_LOOPS_WORSE").ok().map(|v| v.split(',').map(|w| w.trim().to_string()).collect()).unwrap_or_else(|| vec!["as it is".into()]);
        'all: for cut in cuts {
            for (n, file) in audio.iter().enumerate() {
                let samples = match crate::audio::decoder::decode_audio_file_with_progress(file, None) {
                    Ok(d) => d.to_whisper_format(),
                    Err(e) => {
                        println!("recording {n}: not read ({e})");
                        continue;
                    }
                };
                let whole = crate::speakers::words::speech_pieces(&samples).unwrap();
                for seg in whole.iter().flat_map(|s| crate::audio::common::split_segment_at_silence(s, cut * 16_000)) {
                    if started.elapsed().as_secs_f64() > minutes * 60.0 {
                        break 'all;
                    }
                    let secs = seg.samples.len() as f64 / 16_000.0;
                    // Each piece one way worse, in turn
                    let how = &ways[turn % ways.len()];
                    turn += 1;
                    let other = std::mem::replace(&mut before, seg.samples.clone());
                    if only.as_ref().is_some_and(|o| !o.contains(&n)) {
                        continue;
                    }
                    let sound = worse(&seg.samples, how, turn as u64, &other);
                    let t = Instant::now();
                    let first = engine.hear(sound.clone(), uk(), None, Way::Usual).await.unwrap();
                    usual_s += t.elapsed().as_secs_f64();
                    heard += 1;
                    if heard % 50 == 0 {
                        println!("… {heard} piece(s), {stuck} stuck, out of it {out_of_it:?}, {:.0} s", started.elapsed().as_secs_f64());
                    }
                    if first.loops.is_empty() {
                        continue;
                    }
                    stuck += 1;
                    let l = &first.loops[0];
                    println!(
                        "STUCK ({how}) recording {n}, cut {cut} s, at {:.0} s, {secs:.1} s long: {} word(s) {} times, {} word(s) with it once",
                        seg.start_timestamp_ms / 1000.0,
                        l.phrase,
                        l.times,
                        first.words.len()
                    );
                    let good = if how == "as it is" { None } else { Some(engine.hear(seg.samples.clone(), uk(), None, Way::Usual).await.unwrap()) };
                    let against = |h: &Heard| good.as_ref().filter(|g| g.loops.is_empty()).map_or(f64::NAN, |g| 100.0 * alike(h, g));
                    println!("  good sound: {} word(s); as heard first: {:.0} % of it", good.as_ref().map_or(0, |g| g.words.len()), against(&first));
                    let mut results: Vec<Heard> = Vec::new();
                    for (k, (name, beam, way)) in
                        [("no prompt", None, Way::Again), ("beam 8", Some(8), Way::Usual), ("true beam 5", Some(5), Way::Unstuck), ("five tries", None, Way::Unstuck)].into_iter().enumerate()
                    {
                        let t = Instant::now();
                        let h = engine.hear(sound.clone(), uk(), beam, way).await.unwrap();
                        let sure = h.probs.iter().sum::<f32>() / h.probs.len().max(1) as f32;
                        println!("  {name}: {} word(s), {} loop(s), {:.0} % of the good sound's, sure {sure:.2}, {:.1} s", h.words.len(), h.loops.len(), against(&h), t.elapsed().as_secs_f64());
                        out_of_it[k] += usize::from(h.loops.is_empty());
                        near[k] += Some(against(&h)).filter(|v| v.is_finite()).unwrap_or(0.0);
                        results.push(h);
                    }
                    println!("  «true beam 5» and «five tries» agree on {:.0} % of the words", 100.0 * alike(&results[2], &results[3]));
                    let t = Instant::now();
                    let piece = crate::speakers::words::transcribe_piece(&engine, &sound, 0.0, secs, uk()).await.unwrap();
                    let now = Heard { text: piece.as_ref().map(|p| p.text.clone()).unwrap_or_default(), ..Default::default() };
                    println!("  as the app now hears it: {} word(s), {:.0} % of the good sound's, {:.1} s", piece.map_or(0, |p| p.words.len()), against(&now), t.elapsed().as_secs_f64());
                }
            }
        }
        println!(
            "{heard} piece(s) heard, {stuck} stuck; out of it: no prompt {}, beam 8 {}, true beam 5 {}, five tries {}; {:.1} s a piece the usual way",
            out_of_it[0],
            out_of_it[1],
            out_of_it[2],
            out_of_it[3],
            usual_s / heard.max(1) as f64
        );
        println!("on average of the good sound's words: {:?} %", near.map(|v| (v / stuck.max(1) as f64).round()));
    }
}
