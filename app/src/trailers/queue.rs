//! One producer per programme. It prefetches every requested trailer from the
//! start, whether or not the player has taken the first one yet.
use super::*;
use std::sync::{
    atomic::AtomicUsize,
    mpsc::{Receiver, TryRecvError},
};

type Item = Result<Trailer, String>;

#[derive(Default)]
struct Progress {
    loaded: AtomicUsize,
    buffered: AtomicUsize,
    finished: AtomicBool,
}

impl Progress {
    fn add(&self) {
        self.loaded.fetch_add(1, Ordering::Release);
        self.buffered.fetch_add(1, Ordering::Release);
    }

    fn take(&self) {
        // Only the queue itself takes clips, so this cannot race below zero.
        if self.buffered.load(Ordering::Acquire) > 0 {
            self.buffered.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// The producer no longer blocks on the player, so a closed queue has to stop
/// the downloads itself.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(crate) struct Queue {
    progress: Arc<Progress>,
    incoming: Option<Receiver<Item>>,
    retry: Option<Receiver<Item>>,
    _stop: Option<Stop>,
}

pub(crate) enum Next {
    Waiting,
    Play(Trailer, bool),
    Done(Option<String>),
}

struct FinishGuard(Arc<Progress>);
impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
    }
}

impl Queue {
    /// Dropping the queue sets `cancel`, so give each programme its own.
    pub fn start(
        cancel: Arc<AtomicBool>,
        produce: impl FnOnce(&mut dyn FnMut(Trailer)) -> Result<(), String> + Send + 'static,
    ) -> Self {
        let (send, receive) = mpsc::sync_channel(MAX_CLIPS);
        let progress = Arc::new(Progress::default());
        let worker = progress.clone();
        let stop = Stop(cancel.clone());
        std::thread::spawn(move || {
            let _finish = FinishGuard(worker.clone());
            let result = produce(&mut |video| {
                // Count first, or the player could take it before it is counted.
                worker.add();
                if send.send(Ok(video)).is_err() {
                    cancel.store(true, Ordering::Release);
                }
            });
            if let Err(error) = result {
                let _ = send.send(Err(error));
            }
        });
        Self {
            progress,
            incoming: Some(receive),
            retry: None,
            _stop: Some(stop),
        }
    }

    /// Trailers prefetched so far, including any already played.
    pub fn loaded(&self) -> usize {
        self.progress.loaded.load(Ordering::Acquire)
    }

    /// Prefetched trailers still waiting to play.
    #[allow(dead_code)] // For the screening's startup and progress UI.
    pub fn buffered(&self) -> usize {
        self.progress.buffered.load(Ordering::Acquire)
    }

    /// At least one trailer has been prefetched. The screening can start on
    /// this alone once its startup timeout runs out.
    #[allow(dead_code)]
    pub fn has_first(&self) -> bool {
        self.loaded() > 0
    }

    /// Every requested trailer is prefetched, or no more are coming and there
    /// is at least one. Stays false when a search finishes with nothing, so
    /// check `is_finished` too.
    #[allow(dead_code)]
    pub fn ready_for_playback(&self, requested: usize) -> bool {
        let finished = self.is_finished();
        self.has_first() && (finished || self.loaded() >= requested)
    }

    pub fn is_finished(&self) -> bool {
        self.incoming.is_none() || self.progress.finished.load(Ordering::Acquire)
    }

    pub fn total(&self, requested: usize) -> Option<usize> {
        if self.incoming.is_none() {
            return Some(requested);
        }
        let finished = self.progress.finished.load(Ordering::Acquire);
        let loaded = self.loaded();
        (finished || loaded >= requested).then_some(loaded)
    }

    pub fn retry(&mut self, video: Trailer, cancel: Arc<AtomicBool>, diagnostics: Diagnostics) {
        let (tmdb, year) = (video.tmdb, video.year);
        let Some(request) = video.retry else { return };
        let (send, receive) = mpsc::channel();
        self.retry = Some(receive);
        std::thread::spawn(move || {
            if let Some(mut video) = request.resolve(&cancel, &diagnostics) {
                (video.tmdb, video.year) = (tmdb, year);
                let _ = send.send(Ok(video));
            }
        });
    }

    pub fn next(&mut self) -> Next {
        self.receive(Receiver::try_recv)
    }

    pub fn wait(&mut self) -> Next {
        self.receive(|receiver| receiver.recv().map_err(|_| TryRecvError::Disconnected))
    }

