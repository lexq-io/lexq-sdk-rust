//! The circuit breaker that the calls of one client share.

use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

use crate::connection::lock;

/// How much longer than its deadline a trial call can take. A call ends at its deadline by itself,
/// so one that goes on for longer has a future that nobody polls.
const GRACE: Duration = Duration::from_secs(1);

/// Counts calls, opens when enough of them fail in a row, and after a cool-down lets one trial
/// call through.
pub(crate) struct Breaker {
    threshold: u32,
    cooldown: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    count: u32,
    /// When the breaker last opened, while it is open. Calls then skip the network.
    opened: Option<Instant>,
    /// Until when the trial call that is running keeps the others out.
    trial: Option<Instant>,
}

/// A call's permission to go through the breaker. Dropping it says that the call sent nothing or
/// was canceled: the count stays, and a trial is free again for a later call.
pub(crate) struct Ticket<'a> {
    breaker: &'a Breaker,
    /// What [`State::trial`] says while this is the one call that tests LexQ after the cool-down.
    /// Another call can take its place once that time is over, and then the two differ.
    trial: Option<Instant>,
}

impl Breaker {
    pub(crate) fn new(threshold: u32, cooldown: Duration) -> Breaker {
        Breaker { threshold, cooldown, state: Mutex::default() }
    }

    /// Returns a ticket for a call that may go through, or `None` while the breaker is open. `end`
    /// is when the deadline of the call is over.
    pub(crate) fn enter(&self, end: Instant) -> Option<Ticket<'_>> {
        let mut state = lock(&self.state);
        let Some(opened) = state.opened else {
            return Some(Ticket { breaker: self, trial: None });
        };
        let is_trying = state.trial.is_some_and(|until| Instant::now() < until);
        if is_trying || opened.elapsed() < self.cooldown {
            return None;
        }
        state.trial = Some(end + GRACE);
        Some(Ticket { breaker: self, trial: state.trial })
    }
}

impl Ticket<'_> {
    /// Notes that the call ended in a way that counts: as a deadline, timeout, or connection
    /// failure, or on a 5xx answer without P-003.
    pub(crate) fn failed(mut self) {
        let mut state = lock(&self.breaker.state);
        // Taking the trial leaves nothing for the drop to free.
        if let Some(until) = self.trial.take() {
            // Once its time was over, another call may have become the trial.
            if state.trial == Some(until) {
                state.trial = None;
                state.opened = Some(Instant::now());
            }
            return;
        }
        state.count = state.count.saturating_add(1);
        if state.opened.is_none() && state.count >= self.breaker.threshold {
            state.opened = Some(Instant::now());
        }
    }

    /// Notes that the call got an answer that does not count. The count goes back to zero, and a
    /// trial closes the breaker.
    pub(crate) fn answered(mut self) {
        let mut state = lock(&self.breaker.state);
        if let Some(until) = self.trial.take() {
            if state.trial != Some(until) {
                return;
            }
            state.trial = None;
            state.opened = None;
        }
        state.count = 0;
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.trial.is_some() {
            let mut state = lock(&self.breaker.state);
            if state.trial == self.trial {
                state.trial = None;
            }
        }
    }
}
