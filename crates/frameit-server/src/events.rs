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
pub struct EventBus(Arc<Inner>);

struct Inner {
    global: broadcast::Sender<Event>,
    /// Only frames somebody has subscribed to.
    frames: Mutex<HashMap<i64, broadcast::Sender<Event>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self(Arc::new(Inner {
            global: broadcast::channel(CAPACITY).0,
            frames: Mutex::default(),
        }))
    }
}

impl EventBus {
    /// Sends `event` to one frame's subscribers, or to every frame's with
    /// `None`.
    pub fn publish(&self, frame_id: Option<i64>, event: Event) {
        let Some(id) = frame_id else {
            let _ = self.0.global.send(event);
            return;
        };
        let mut frames = self.frames();
        // `send` fails only when the last subscriber has gone.
        if let Some(tx) = frames.get(&id)
            && tx.send(event).is_err()
        {
            frames.remove(&id);
        }
    }

    /// Events for `frame_id` published from now on, global ones included.
    pub fn subscribe(&self, frame_id: i64) -> Subscription {
        let own = self
            .frames()
            .entry(frame_id)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .subscribe();
        Subscription {
            frame_id,
            own,
            global: self.0.global.subscribe(),
            lagged: false,
        }
    }

    fn frames(&self) -> MutexGuard<'_, HashMap<i64, broadcast::Sender<Event>>> {
        // Every update is a single insert or remove, so a panic elsewhere
        // can't have left the map half changed.
        self.0.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Subscription {
    frame_id: i64,
    own: broadcast::Receiver<Event>,
    global: broadcast::Receiver<Event>,
    lagged: bool,
}

impl Subscription {
    /// The next event. `None` once the bus is gone (shutdown). Cancel-safe, so
    /// it can sit in a `select!`.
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
        assert!(bus.frames().is_empty());
        drop(bus.subscribe(1));
        bus.publish(Some(1), Event::Config);
        assert!(bus.frames().is_empty());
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