    fn receive(&mut self, read: impl Fn(&Receiver<Item>) -> Result<Item, TryRecvError>) -> Next {
        for (retry, slot) in [(true, &mut self.retry), (false, &mut self.incoming)] {
            let Some(receiver) = slot else { continue };
            match read(receiver) {
                Ok(Ok(video)) => {
                    if !retry {
                        self.progress.take();
                    }
                    return Next::Play(video, retry);
                }
                Ok(Err(message)) => {
                    *slot = None;
                    return Next::Done(Some(message));
                }
                Err(TryRecvError::Empty) => return Next::Waiting,
                Err(TryRecvError::Disconnected) => *slot = None,
            }
        }
        Next::Done(None)
    }

    #[cfg(test)]
    pub fn pending() -> (Self, mpsc::Sender<Item>) {
        let (send, receive) = mpsc::channel();
        (
            Self {
                incoming: Some(receive),
                ..Default::default()
            },
            send,
        )
    }

    #[cfg(test)]
    pub fn fixture(items: impl IntoIterator<Item = Item>) -> Self {
        let (queue, send) = Self::pending();
        for item in items {
            if item.is_ok() {
                queue.progress.add();
            }
            send.send(item).ok().unwrap();
        }
        queue.progress.finished.store(true, Ordering::Release);
        queue
    }
}

#[cfg(test)]
fn eventually(check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn every_clip_is_prefetched_before_the_first_is_taken() {
    let titles = ["First", "Second", "Third"];
    let mut queue = Queue::start(Arc::default(), move |emit| {
        for title in titles {
            emit(Trailer::fixture(title));
        }
        Ok(())
    });
    eventually(|| queue.is_finished());
    assert_eq!((queue.loaded(), queue.buffered()), (3, 3));
    assert!(queue.has_first() && queue.ready_for_playback(3));
    for (index, title) in titles.into_iter().enumerate() {
        assert!(matches!(queue.next(), Next::Play(clip, false) if clip.title == title));
        assert_eq!((queue.loaded(), queue.buffered()), (3, 2 - index));
    }
    assert!(matches!(queue.wait(), Next::Done(None)));
}

#[test]
fn playback_is_ready_with_every_clip_or_a_short_finished_programme() {
    let (go, gate) = mpsc::channel::<()>();
    let queue = Queue::start(Arc::default(), move |emit| {
        for title in ["First", "Second"] {
            gate.recv().unwrap();
            emit(Trailer::fixture(title));
        }
        gate.recv().unwrap();
        Ok(())
    });
    assert!(!queue.has_first() && !queue.ready_for_playback(0));
    go.send(()).unwrap();
    eventually(|| queue.has_first());
    assert!(!queue.ready_for_playback(3) && !queue.is_finished());
    go.send(()).unwrap();
    eventually(|| queue.buffered() == 2);
    assert!(queue.ready_for_playback(2) && !queue.ready_for_playback(3));
    // Only two were found, so nothing more is worth waiting for.
    go.send(()).unwrap();
    eventually(|| queue.ready_for_playback(3));

    let empty = Queue::start(Arc::default(), |_| Err("None".into()));
    eventually(|| empty.is_finished());
    assert!(!empty.ready_for_playback(1));
}

#[test]
fn closing_the_queue_stops_downloads_without_waiting_for_another_clip() {
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = cancel.clone();
    let (stopped, events) = mpsc::channel();
    let queue = Queue::start(cancel, move |emit| {
        emit(Trailer::fixture("First"));
        while !seen.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(2));
        }
        stopped.send(()).unwrap();
        Ok(())
    });
    eventually(|| queue.has_first());
    drop(queue);
    events.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[test]
fn retry_takes_priority_and_a_miss_advances_instead_of_replaying() {
    let mut queue = Queue::fixture([Ok(Trailer::fixture("Next"))]);
    let (send, receive) = mpsc::channel();
    queue.retry = Some(receive);
    assert!(matches!(queue.next(), Next::Waiting));
    send.send(Ok(Trailer::fixture("Fresh"))).ok().unwrap();
    assert!(matches!(queue.next(), Next::Play(t, true) if t.title == "Fresh"));
    drop(send);
    assert!(matches!(queue.next(), Next::Play(t, false) if t.title == "Next"));
    assert!(matches!(queue.next(), Next::Done(None)));
}
