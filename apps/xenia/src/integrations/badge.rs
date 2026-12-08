//! The unread count on the app's icon: the Dock tile on the Mac, the taskbar button's overlay on
//! Windows, the launcher on Linux docks that read the Unity launcher API (Ubuntu's, Plasma, Dash
//! to Dock), the home screen icon on iOS. Android launchers mark an app with banners showing on
//! their own and have no count to set.

use nsh_core::prelude::*;

use crate::engine::{AppStore, Lists, Phase};

/// The count to show: every account's unread conversations together, as the Apple app counts
/// them. `None` until the lists have loaded, so a launch never flashes 0 over the last count.
pub fn count(phase: &Phase, lists: &Lists) -> Option<u32> {
    match phase {
        Phase::Welcome => Some(0),
        Phase::Ready if lists.is_loaded => Some(lists.together.list.unread.total),
        _ => None,
    }
}

/// Follows the count for as long as the current owner lives, setting it only when it changes.
pub(crate) fn start(store: AppStore) {
    if super::notifications::quiet() {
        return;
    }
    let shown = stored(None::<u32>);
    effect(move || {
        let Some(count) = count(&store.phase(), &store.lists()) else { return };
        if shown.replace(Some(count)) != Some(count) {
            set_badge(count);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{ListView, Shared, empty_list};

    fn lists(loaded: bool, unread: u32) -> Lists {
        let mut list = empty_list();
        list.unread.total = unread;
        Lists {
            is_loaded: loaded,
            together: ListView { list: Shared::new(list), is_loaded: loaded },
            ..Lists::default()
        }
    }

    #[test]
    fn the_badge_counts_unread_conversations_once_loaded() {
        assert_eq!(count(&Phase::Ready, &lists(true, 3)), Some(3));
        assert_eq!(count(&Phase::Ready, &lists(false, 3)), None);
        assert_eq!(count(&Phase::Launching, &lists(true, 3)), None);
        assert_eq!(count(&Phase::Welcome, &lists(false, 0)), Some(0));
        assert_eq!(count(&Phase::Ready, &lists(true, 0)), Some(0));
    }
}
