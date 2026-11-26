//! Process-local, bounded fan-out (Python `bus.py`). Publishers never wait for subscribers.
//!
//! Each subscription owns a queue of at most [`QUEUE_LIMIT`] messages. Termination
//! (`close`) **discards queued content**, optionally leaves one terminal message and then
//! ends the stream; an overflowing queue closes itself. Unlike Python, every operation is
//! synchronous and thread-safe (no event-loop hand-off), so a policy commit that calls
//! [`EventBus::close`] has closed every stream before the commit's caller continues — the
//! ACK barrier (`PolicySends`) then only has to wait for writes already in flight.
//!
//! [`EventBus::epoch`] counts every termination. Non-streaming responses compare it at the
//! hand-off instant to a value read *before* their final policy check, a cheap lock-free
//! "did anything policy-relevant close since?" test.
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Notify;

pub const QUEUE_LIMIT: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: String,
    pub payload: Value,
}

impl Message {
    pub fn new(kind: &str, payload: Value) -> Self {
        Self {
            kind: kind.to_owned(),
            payload,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct SubState {
    queue: VecDeque<Arc<Message>>,
    closed: bool,
    principal: Option<String>,
}

struct SubInner {
    id: u64,
    state: Mutex<SubState>,
    notify: Notify,
    bus: Arc<BusShared>,
}

impl SubInner {
    fn close(&self, terminal: Option<Arc<Message>>) {
        {
            let mut state = lock(&self.state);
            if state.closed {
                return;
            }
            state.closed = true;
            state.queue.clear();
            if let Some(message) = terminal {
                state.queue.push_back(message);
            }
        }
        lock(&self.bus.subscribers).remove(&self.id);
        self.notify.notify_one();
    }
}

struct BusShared {
    subscribers: Mutex<HashMap<u64, Arc<SubInner>>>,
    next_id: AtomicU64,
    epoch: AtomicU64,
}

/// One consumer of the bus. Dropping it unsubscribes.
pub struct Subscription {
    inner: Arc<SubInner>,
}

impl Subscription {
    /// Next message; `None` once the subscription is closed and drained.
    pub async fn next(&self) -> Option<Arc<Message>> {
        loop {
            {
                let mut state = lock(&self.inner.state);
                if let Some(message) = state.queue.pop_front() {
                    return Some(message);
                }
                if state.closed {
                    return None;
                }
            }
            // `notify_one` stores a permit, so a wake-up between the check above and
            // this await is never lost (single consumer).
            self.inner.notify.notified().await;
        }
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.inner.state).closed
    }

    pub fn close(&self) {
        self.inner.close(None);
    }

    /// Bind the subscription to an authorization principal (token id or `panel:<session>`).
    pub fn set_principal(&self, principal: &str) {
        lock(&self.inner.state).principal = Some(principal.to_owned());
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.inner.close(None);
    }
}

#[derive(Clone)]
pub struct EventBus {
    shared: Arc<BusShared>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(BusShared {
                subscribers: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Register **before** taking the initial snapshot so nothing between them is lost.
    pub fn subscribe(&self) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let inner = Arc::new(SubInner {
            id,
            state: Mutex::new(SubState {
                queue: VecDeque::new(),
                closed: false,
                principal: None,
            }),
            notify: Notify::new(),
            bus: Arc::clone(&self.shared),
        });
        lock(&self.shared.subscribers).insert(id, Arc::clone(&inner));
        Subscription { inner }
    }

    fn snapshot(&self) -> Vec<Arc<SubInner>> {
        lock(&self.shared.subscribers).values().cloned().collect()
    }

    pub fn publish(&self, kind: &str, payload: Value) {
        let message = Arc::new(Message::new(kind, payload));
        for subscriber in self.snapshot() {
            let overflow = {
                let mut state = lock(&subscriber.state);
                if state.closed {
                    false
                } else if state.queue.len() >= QUEUE_LIMIT {
                    true
                } else {
                    state.queue.push_back(Arc::clone(&message));
                    false
                }
            };
            if overflow {
                subscriber.close(None);
            } else {
                subscriber.notify.notify_one();
            }
        }
    }

    /// Terminate every subscription. Only a `"locked"` message is ever written to a client;
    /// other kinds (`privacy_changed`, `views_changed`) just end the stream silently.
    pub fn close(&self, kind: &str, payload: Value) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        let terminal = Arc::new(Message::new(kind, payload));
        for subscriber in self.snapshot() {
            subscriber.close(Some(Arc::clone(&terminal)));
        }
    }

    pub fn close_principal(&self, principal: &str) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        for subscriber in self.snapshot() {
            let matches = lock(&subscriber.state).principal.as_deref() == Some(principal);
            if matches {
                subscriber.close(None);
            }
        }
    }

    pub fn epoch(&self) -> u64 {
        self.shared.epoch.load(Ordering::SeqCst)
    }

    pub fn subscriber_count(&self) -> usize {
        lock(&self.shared.subscribers).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn publish_delivers_in_order_and_close_discards_the_queue() {
        let bus = EventBus::new();
        let sub = bus.subscribe();
        bus.publish("now", json!(1));
        bus.publish("now", json!(2));
        assert_eq!(sub.next().await.unwrap().payload, json!(1));
        bus.publish("now", json!(3));
        bus.close("locked", Value::Null);
        // queued content (2, 3) is gone; only the terminal message remains
        assert_eq!(sub.next().await.unwrap().kind, "locked");
        assert!(sub.next().await.is_none());
        assert!(sub.is_closed());
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[tokio::test]
    async fn a_full_queue_closes_only_that_subscriber() {
        let bus = EventBus::new();
        let slow = bus.subscribe();
        let live = bus.subscribe();
        for n in 0..QUEUE_LIMIT {
            bus.publish("now", json!(n));
            live.next().await.unwrap();
        }
        bus.publish("now", json!("overflow"));
        assert!(slow.is_closed(), "overflow closes the slow subscriber");
        assert!(slow.next().await.is_none(), "no content survives overflow");
        assert_eq!(live.next().await.unwrap().payload, json!("overflow"));
        assert!(!live.is_closed());
    }

    #[tokio::test]
    async fn close_principal_targets_one_principal() {
        let bus = EventBus::new();
        let (a, b) = (bus.subscribe(), bus.subscribe());
        a.set_principal("token-a");
        b.set_principal("token-b");
        let before = bus.epoch();
        bus.close_principal("token-a");
        assert!(a.is_closed() && !b.is_closed());
        assert!(bus.epoch() > before);
    }

    #[tokio::test]
    async fn a_waiting_consumer_wakes_on_publish_and_on_close() {
        let bus = EventBus::new();
        let sub = bus.subscribe();
        let waiter = tokio::spawn(async move {
            let first = sub.next().await.map(|m| m.kind.clone());
            let second = sub.next().await.map(|m| m.kind.clone());
            (first, second)
        });
        tokio::task::yield_now().await;
        bus.publish("event", json!({}));
        tokio::task::yield_now().await;
        bus.close("privacy_changed", Value::Null);
        let (first, second) = waiter.await.unwrap();
        assert_eq!(first.as_deref(), Some("event"));
        assert_eq!(second.as_deref(), Some("privacy_changed"));
    }
}
