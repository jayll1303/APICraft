//! A run while it goes on: stopping it, and the events or messages of its stream as they arrive.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use apicraft_engine::{HttpResponse, Live, RunPlan, StreamKind, StreamNews};

/// How long the workbench listens to a stream nobody stops.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// How much of an event its row shows.
const ROW_CHARS: usize = 300;

/// An event, or a message of a WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The name of the event, or what became of the message: [`SENT`], [`RECEIVED`] or
    /// [`NOT_SENT`].
    pub name: String,
    pub id: Option<String>,
    pub data: String,
}

pub const SENT: &str = "sent";
pub const RECEIVED: &str = "received";
pub const NOT_SENT: &str = "not sent";

/// What a stream sent so far. The engine's limits on its size and count hold for this too.
#[derive(Debug, Default)]
pub struct Received {
    /// The status, its reason and the protocol; none until the server answered with a stream.
    pub head: Option<(u16, String, String)>,
    pub events: Vec<Item>,
    /// The first line of each event, short enough for its row.
    pub rows: Vec<String>,
    last_ms: u64,
}

/// The run of a tab.
#[derive(Debug, Clone, Default)]
pub struct LiveRun {
    live: Live,
    received: Arc<Mutex<Received>>,
    kind: StreamKind,
}

impl LiveRun {
    /// Follows the run of `plan` from its start.
    #[must_use]
    pub fn follow(plan: &mut RunPlan) -> Self {
        plan.live.limits.time = Some(LONGEST);
        let received = Arc::new(Mutex::new(Received::default()));
        let sink = Arc::clone(&received);
        plan.live.sink = Some(Arc::new(move |news| {
            lock(&sink).add(news);
        }));
        Self {
            live: plan.live.clone(),
            received,
            kind: if plan.request.is_websocket() {
                StreamKind::Messages
            } else {
                StreamKind::Events
            },
        }
    }

    /// What the run's stream is made of, if it has one.
    #[must_use]
    pub fn kind(&self) -> StreamKind {
        self.kind
    }

    /// Whether the server answered with a stream, or opened the WebSocket.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.received().head.is_some()
    }

    /// Sends `message` on the open WebSocket.
    pub fn send(&self, message: String) {
        self.live.send(message);
    }

    pub fn stop(&self) {
        self.live.stop();
    }

    /// What arrived so far. The stream waits while this is held.
    pub fn received(&self) -> MutexGuard<'_, Received> {
        lock(&self.received)
    }
}

fn lock(received: &Mutex<Received>) -> MutexGuard<'_, Received> {
    received.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Received {
    fn add(&mut self, news: StreamNews) {
        match news {
            StreamNews::Opened {
                status,
                reason,
                protocol,
            } => self.head = Some((status, reason, protocol)),
            StreamNews::Event(event) => {
                let name = event.event.unwrap_or_else(|| String::from("message"));
                self.push(event.at_ms, name, event.id, event.data);
            }
            StreamNews::Message(message) => {
                let name = if message.sent { SENT } else { RECEIVED };
                self.last_ms = message.at_ms;
                self.push(message.at_ms, name.to_string(), None, message.text);
            }
            StreamNews::NotSent(why) => {
                self.push(self.last_ms, NOT_SENT.to_string(), None, why);
            }
        }
    }

    fn push(&mut self, at_ms: u64, name: String, id: Option<String>, data: String) {
        let item = Item { name, id, data };
        self.rows.push(row(at_ms, &item));
        self.events.push(item);
    }
}

/// The time an event arrived, its name, and the start of its data.
fn row(at_ms: u64, event: &Item) -> String {
    let start: String = event
        .data
        .chars()
        .take(ROW_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let name: String = event.name.chars().take(40).collect();
    let time = Moment(at_ms);
    format!("{time:>9}  {name}  {start}")
}

/// Milliseconds since the request was sent.
struct Moment(u64);

impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = format!("{}.{:03} s", self.0 / 1000, self.0 % 1000);
        f.pad(&text)
    }
}

/// What came of a stream, in a few words.
#[must_use]
pub fn summary(response: &HttpResponse) -> String {
    response.stream.map_or_else(String::new, |stream| {
        let items = count(stream.count, stream.kind);
        let close = close_text(response).map_or_else(String::new, |c| format!(" · {c}"));
        format!("{items} · {}{close}", stream.end_text())
    })
}

/// The code and reason a server closed the WebSocket with, unless there is nothing to say.
#[must_use]
pub fn close_text(response: &HttpResponse) -> Option<String> {
    let close = response.close.as_ref()?;
    if close.reason.is_empty() {
        return (!matches!(close.code, 1000 | 1005)).then(|| close.code.to_string());
    }
    let reason: String = close.reason.chars().take(120).collect();
    Some(format!("{} {reason}", close.code))
}

/// `1 event`, `2 events`, `2 messages`.
#[must_use]
pub fn count(count: usize, kind: StreamKind) -> String {
    let name = kind.name();
    let name = if count == 1 {
        name.trim_end_matches('s')
    } else {
        name
    };
    format!("{count} {name}")
}
