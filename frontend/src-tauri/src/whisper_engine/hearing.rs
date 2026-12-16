//! One piece of sound at a time through the loaded model, with the live text
//! of a running recording first.
//!
//! whisper.cpp is not safe with one loaded model used by two threads at once
//! (whisper.h), so every pass takes this turn. A recording's live pieces can
//! come while a background pass runs on the same model (the speakers of the
//! previous recording, words, a second hearing). Taking turns in arrival
//! order gave the live text about half the model, so in back-to-back
//! recordings it fell minutes behind, and the stop waited for every piece of
//! that backlog, for minutes. Now a
//! background pass waits while a live piece is waiting: the live text keeps
//! pace and the stop has nothing left to wait for; the background pass takes
//! the gaps between live pieces.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard};

#[derive(Default)]
pub struct Hearing {
    turn: Mutex<()>,
    /// Live pieces waiting for their turn
    live_waiting: Arc<AtomicUsize>,
}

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
    /// A live piece of a running recording: the next turn is its own
    pub async fn live(&self) -> MutexGuard<'_, ()> {
        let _waiting = Waiting::new(&self.live_waiting);
        self.turn.lock().await
    }

    /// Any other pass: it waits while a live piece is waiting, and gives a
    /// turn it got back when a live piece came in the meantime
    pub async fn background(&self) -> MutexGuard<'_, ()> {
        loop {
            while self.live_waiting.load(Ordering::SeqCst) > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let turn = self.turn.lock().await;
            if self.live_waiting.load(Ordering::SeqCst) == 0 {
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
}
