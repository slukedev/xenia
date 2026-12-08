//! What the app's situation tells the core: in front or not, suspended or not, a new network.

use nsh_core::{element::Os, platform::Lifecycle, prelude::*};

use super::AppStore;

/// Follows the app's lifecycle and the device's network for as long as the current owner lives.
///
/// Phones suspend apps in the background, so sync stops cleanly there and resumes on return; the
/// desktops keep syncing in the background, as Messages does, so notifications arrive.
pub fn follow_lifecycle(store: AppStore) {
    let suspends = matches!(os(), Os::Ios | Os::Android);
    let paused = stored(false);
    effect(move || {
        let now = lifecycle();
        untracked(|| {
            store.set_active(now == Lifecycle::Active);
            if !suspends {
                return;
            }
            let background = now == Lifecycle::Background;
            if background != paused.get() {
                paused.replace(background);
                if background { store.pause() } else { store.resume() }
            }
        });
    });

    let seen = stored(None::<(nsh_core::platform::NetworkKind, u32)>);
    effect(move || {
        let now = (network().kind, wake_count());
        untracked(|| {
            if seen.replace(Some(now)).is_some_and(|before| before != now) {
                store.network_changed();
            }
        });
    });
}
