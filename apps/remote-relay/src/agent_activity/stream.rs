//! Broadcasts T3-shaped activity payloads per account for Android no-GMS SSE subscribers.
use std::collections::{BTreeMap, HashMap};

use parking_lot::Mutex;
use tokio::sync::broadcast;

use crate::environments::Hash;

const CHANNEL_CAPACITY: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct ActivityEvent {
    pub data: BTreeMap<String, String>,
}

#[derive(Default)]
pub(crate) struct EventBus {
    channels: Mutex<HashMap<Hash, broadcast::Sender<ActivityEvent>>>,
}

impl EventBus {
    pub(crate) fn subscribe(&self, account: Hash) -> broadcast::Receiver<ActivityEvent> {
        let mut channels = self.channels.lock();
        channels.retain(|_, sender| sender.receiver_count() > 0);
        channels
            .entry(account)
            .or_insert_with(|| broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe()
    }

    pub(crate) fn publish(&self, account: Hash, data: BTreeMap<String, String>) {
        let sender = self.channels.lock().get(&account).cloned();
        if let Some(sender) = sender {
            let _ = sender.send(ActivityEvent { data });
        }
    }
}
