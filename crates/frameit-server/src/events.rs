//! The in-process event bus behind the kiosk's SSE stream
//! (`GET /api/kiosk/{id}/events`, Contract 2).
//!
//! One bounded broadcast channel per frame plus one global. Publishing never
//! waits and never fails: with nobody subscribed the event is dropped, because
//! a kiosk that connects later fetches the current state anyway. A subscriber
//! that falls behind loses the oldest events, not the newest, and the publisher
//! never notices.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tokio::sync::broadcast::{self, error::RecvError};

/// Events kept per channel for a slow subscriber. Events are rare (an admin
/// click, a track change), so this is minutes of backlog, not milliseconds.
const CAPACITY: usize = 64;

/// The JSON is the SSE event's data: `{"type": "display", "on": true}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Command {
        command: KioskCommand,
    },
    /// Rotation or interval changed: fetch the config again.
    Config,
    /// The now-playing state changed: fetch the next item again.
    NowPlaying,
    /// The screen's power state, from the agent's `display.*` results.
    Display {
        on: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KioskCommand {
    Next,
    Refresh,
}

/// Cheap to clone; every clone is the same bus.
#[derive(Clone)]
pub struct EventBus(Arc<Mutex<Channels>>);

struct Channels {
    /// `None` once the bus is closed.
    global: Option<broadcast::Sender<Event>>,
    /// Only frames somebody has subscribed to.
    frames: HashMap<i64, broadcast::Sender<Event>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Channels {
            global: Some(broadcast::channel(CAPACITY).0),
            frames: HashMap::new(),
        })))
    }
}

impl EventBus {
    /// Sends `event` to one frame's subscribers, or to every frame's with
    /// `None`.
    pub fn publish(&self, frame_id: Option<i64>, event: Event) {
        let mut channels = self.channels();
        let Some(id) = frame_id else {
            if let Some(tx) = &channels.global {
                let _ = tx.send(event);
            }
            return;
        };
        // `send` fails only when the last subscriber has gone.
        if let Some(tx) = channels.frames.get(&id)
            && tx.send(event).is_err()
        {
            channels.frames.remove(&id);
        }
    }

    /// Events for `frame_id` published from now on, global ones included.
    pub fn subscribe(&self, frame_id: i64) -> Subscription {
        let mut channels = self.channels();
        let new = || broadcast::channel(CAPACITY).0;
        let (own, global) = match channels.global.as_ref().map(|g| g.subscribe()) {
            Some(global) => {
                let own = channels.frames.entry(frame_id).or_insert_with(new);
                (own.subscribe(), global)
            }
            // Closed: the senders are dropped right here, so the first `recv`
            // says so.
            None => (new().subscribe(), new().subscribe()),
        };
        Subscription {
            frame_id,
            own,
            global,
            lagged: false,
        }
    }

    /// Ends every subscription to a frame, because the frame is gone.
    pub fn close(&self, frame_id: i64) {
        self.channels().frames.remove(&frame_id);
    }

    /// Ends every subscription, present and future. A kiosk's event stream
    /// never ends by itself, and a graceful shutdown waits for open responses.
    pub fn close_all(&self) {
        let mut channels = self.channels();
        channels.global = None;
        channels.frames.clear();
    }

    fn channels(&self) -> MutexGuard<'_, Channels> {
        // No update can panic halfway, so the map is whole even if a holder of
        // the lock did.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Subscription {
    frame_id: i64,
    own: broadcast::Receiver<Event>,
    global: broadcast::Receiver<Event>,
    lagged: bool,
}

impl Subscription {
    /// The next event. `None` once the frame's channel or the bus is closed.
    /// Cancel-safe, so it can sit in a `select!`.
    pub async fn recv(&mut self) -> Option<Event> {
        loop {
            let got = tokio::select! {
                e = self.own.recv() => e,
                e = self.global.recv() => e,
            };
            match got {
                Ok(event) => return Some(event),
                Err(RecvError::Closed) => return None,
                Err(RecvError::Lagged(missed)) => {
                    if !self.lagged {
                        self.lagged = true;
                        tracing::warn!(
                            "[events] frame {}: a slow subscriber missed {missed} events",
                            self.frame_id
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn frame_events_stay_on_their_frame_and_global_ones_reach_all() {
        let bus = EventBus::default();
        let mut one = bus.subscribe(1);
        let mut two = bus.subscribe(2);
        bus.publish(Some(1), Event::Display { on: false });
        assert_eq!(one.recv().await, Some(Event::Display { on: false }));
        bus.publish(None, Event::NowPlaying);
        assert_eq!(one.recv().await, Some(Event::NowPlaying));
        assert_eq!(two.recv().await, Some(Event::NowPlaying), "not frame 1's");
    }

    #[tokio::test]
    async fn a_lagging_subscriber_skips_ahead_to_the_newest_events() {
        let bus = EventBus::default();
        let mut sub = bus.subscribe(1);
        for _ in 0..CAPACITY {
            bus.publish(Some(1), Event::Config);
        }
        for _ in 0..CAPACITY {
            bus.publish(Some(1), Event::Display { on: true });
        }
        for _ in 0..CAPACITY {
            assert_eq!(sub.recv().await, Some(Event::Display { on: true }));
        }
        bus.publish(Some(1), Event::Config);
        assert_eq!(sub.recv().await, Some(Event::Config));
    }

    #[tokio::test]
    async fn publishing_to_nobody_leaves_nothing_behind() {
        let bus = EventBus::default();
        bus.publish(Some(1), Event::Config);
        assert!(bus.channels().frames.is_empty());
        drop(bus.subscribe(1));
        bus.publish(Some(1), Event::Config);
        assert!(bus.channels().frames.is_empty());
    }

    #[tokio::test]
    async fn closing_ends_subscriptions() {
        let bus = EventBus::default();
        let (mut one, mut two) = (bus.subscribe(1), bus.subscribe(2));
        bus.close(1);
        assert_eq!(one.recv().await, None);
        bus.publish(Some(2), Event::Config);
        assert_eq!(two.recv().await, Some(Event::Config), "frame 2 goes on");
        bus.close_all();
        assert_eq!(two.recv().await, None);
        // A stream opened while the server is stopping ends at once.
        assert_eq!(bus.subscribe(3).recv().await, None);
        bus.publish(None, Event::Config);
        assert!(bus.channels().frames.is_empty());
    }

    #[test]
    fn wire_shapes() {
        let v = |e: Event| serde_json::to_value(e).unwrap();
        assert_eq!(
            v(Event::Command {
                command: KioskCommand::Next
            }),
            json!({"type": "command", "command": "next"})
        );
        assert_eq!(v(Event::Config), json!({"type": "config"}));
        assert_eq!(v(Event::NowPlaying), json!({"type": "now_playing"}));
        assert_eq!(
            v(Event::Display { on: false }),
            json!({"type": "display", "on": false})
        );
    }
}
