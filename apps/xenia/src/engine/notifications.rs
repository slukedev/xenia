//! How conversations notify this device, by the core's rule and the app's Rooms setting.

use xenia_core::{ConversationSummary, NotificationMode, effective_notification_mode};

use super::AppStore;

impl AppStore {
    /// Groups without a mode of their own notify for every message (otherwise for mentions).
    /// Reading subscribes.
    pub fn rooms_notify_for_all(&self) -> bool {
        self.preferences().rooms_notify_for_all
    }

    /// How `summary` notifies now: a mode chosen a moment ago, else the core's rule (its own
    /// mode, or the defaults Settings describes). Reading subscribes.
    pub fn notification_mode(&self, summary: &ConversationSummary) -> NotificationMode {
        let reference = xenia_core::ConversationRef { account_id: summary.account_id.clone(), id: summary.id.clone() };
        match self.pending(&reference).and_then(|p| p.is_muted) {
            Some(true) => NotificationMode::Mute,
            Some(false) => NotificationMode::AllMessages,
            None => effective_notification_mode(summary.clone(), self.rooms_notify_for_all()),
        }
    }
}
