//! Applies bounded, peer-addressed request windows without trusting forwarded headers.
use std::{
    collections::HashMap,
    net::IpAddr,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use crate::Reject;

#[derive(Eq, Hash, PartialEq)]
pub(crate) enum Action {
    Login,
    Session,
    HostRequest,
    Recipient([u8; 32]),
    HostPoll,
    HostDecision,
    SecondFactor,
    RequestApproval(String),
    Claim(String),
    Pair(String),
    Browser(String),
    OfflineBrowser,
    File(String),
    Probe(String),
    Host,
    MobilePush,
    MobileEvents,
}

#[derive(Default)]
struct Window {
    reset: Option<Instant>,
    counts: HashMap<(Option<IpAddr>, Action), u32>,
}

#[derive(Default)]
pub(crate) struct Limits(Mutex<Window>);

impl Limits {
    pub(crate) fn check(&self, address: IpAddr, action: Action) -> Result<(), Reject> {
        // The QueryOne login endpoints and T3 host requests both allow 20/minute.
        // Polling a granted request must not spend the new-approval budget.
        let budget = match action {
            Action::RequestApproval(_) => 6,
            Action::Login
            | Action::SecondFactor
            | Action::Pair(_)
            | Action::HostRequest
            | Action::Recipient(_) => 20,
            Action::HostPoll => 240,
            Action::HostDecision => 60,
            Action::Claim(_)
            | Action::Browser(_)
            | Action::OfflineBrowser
            | Action::Probe(_)
            | Action::MobileEvents => 60,
            Action::File(_) | Action::Host | Action::Session | Action::MobilePush => 120,
        };
        let now = Instant::now();
        let mut window = self.0.lock();
        if window.reset.is_none_or(|reset| reset <= now) {
            window.reset = Some(now + Duration::from_secs(60));
            window.counts.clear();
        }
        let source = (!matches!(action, Action::Recipient(_))).then_some(address);
        let key = (source, action);
        if window.counts.len() >= 4096 && !window.counts.contains_key(&key) {
            return Err(Reject::LIMITED);
        }
        let count = window.counts.entry(key).or_default();
        if *count >= budget {
            return Err(Reject::LIMITED);
        }
        *count += 1;
        Ok(())
    }
}
