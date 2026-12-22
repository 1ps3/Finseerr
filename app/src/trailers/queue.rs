//! One producer per programme. A rendezvous channel releases the producer
//! for the next cut only when the player takes the previous one.
use super::*;
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Item = Result<Trailer, String>;

#[derive(Default)]
struct Progress {
    loaded: std::sync::atomic::AtomicUsize,
    finished: AtomicBool,
}

#[derive(Default)]
pub(crate) struct Queue {
    progress: Arc<Progress>,
    incoming: Option<Receiver<Item>>,
    retry: Option<Receiver<Item>>,
}

pub(crate) enum Next {
    Waiting,
    Play(Trailer, bool),
    Done(Option<String>),
}

impl Queue {
    pub fn start(
        cancel: Arc<AtomicBool>,
        produce: impl FnOnce(&mut dyn FnMut(Trailer)) -> Result<(), String> + Send + 'static,
    ) -> Self {
        let (send, receive) = mpsc::sync_channel(0);
        let progress = Arc::new(Progress::default());
        let worker = progress.clone();
        std::thread::spawn(move || {
            let result = produce(&mut |video| {
                worker.loaded.fetch_add(1, Ordering::Release);
                if send.send(Ok(video)).is_err() {
                    cancel.store(true, Ordering::Release);
                }
            });
            worker.finished.store(true, Ordering::Release);
            if let Err(error) = result {
                let _ = send.send(Err(error));
            }
        });
        Self {
            progress,
            incoming: Some(receive),
            retry: None,
        }
    }

    pub fn loaded(&self) -> usize {
        self.progress.loaded.load(Ordering::Acquire)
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
        let Some(request) = video.retry else { return };
        let (send, receive) = mpsc::channel();
        self.retry = Some(receive);
        std::thread::spawn(move || {
            if let Some(video) = request.resolve(&cancel, &diagnostics) {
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
                Ok(Ok(video)) => return Next::Play(video, retry),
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
                queue.progress.loaded.fetch_add(1, Ordering::Relaxed);
            }
            send.send(item).ok().unwrap();
        }
        queue.progress.finished.store(true, Ordering::Release);
        queue
    }
}

#[test]
fn first_clip_does_not_wait_for_the_second_and_only_one_is_prefetched() {
    let (started, events) = mpsc::channel();
    let mut queue = Queue::start(Arc::default(), move |emit| {
        for title in ["First", "Second", "Third"] {
            started.send(title).unwrap();
            emit(Trailer::fixture(title));
        }
        Ok(())
    });
    assert_eq!(
        events.recv_timeout(Duration::from_secs(2)).unwrap(),
        "First"
    );
    assert!(matches!(queue.wait(), Next::Play(clip, false) if clip.title=="First"));
    assert_eq!(
        events.recv_timeout(Duration::from_secs(2)).unwrap(),
        "Second"
    );
    assert!(events.try_recv().is_err());
    assert!(matches!(queue.wait(), Next::Play(clip, false) if clip.title=="Second"));
    assert_eq!(
        events.recv_timeout(Duration::from_secs(2)).unwrap(),
        "Third"
    );
    assert!(matches!(queue.wait(), Next::Play(clip, false) if clip.title=="Third"));
    assert!(matches!(queue.wait(), Next::Done(None)));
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
