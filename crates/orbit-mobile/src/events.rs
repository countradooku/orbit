//! The core's streams: what the app hears. Each is a [`Subscription`], a
//! bounded queue the app drains on its own executor (`next().await` in an
//! NSH task), so no app code ever runs on the core's thread.
//!
//! A [`Hub`] hands each subscriber its own buffer and pushes every event to
//! all of them. Pushes go through the hub's lock: the core pushes from its
//! own thread and from the app's calls, never at the same time.
//!
//! A full buffer drops the event (the consumer fell behind). The hub then
//! marks that subscriber lagged, and its next push is replaced by a resync
//! built from the current state (the whole thread list, a reset of every
//! open timeline), so a slow app catches up instead of drifting. Each new
//! subscriber starts with the current state.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::{Poll, Waker};

/// One subscriber's stream: a bounded queue of `T`, read with
/// [`Subscription::next`] (async, executor-agnostic) or
/// [`Subscription::pop_event`]. Dropping it, or [`Subscription::unsubscribe`],
/// ends it; the core stops pushing to it.
pub struct Subscription<T> {
    capacity: usize,
    state: Mutex<QueueState<T>>,
}

struct QueueState<T> {
    queue: VecDeque<T>,
    active: bool,
    waker: Option<Waker>,
}

impl<T> Subscription<T> {
    /// An empty stream holding at most `capacity` events (also a handy
    /// channel from another thread to the app's executor).
    pub fn new(capacity: usize) -> Self {
        Subscription {
            capacity: capacity.max(1),
            state: Mutex::new(QueueState { queue: VecDeque::new(), active: true, waker: None }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, QueueState<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `event`; false when the queue is full or ended.
    pub fn push_event(&self, event: T) -> bool {
        let mut state = self.lock();
        if !state.active || state.queue.len() >= self.capacity {
            return false;
        }
        state.queue.push_back(event);
        if let Some(waker) = state.waker.take() {
            drop(state);
            waker.wake();
        }
        true
    }

    /// The next queued event, without waiting.
    pub fn pop_event(&self) -> Option<T> {
        self.lock().queue.pop_front()
    }

    /// Everything queued now, without waiting.
    pub fn drain(&self) -> Vec<T> {
        self.lock().queue.drain(..).collect()
    }

    /// The next event; `None` once the stream ended and nothing is left.
    pub async fn next(&self) -> Option<T> {
        poll_fn(|cx| {
            let mut state = self.lock();
            if let Some(event) = state.queue.pop_front() {
                return Poll::Ready(Some(event));
            }
            if !state.active {
                return Poll::Ready(None);
            }
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// Still receiving.
    pub fn is_active(&self) -> bool {
        self.lock().active
    }

    /// Ends the stream: what is queued can still be read, nothing more comes.
    pub fn unsubscribe(&self) {
        let mut state = self.lock();
        state.active = false;
        if let Some(waker) = state.waker.take() {
            drop(state);
            waker.wake();
        }
    }
}

/// A broadcast stream of `T`.
pub(crate) struct Hub<T: Send + Clone + 'static> {
    capacity: usize,
    subscribers: Mutex<Vec<Subscriber<T>>>,
}

struct Subscriber<T: Send + 'static> {
    subscription: Weak<Subscription<T>>,
    /// An event was dropped: send a resync next.
    lagged: bool,
}

impl<T: Send + Clone + 'static> Hub<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        Hub { capacity, subscribers: Mutex::new(Vec::new()) }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Subscriber<T>>> {
        self.subscribers.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new subscriber, told `initial` first.
    pub(crate) fn subscribe(&self, initial: Vec<T>) -> Arc<Subscription<T>> {
        let subscription = Arc::new(Subscription::new(self.capacity));
        let mut subscribers = self.lock();
        subscribers.retain(|s| s.subscription.upgrade().is_some_and(|s| s.is_active()));
        let mut lagged = false;
        for event in initial {
            lagged |= !subscription.push_event(event);
        }
        subscribers.push(Subscriber { subscription: Arc::downgrade(&subscription), lagged });
        subscription
    }

    /// Sends `event` to everyone. For an event that carries the whole state
    /// (the connection, the Inbox), a lagged subscriber needs nothing more.
    pub(crate) fn push(&self, event: T) {
        self.push_or(event, Vec::new);
    }

    /// Sends `event` to everyone; a lagged subscriber gets `resync()`
    /// instead (when it is empty, the event itself).
    pub(crate) fn push_or(&self, event: T, resync: impl Fn() -> Vec<T>) {
        let mut subscribers = self.lock();
        subscribers.retain(|s| s.subscription.upgrade().is_some_and(|s| s.is_active()));
        let mut resynced: Option<Vec<T>> = None;
        for subscriber in subscribers.iter_mut() {
            let Some(subscription) = subscriber.subscription.upgrade() else { continue };
            if subscriber.lagged {
                let items = resynced.get_or_insert_with(&resync);
                let items = if items.is_empty() { std::slice::from_ref(&event) } else { items.as_slice() };
                subscriber.lagged = !items.iter().all(|item| subscription.push_event(item.clone()));
            } else if !subscription.push_event(event.clone()) {
                subscriber.lagged = true;
            }
        }
    }

    /// Ends every subscriber's stream (the core is going away).
    pub(crate) fn close(&self) {
        for subscriber in self.lock().drain(..) {
            if let Some(subscription) = subscriber.subscription.upgrade() {
                subscription.unsubscribe();
            }
        }
    }

    #[cfg(test)]
    fn subscribers(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(subscription: &Subscription<u32>) -> Vec<u32> {
        subscription.drain()
    }

    #[test]
    fn every_subscriber_hears_every_event_after_its_initial_state() {
        let hub = Hub::new(8);
        let a = hub.subscribe(vec![]);
        hub.push(1);
        let b = hub.subscribe(vec![100]);
        hub.push(2);
        assert_eq!(drain(&a), vec![1, 2]);
        assert_eq!(drain(&b), vec![100, 2]);
    }

    #[test]
    fn a_subscriber_that_falls_behind_gets_a_resync_instead_of_a_gap() {
        let hub = Hub::new(2);
        let slow = hub.subscribe(vec![]);
        let fast = hub.subscribe(vec![]);
        for n in 1..=3 {
            hub.push_or(n, || vec![1000]);
            drain(&fast);
        }
        // 3 didn't fit: the next push resyncs instead.
        assert_eq!(drain(&slow), vec![1, 2]);
        hub.push_or(4, || vec![1000]);
        assert_eq!(drain(&slow), vec![1000]);
        hub.push_or(5, || vec![1000]);
        assert_eq!(drain(&slow), vec![5]);
        assert_eq!(drain(&fast), vec![4, 5]);
    }

    #[test]
    fn gone_subscribers_are_dropped_and_close_ends_the_streams() {
        let hub = Hub::new(4);
        let kept = hub.subscribe(vec![]);
        drop(hub.subscribe(vec![]));
        let cancelled = hub.subscribe(vec![]);
        cancelled.unsubscribe();
        hub.push(1);
        assert_eq!(hub.subscribers(), 1);
        hub.close();
        assert!(!kept.is_active());
        assert_eq!(drain(&kept), vec![1]);
    }

    #[test]
    fn next_waits_for_a_push_from_another_thread_and_ends_with_the_stream() {
        let hub = Arc::new(Hub::new(4));
        let subscription = hub.subscribe(vec![]);
        let pusher = {
            let hub = hub.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                hub.push(7);
                hub.close();
            })
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let heard = runtime.block_on(async {
            let mut heard = Vec::new();
            while let Some(n) = subscription.next().await {
                heard.push(n);
            }
            heard
        });
        pusher.join().unwrap();
        assert_eq!(heard, vec![7]);
    }
}
