//! Experiment (ignored): a recording's live pieces come every 5 s while a
//! background pass (the previous recording's speakers step) hears long
//! pieces on the same model, once with the old turn (arrival order) and once
//! with the new one (live first, queued pieces counted, `hearing.rs`).
//! Prints how late the live text was and how long the stop would wait for
//! it, never the text.
//!
//! PROTOKOL_CONC_PCM=sound (16 kHz mono s16le, a few minutes of speech)
//! PROTOKOL_CONC_MODEL=ggml-large-v3.bin [PROTOKOL_HEAR_MINUTES=3]

#[cfg(test)]
mod tests {
    use super::super::hearing::{Hearing, Queued};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::{Mutex, MutexGuard};
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    const RATE: usize = 16_000;
    /// A live piece (`LIVE_MAX_SEGMENT_MS`)
    const LIVE_S: usize = 5;
    /// A piece of the speakers step
    const BACKGROUND_S: usize = 25;
    /// The worker's own work between two live pieces
    const BETWEEN_MS: u64 = 15;

    enum Turn {
        /// Before: one turn in arrival order
        Arrival(Mutex<()>),
        /// Now: live pieces first
        LiveFirst(Hearing),
    }

    impl Turn {
        /// A live piece handed to the worker (counted only by the new turn)
        fn queued(&self) -> Option<Queued> {
            match self {
                Turn::Arrival(_) => None,
                Turn::LiveFirst(h) => Some(h.queued()),
            }
        }
        async fn live(&self) -> MutexGuard<'_, ()> {
            match self {
                Turn::Arrival(m) => m.lock().await,
                Turn::LiveFirst(h) => h.live().await,
            }
        }
        async fn background(&self) -> MutexGuard<'_, ()> {
            match self {
                Turn::Arrival(m) => m.lock().await,
                Turn::LiveFirst(h) => h.background().await,
            }
        }
    }

    /// The app's settings (`transcribe_audio_inner`)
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
        p.set_max_initial_ts(1.0);
        p.set_entropy_thold(2.4);
        p.set_logprob_thold(-1.0);
        p.set_no_speech_thold(0.55);
        p.set_max_len(200);
        p.set_split_on_word(true);
        p
    }

    fn hear(ctx: &WhisperContext, samples: &[f32]) {
        let mut state = ctx.create_state().unwrap();
        state.full(params(), samples).unwrap();
    }

    fn piece(sound: &[f32], i: usize, seconds: usize) -> &[f32] {
        let len = seconds * RATE;
        let from = (i * len) % (sound.len() - len);
        &sound[from..from + len]
    }

    async fn run(name: &str, ctx: Arc<WhisperContext>, sound: Arc<Vec<f32>>, turn: Arc<Turn>, minutes: f64) {
        let n = (minutes * 60.0 / LIVE_S as f64) as usize;
        let done = Arc::new(AtomicBool::new(false));
        let background = {
            let (ctx, sound, turn, done) = (ctx.clone(), sound.clone(), turn.clone(), done.clone());
            tokio::spawn(async move {
                let mut k = 0usize;
                while !done.load(Ordering::SeqCst) {
                    let _turn = turn.background().await;
                    hear(&ctx, piece(&sound, k + 1000, BACKGROUND_S));
                    k += 1;
                }
                k
            })
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(usize, Instant, Option<Queued>)>();
        let worker = {
            let (ctx, sound, turn) = (ctx.clone(), sound.clone(), turn.clone());
            tokio::spawn(async move {
                let mut late = Vec::new();
                let mut behind_max = 0usize;
                while let Some((i, came, _queued)) = rx.recv().await {
                    behind_max = behind_max.max(rx.len());
                    {
                        let _turn = turn.live().await;
                        hear(&ctx, piece(&sound, i, LIVE_S));
                    }
                    // As the app's worker: the text sent on, the next piece
                    // taken and resampled before the next turn is asked for
                    tokio::time::sleep(Duration::from_millis(BETWEEN_MS)).await;
                    late.push(came.elapsed().as_secs_f64());
                }
                (late, behind_max)
            })
        };
        let start = Instant::now();
        for i in 0..n {
            tokio::time::sleep_until((start + Duration::from_secs(((i + 1) * LIVE_S) as u64)).into()).await;
            tx.send((i, Instant::now(), turn.queued())).unwrap();
        }
        let stop = Instant::now();
        drop(tx);
        let (mut late, behind_max) = worker.await.unwrap();
        let stop_wait = stop.elapsed().as_secs_f64();
        done.store(true, Ordering::SeqCst);
        let long = background.await.unwrap();
        late.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = late[late.len() / 2];
        let max = late.last().copied().unwrap_or(0.0);
        println!(
            "{name}: {} live piece(s) in {:.0} s; text ready after the piece came: median {:.1} s, longest {:.1} s; at most {behind_max} piece(s) waiting; the stop would wait {:.1} s; background heard {long} long piece(s)",
            late.len(),
            minutes * 60.0,
            median,
            max,
            stop_wait
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "needs a recording and the model"]
    async fn live_pieces_beside_a_background_pass() {
        let raw = std::fs::read(std::env::var("PROTOKOL_CONC_PCM").unwrap()).unwrap();
        let sound: Vec<f32> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        assert!(sound.len() > 4 * BACKGROUND_S * RATE, "too little sound: {} s", sound.len() / RATE);
        let minutes: f64 = std::env::var("PROTOKOL_HEAR_MINUTES").ok().and_then(|v| v.parse().ok()).unwrap_or(3.0);
        let mut cp = WhisperContextParameters::default();
        cp.use_gpu = true;
        cp.flash_attn = true;
        let ctx = Arc::new(WhisperContext::new_with_params(&std::env::var("PROTOKOL_CONC_MODEL").unwrap(), cp).unwrap());
        let sound = Arc::new(sound);
        // Warm up, then one live piece and one long piece alone, for scale
        hear(&ctx, piece(&sound, 0, LIVE_S));
        let t = Instant::now();
        hear(&ctx, piece(&sound, 1, LIVE_S));
        let live_alone = t.elapsed().as_secs_f64();
        let t = Instant::now();
        hear(&ctx, piece(&sound, 1001, BACKGROUND_S));
        println!("alone: a live piece {:.1} s, a long piece {:.1} s", live_alone, t.elapsed().as_secs_f64());

        run("before (arrival order)", ctx.clone(), sound.clone(), Arc::new(Turn::Arrival(Mutex::new(()))), minutes).await;
        run("now (live first)", ctx, sound, Arc::new(Turn::LiveFirst(Hearing::default())), minutes).await;
    }
}
