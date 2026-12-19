//! One piece of sound at a time through the loaded model, with the live text
//! of a running recording first.
//!
//! whisper.cpp is not safe with one loaded model used by two threads at once
//! (whisper.h), so every pass takes this turn. A recording's live pieces can
//! come while a background pass runs on the same model (the speakers of the
//! previous recording, words, a second hearing). Taking turns in arrival
//! order gave the live text about half the model, so in back-to-back
//! recordings it fell minutes behind, and the stop waited for every piece of
//! that backlog, for minutes. Now a background pass waits while a live
//! piece is waiting or queued for the recording's worker: the live text
//! keeps pace and the stop has nothing left to wait for; the background
//! pass takes the gaps between live pieces.
//!
//! Waiting alone was not enough (0.4.28–0.4.31): between two pieces the
//! worker sends the text on, takes the next piece and resamples it, and a
//! background pass already in line for the turn took it in that moment, so
//! the two still went one after the other. A live piece therefore counts
//! from the moment it is queued (`queued`) until it has been heard.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

#[derive(Default)]
pub struct Hearing {
    turn: Mutex<()>,
    /// Live pieces waiting for their turn
    live_waiting: Arc<AtomicUsize>,
    /// Live pieces handed to the recording's worker and not yet heard
    live_queued: Arc<AtomicUsize>,
}

/// A live piece of a running recording, queued for its worker: background
/// passes wait until it is heard or given up (dropped)
pub struct Queued(#[allow(dead_code)] Waiting);

/// Counts a live piece as waiting until it has its turn, also when the wait
/// is dropped (a cancelled future must not hold background passes back)
struct Waiting(Arc<AtomicUsize>);

impl Waiting {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Hearing {
    /// A live piece handed to the recording's worker; hold it until the
    /// piece has been heard
    pub fn queued(&self) -> Queued {
        Queued(Waiting::new(&self.live_queued))
    }

    fn live_ahead(&self) -> bool {
        self.live_waiting.load(Ordering::SeqCst) > 0 || self.live_queued.load(Ordering::SeqCst) > 0
    }

    /// A live piece of a running recording: the next turn is its own
    pub async fn live(&self) -> MutexGuard<'_, ()> {
        let _waiting = Waiting::new(&self.live_waiting);
        self.turn.lock().await
    }

    /// Any other pass: it waits while a live piece is waiting or queued,
    /// and gives a turn it got back when a live piece came in the meantime
    pub async fn background(&self) -> MutexGuard<'_, ()> {
        loop {
            while self.live_ahead() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let turn = self.turn.lock().await;
            if !self.live_ahead() {
                return turn;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[tokio::test]
    async fn a_live_piece_goes_before_a_waiting_background_pass() {
        let hearing = Arc::new(Hearing::default());
        let order = Arc::new(StdMutex::new(Vec::new()));
        // A background pass holds the model
        let first = hearing.background().await;
        // Another background pass queues up first, then a live piece comes
        let bg = {
            let (h, o) = (hearing.clone(), order.clone());
            tokio::spawn(async move {
                let _t = h.background().await;
                o.lock().unwrap().push("background");
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let live = {
            let (h, o) = (hearing.clone(), order.clone());
            tokio::spawn(async move {
                let _t = h.live().await;
                o.lock().unwrap().push("live");
                tokio::time::sleep(Duration::from_millis(30)).await;
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(first);
        live.await.unwrap();
        bg.await.unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["live", "background"]);
    }

    #[tokio::test]
    async fn live_pieces_keep_their_order_and_a_dropped_wait_frees_the_background() {
        let hearing = Arc::new(Hearing::default());
        let held = hearing.live().await;
        // A live wait that is given up must not count as waiting
        {
            let h = hearing.clone();
            let gone = tokio::spawn(async move {
                let _t = h.live().await;
            });
            tokio::time::sleep(Duration::from_millis(30)).await;
            gone.abort();
            let _ = gone.await;
        }
        assert_eq!(hearing.live_waiting.load(Ordering::SeqCst), 0);
        drop(held);
        let got = tokio::time::timeout(Duration::from_millis(500), hearing.background()).await;
        assert!(got.is_ok(), "the background pass got its turn");
    }

    /// The most live pieces left waiting in the worker's queue while a
    /// background pass keeps asking for turns. As in the app, the worker
    /// does some work between two pieces (sends the text on, takes and
    /// resamples the next one) before it asks for the next turn.
    async fn most_behind(count_queued: bool) -> usize {
        const LIVE: Duration = Duration::from_millis(10);
        const BETWEEN: Duration = Duration::from_millis(5);
        const BACKGROUND: Duration = Duration::from_millis(80);
        const EVERY: Duration = Duration::from_millis(30);
        let hearing = Arc::new(Hearing::default());
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let background = {
            let (h, done) = (hearing.clone(), done.clone());
            tokio::spawn(async move {
                while !done.load(Ordering::SeqCst) {
                    let _t = h.background().await;
                    tokio::time::sleep(BACKGROUND).await;
                }
            })
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<Queued>>();
        let worker = {
            let h = hearing.clone();
            tokio::spawn(async move {
                let mut most = 0;
                while let Some(queued) = rx.recv().await {
                    most = most.max(rx.len());
                    {
                        let _t = h.live().await;
                        tokio::time::sleep(LIVE).await;
                    }
                    tokio::time::sleep(BETWEEN).await;
                    drop(queued);
                }
                most
            })
        };
        for _ in 0..40 {
            tokio::time::sleep(EVERY).await;
            tx.send(count_queued.then(|| hearing.queued())).unwrap();
        }
        drop(tx);
        let most = worker.await.unwrap();
        done.store(true, Ordering::SeqCst);
        background.await.unwrap();
        most
    }

    #[tokio::test]
    async fn queued_live_pieces_hold_background_passes_back() {
        // Waiting alone: the background pass slips in between two pieces
        // every time, and the live text falls behind
        let before = most_behind(false).await;
        assert!(before >= 10, "{before}");
        // Counted from the queue: at most a piece or two behind
        let now = most_behind(true).await;
        assert!(now <= 4, "{now}");
    }
}
