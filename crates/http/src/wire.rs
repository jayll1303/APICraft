//! What a request on the wire obeys while it runs: a deadline that can move, and a cancel flag.
//!
//! `ureq` sets the time for a request when it starts, but a stream gets its own time once the
//! server has answered with one. It also has no way to stop a request that waits. So the waiting
//! is done here, between `ureq` and the socket, in short steps.

use std::cell::RefCell;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, NextTimeout, TcpConnector, Transport,
};

/// How long one wait for the server lasts at most before the cancel flag is looked at again.
const STEP: Duration = Duration::from_millis(100);

/// The deadline and the cancel flag of a request.
#[derive(Debug, Clone)]
pub(crate) struct Wire {
    deadline: Arc<Mutex<Instant>>,
    cancel: Arc<AtomicBool>,
}

thread_local! {
    /// The request this thread sends. A connection may serve many requests, one after the other,
    /// so it cannot belong to one of them.
    static CURRENT: RefCell<Option<Wire>> = const { RefCell::new(None) };
}

/// Ends the rule of a [`Wire`] over this thread when dropped.
pub(crate) struct Active(());

impl Drop for Active {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(Option::take);
    }
}

impl Wire {
    pub(crate) fn new(cancel: Arc<AtomicBool>, time: Duration) -> Self {
        Self {
            deadline: Arc::new(Mutex::new(Instant::now() + time)),
            cancel,
        }
    }

    /// Applies to everything this thread sends and receives until the result is dropped.
    pub(crate) fn activate(&self) -> Active {
        CURRENT.set(Some(self.clone()));
        Active(())
    }

    /// Allows `time` from now on.
    pub(crate) fn allow(&self, time: Duration) {
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now() + time;
    }

    pub(crate) fn left(&self) -> Duration {
        self.deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .saturating_duration_since(Instant::now())
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// `timeout`, but not past the deadline of the request.
fn bounded(timeout: NextTimeout) -> Result<NextTimeout, ureq::Error> {
    let Some(wire) = CURRENT.with_borrow(Clone::clone) else {
        return Ok(timeout);
    };
    if wire.cancelled() {
        return Err(ureq::Error::Io(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "cancelled",
        )));
    }
    let left = wire.left();
    if left.is_zero() {
        return Err(ureq::Error::Timeout(ureq::Timeout::Global));
    }
    if left < *timeout.after {
        return Ok(NextTimeout {
            after: left.into(),
            reason: ureq::Timeout::Global,
            ..timeout
        });
    }
    Ok(timeout)
}

/// Opens TCP connections that obey the [`Wire`] of the thread that uses them.
#[derive(Debug, Default)]
pub(crate) struct WireConnector(TcpConnector);

impl<In: Transport> Connector<In> for WireConnector {
    type Out = WireTransport<Either<In, <TcpConnector as Connector<In>>::Out>>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let details = ConnectionDetails {
            uri: details.uri,
            addrs: details.addrs.clone(),
            config: details.config,
            request_level: details.request_level,
            resolver: details.resolver,
            now: details.now,
            timeout: bounded(details.timeout)?,
            current_time: Arc::clone(&details.current_time),
            run_connector: Arc::clone(&details.run_connector),
            register_shutdown: Arc::clone(&details.register_shutdown),
        };
        Ok(self
            .0
            .connect(&details, chained)?
            .map(|inner| WireTransport(Either::B(inner))))
    }
}

pub(crate) struct WireTransport<T>(T);

impl<T> fmt::Debug for WireTransport<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireTransport").finish_non_exhaustive()
    }
}

impl<T: Transport> Transport for WireTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.0.transmit_output(amount, bounded(timeout)?)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let started = Instant::now();
        loop {
            let mut left = timeout;
            left.after = timeout.after.saturating_sub(started.elapsed()).into();
            let mut step = bounded(left)?;
            let last = *step.after <= STEP;
            if !last {
                step.after = STEP.into();
            }
            match self.0.await_input(step) {
                Err(ureq::Error::Timeout(_)) if !last => {}
                other => return other,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}
