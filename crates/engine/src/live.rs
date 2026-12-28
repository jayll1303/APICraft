//! Following a run while it goes on.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use apicraft_http::{StreamLimits, StreamNews};

/// How a run is followed and stopped from outside.
#[derive(Clone, Default)]
pub struct Live {
    /// Stops the run's request, or the stream it opened, once it is set.
    pub cancel: Arc<AtomicBool>,
    /// When a response that is a stream is stopped.
    pub limits: StreamLimits,
    /// Gets the events of a stream as they arrive, on the thread that sends. Never called in
    /// agent mode.
    pub sink: Option<StreamSink>,
    /// Messages a person writes while the WebSocket is open. They go out in this order, with
    /// their variables filled in. Never read in agent mode, where every message is checked
    /// before the socket opens.
    pub outbox: Arc<Mutex<VecDeque<String>>>,
}

pub type StreamSink = Arc<dyn Fn(StreamNews) + Send + Sync>;

impl Live {
    /// Sends `message` on the run's WebSocket, once it is open.
    pub fn send(&self, message: String) {
        self.outbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(message);
    }

    /// Stops the run.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl fmt::Debug for Live {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Live")
            .field("cancel", &self.cancel)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}
