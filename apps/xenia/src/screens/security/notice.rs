//! At the top of the lists while this device isn't verified and there is encrypted history it
//! can't read yet: one line on why, Verify, and Not Now (until the next launch).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountInfo, AccountState, BackupStatus, EncryptionStatus};

use super::verification_view;
use crate::engine::{AppStore, VerifyTarget};
use crate::screens::accounts::copy;
use crate::theme::Role;
use crate::ui::{ButtonVariant, Icon, Size, button, notice_banner, sheet};

thread_local! {
    /// Accounts whose notice was put off with Not Now, until the next launch.
    static PUT_OFF: RefCell<HashSet<AccountId>> = RefCell::new(HashSet::new());
}

/// Backup off means a fresh account with nothing locked away: nothing to unlock.
pub fn wants_verifying(encryption: &EncryptionStatus) -> bool {
    !encryption.is_device_verified && !matches!(encryption.backup, BackupStatus::Off | BackupStatus::Checking)
}

fn needs_notice(store: AppStore, account: &AccountInfo) -> bool {
    account.capabilities.verification
        && matches!(account.state, AccountState::SignedIn | AccountState::Restoring)
        && !PUT_OFF.with_borrow(|p| p.contains(&account.id))
        && store.encryption(&account.id).as_ref().is_some_and(wants_verifying)
}

/// "Verify This iPhone" for each account whose device needs it; nothing otherwise. Verify opens
/// the emoji comparison with this account's other devices.
pub fn verify_device_notice(store: AppStore) -> impl IntoElement {
    let put_off = signal(0_u32);
    let verifying: Signal<Option<AccountId>> = signal(None);
    let accounts = computed(move || {
        let _ = put_off.get();
        store.accounts().iter().filter(|a| needs_notice(store, a)).map(|a| a.id.clone()).collect::<Vec<_>>()
    });
    let open = signal(false);
    effect(move || open.set(verifying.with(Option::is_some)));
    effect(move || {
        if !open.get() {
            untracked(|| verifying.set(None));
        }
    });
    let notices = dynamic(move || {
        let ids = accounts.get();
        untracked(move || {
            let several = store.has_several_accounts();
            let cards: Vec<AnyElement> = ids
                .into_iter()
                .filter_map(|id| store.account(&id))
                .map(|account| {
                    let id = account.id.clone();
                    let later = account.id.clone();
                    let message = if several {
                        format!("{}. Verify to read older messages here.", account.title)
                    } else {
                        "Verify to read older messages here.".to_owned()
                    };
                    let actions = view()
                        .flex_row()
                        .gap_2()
                        .child(
                            button()
                                .label("Verify\u{2026}")
                                .variant(ButtonVariant::Primary)
                                .control_size(Size::Small)
                                .on_press(move || verifying.set(Some(id.clone()))),
                        )
                        .child(
                            button().label("Not Now").variant(ButtonVariant::Plain).control_size(Size::Small).on_press(
                                move || {
                                    PUT_OFF.with_borrow_mut(|p| p.insert(later.clone()));
                                    put_off.update(|n| *n += 1);
                                },
                            ),
                        );
                    notice_banner(
                        Icon::ShieldWarning,
                        Role::Warning,
                        format!("Verify This {}", copy::device_kind()),
                        Some(message.into()),
                        Some(actions.into_element()),
                    )
                    .into_element()
                })
                .collect();
            view().children(cards).into_element()
        })
    });
    view().test_id("verify-device-notice").child(notices).child(sheet(open, "Verify", move || {
        let Some(account) = untracked(|| verifying.get()) else { return view().into_element() };
        verification_view(store, account, VerifyTarget::ThisDevice, Rc::new(move || open.set(false))).into_element()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_device_with_history_to_unlock_is_asked() {
        let status = |backup, verified| EncryptionStatus { backup, is_device_verified: verified };
        assert!(wants_verifying(&status(BackupStatus::NeedsKey, false)));
        assert!(wants_verifying(&status(BackupStatus::On, false)));
        assert!(!wants_verifying(&status(BackupStatus::Off, false)));
        assert!(!wants_verifying(&status(BackupStatus::Checking, false)));
        assert!(!wants_verifying(&status(BackupStatus::On, true)));
    }
}
