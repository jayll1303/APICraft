//! Following a run while it goes on.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
}

pub type StreamSink = Arc<dyn Fn(StreamNews) + Send + Sync>;

impl Live {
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
