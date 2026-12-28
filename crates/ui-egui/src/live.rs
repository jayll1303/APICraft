//! A run while it goes on: stopping it, and the events of its stream as they arrive.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use apicraft_engine::{HttpResponse, Live, RunPlan, ServerEvent, StreamNews};

/// How long the workbench listens to a stream nobody stops.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// How much of an event its row shows.
const ROW_CHARS: usize = 300;

/// What a stream sent so far. The engine's limits on its size and count hold for this too.
#[derive(Debug, Default)]
pub struct Received {
    /// The status, its reason and the protocol; none until the server answered with a stream.
    pub head: Option<(u16, String, String)>,
    pub events: Vec<ServerEvent>,
    /// The first line of each event, short enough for its row.
    pub rows: Vec<String>,
}

/// The run of a tab.
#[derive(Debug, Clone, Default)]
pub struct LiveRun {
    live: Live,
    received: Arc<Mutex<Received>>,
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
        }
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
                self.rows.push(row(&event));
                self.events.push(event);
            }
        }
    }
}

/// The time an event arrived, its name, and the start of its data.
fn row(event: &ServerEvent) -> String {
    let start: String = event
        .data
        .chars()
        .take(ROW_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let name = event.event.as_deref().unwrap_or("message");
    let name: String = name.chars().take(40).collect();
    let time = Moment(event.at_ms);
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
        let events = count(stream.count);
        format!("{events} · {}", stream.end.text())
    })
}

/// `1 event`, `2 events`.
#[must_use]
pub fn count(events: usize) -> String {
    if events == 1 {
        String::from("1 event")
    } else {
        format!("{events} events")
    }
}
