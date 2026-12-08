//! The store's calls for sign-in, encryption, verification and categories, and the app's own
//! preferences (kept with NSH's storage, applied to the core and the theme).

use std::sync::Arc;

use nsh_core::prelude::*;
use nsh_core::storage::Storage;
use tokio::sync::mpsc;
use xenia_core::{
    AccountId, AccountInfo, Category, ConversationRef, EncryptionIdentity, EncryptionStatus, IdentityTrust,
    OrganizeSettings, ServerInfo, Session, SuggestedCategory, Verification, VerificationListener, VerificationPeer,
    VerificationState, XeniaError,
};

use super::{ActionError, AppStore, Reply};

/// What the server behind a typed XMPP address answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmppCheck {
    /// It signs people in; `can_sign_up` when it also makes accounts.
    Ready {
        can_sign_up: bool,
    },
    /// The text names no domain yet.
    InvalidAddress,
    NotAServer,
    CertificateInvalid,
    Insecure,
    Unreachable,
}

impl XmppCheck {
    /// The core's answer, variant for variant.
    fn from_core(answer: xenia_core::XmppServerCheck) -> Self {
        use xenia_core::XmppServerCheck as Core;
        match answer {
            Core::Ready { can_sign_up } => XmppCheck::Ready { can_sign_up },
            Core::InvalidAddress => XmppCheck::InvalidAddress,
            Core::NotAServer => XmppCheck::NotAServer,
            Core::CertificateInvalid => XmppCheck::CertificateInvalid,
            Core::Insecure => XmppCheck::Insecure,
            Core::Unreachable => XmppCheck::Unreachable,
        }
    }
}

/// Who a verification is with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyTarget {
    /// My other devices, any of which may answer.
    ThisDevice,
    /// One of my other sessions.
    Session(String),
    /// A request someone sent.
    Incoming(VerificationPeer),
    /// Someone else, by their user ID, through our chat.
    Person(String),
}

/// One verification in progress: its state as the core reports it, and the handle to answer.
#[derive(Clone, Copy)]
pub struct Verifying {
    pub account: Stored<AccountId>,
    state: Signal<Option<VerificationState>>,
    failed: Signal<Option<ActionError>>,
    handle: Stored<Option<Arc<Verification>>>,
    store: AppStore,
    /// The owner it started under: an answer's button is replaced as the state moves.
    owner: Owner,
}

struct Forward(mpsc::UnboundedSender<VerificationState>);

impl VerificationListener for Forward {
    fn on_state(&self, state: VerificationState) {
        let _ = self.0.send(state);
    }
}

impl Verifying {
    /// Where it stands; `None` until the core first reports.
    pub fn state(&self) -> Option<VerificationState> {
        self.state.get()
    }

    /// Why it couldn't start.
    pub fn failed(&self) -> Option<ActionError> {
        self.failed.get()
    }

    /// Whether it ended, either way.
    pub fn is_finished(&self) -> bool {
        matches!(self.state.get(), Some(VerificationState::Done | VerificationState::Ended { .. }))
            || self.failed.get().is_some()
    }

    fn act<F, Fut>(&self, work: F)
    where
        F: FnOnce(Arc<Verification>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), XeniaError>> + Send + 'static,
    {
        let Some(handle) = self.handle.with(|h| h.clone()) else { return };
        let failed = self.failed;
        let reply = self.store.call(move |_| async move { work(handle).await });
        super::spawn_in(self.owner, async move {
            if let Err(error) = reply.await {
                failed.set(Some(error));
            }
        });
    }

    pub fn accept(&self) {
        self.state.set(Some(VerificationState::Starting));
        self.act(|v| async move { v.accept().await });
    }

    /// The emoji match.
    pub fn confirm(&self) {
        self.state.set(Some(VerificationState::Confirmed));
        self.act(|v| async move { v.confirm().await });
    }

    pub fn mismatch(&self) {
        self.act(|v| async move { v.mismatch().await });
    }

    /// Stops it, unless it already ended.
    pub fn cancel(&self) {
        if self.is_finished_untracked() {
            return;
        }
        self.act(|v| async move {
            v.cancel().await;
            Ok(())
        });
    }

    fn is_finished_untracked(&self) -> bool {
        untracked(|| self.is_finished())
    }
}

/// The app's own choices, kept on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preferences {
    pub send_read_receipts: bool,
    pub show_membership_changes: bool,
    /// Groups notify for every message (otherwise mentions only).
    pub rooms_notify_for_all: bool,
    pub appearance: AppearanceChoice,
    pub increase_contrast: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            send_read_receipts: true,
            show_membership_changes: true,
            rooms_notify_for_all: false,
            appearance: AppearanceChoice::System,
            increase_contrast: false,
        }
    }
}

/// Light, dark, or as the system is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppearanceChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceChoice {
    fn key(self) -> &'static str {
        match self {
            AppearanceChoice::System => "system",
            AppearanceChoice::Light => "light",
            AppearanceChoice::Dark => "dark",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [AppearanceChoice::System, AppearanceChoice::Light, AppearanceChoice::Dark]
            .into_iter()
            .find(|a| a.key() == text)
    }
}

const READ_RECEIPTS: &str = "xenia.read-receipts";
const MEMBERSHIP: &str = "xenia.membership-changes";
const ROOMS_NOTIFY: &str = "xenia.rooms-notify-all";
const APPEARANCE: &str = "xenia.appearance";
const CONTRAST: &str = "xenia.increase-contrast";

#[derive(Default)]
struct Restored(bool);

fn read_flag(key: &str, default: bool) -> bool {
    match Storage::get_item(key).as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => default,
    }
}

fn write(key: &str, value: &str) {
    if let Err(error) = Storage::set_item(key, value) {
        log::warn!("a preference wasn't saved: {error}");
    }
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

impl AppStore {
    // MARK: Sign-in

    /// Where a typed Matrix server points and how it signs people in.
    pub fn check_matrix_server(&self, address: String) -> Reply<ServerInfo> {
        self.call(move |m| async move { m.check_matrix_server(address).await })
    }

    /// Where a typed XMPP address points. Reads only public server records.
    pub fn check_xmpp_server(&self, address: String) -> Reply<XmppCheck> {
        self.request(move |m| async move { XmppCheck::from_core(m.check_xmpp_server(address).await) })
    }

    /// Makes an XMPP account from an invitation link and signs in.
    pub fn sign_up_with_link(&self, link: String, username: String, password: String) -> Reply<AccountInfo> {
        let appearance = self.appearance_for_new();
        self.call(move |m| async move { m.sign_up_with_link(link, username, password, appearance).await })
    }

    /// My contact link for `account`, to show as a QR code.
    pub fn contact_link(&self, account: AccountId) -> Reply<String> {
        self.call_for(account.clone(), move |m| async move { m.contact_link(account).await })
    }

    /// Adds someone (or opens a chat or group) from a scanned or pasted link.
    pub fn redeem_contact_link(&self, account: AccountId, link: String) -> Reply<ConversationRef> {
        self.call_for(account.clone(), move |m| async move { m.redeem_contact_link(account, link).await })
    }

    pub fn set_display_name(&self, account: AccountId, name: String) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move { m.set_display_name(account, name).await })
    }

    // MARK: Chat backup and devices (Matrix)

    pub fn encryption_status(&self, account: AccountId) -> Reply<EncryptionStatus> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.encryption_status().await })
    }

    /// Turns chat backup on; answers with the new recovery key to show once.
    pub fn enable_backup(&self, account: AccountId) -> Reply<String> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.enable_backup().await })
    }

    /// Unlocks older messages with the recovery key.
    pub fn recover(&self, account: AccountId, key: String) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.recover(key).await })
    }

    /// Replaces the recovery key; answers with the new one.
    pub fn reset_recovery_key(&self, account: AccountId) -> Reply<String> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.reset_recovery_key().await })
    }

    /// The account's signed-in devices, this one first.
    pub fn sessions(&self, account: AccountId) -> Reply<Vec<Session>> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.sessions().await })
    }

    /// Signs other devices out; some servers ask for the password.
    pub fn sign_out_sessions(&self, account: AccountId, devices: Vec<String>, password: Option<String>) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move {
            matrix(&m, account)?.sign_out_sessions(devices, password).await
        })
    }

    /// Starts verifying; the returned handle follows it and answers.
    pub fn start_verification(&self, account: AccountId, target: VerifyTarget) -> Verifying {
        let verifying = Verifying {
            account: stored(account.clone()),
            state: signal(None),
            failed: signal(None),
            handle: stored(None),
            store: *self,
            owner: Owner::current(),
        };
        let (sender, mut states) = mpsc::unbounded_channel();
        let listener: Arc<dyn VerificationListener> = Arc::new(Forward(sender));
        let reply = self.call_for(account.clone(), move |m| async move {
            let matrix = matrix(&m, account)?;
            match target {
                VerifyTarget::ThisDevice => matrix.verify_this_device(listener).await,
                VerifyTarget::Session(device) => matrix.verify_session(device, listener).await,
                VerifyTarget::Incoming(peer) => {
                    matrix.incoming_verification(peer.user_id, peer.flow_id, listener).await
                }
                VerifyTarget::Person(user) => matrix.verify_person(user, listener).await,
            }
        });
        let state = verifying.state;
        let failed = verifying.failed;
        let handle = verifying.handle;
        spawn(async move {
            match reply.await {
                Ok(started) => {
                    handle.replace(Some(started));
                }
                Err(error) => failed.set(Some(error)),
            }
        });
        spawn(async move {
            while let Some(next) = states.recv().await {
                state.set(Some(next));
            }
        });
        verifying
    }

    // MARK: Devices in conversations (OMEMO and Matrix)

    pub fn encryption_identities(&self, conversation: ConversationRef) -> Reply<Vec<EncryptionIdentity>> {
        self.call_for(
            conversation.account_id.clone(),
            move |m| async move { m.encryption_identities(conversation).await },
        )
    }

    pub fn set_identity_trust(
        &self,
        account: AccountId,
        owner: String,
        device: String,
        trust: IdentityTrust,
    ) -> Reply<()> {
        self.call_for(
            account.clone(),
            move |m| async move { m.set_identity_trust(account, owner, device, trust).await },
        )
    }

    // MARK: Categories

    /// Work and Personal, until the person makes their own.
    pub fn suggested_categories(&self) -> Reply<Vec<SuggestedCategory>> {
        self.request(|m| async move { m.suggested_categories() })
    }

    /// Adds a category: shown at once with a placeholder ID the core's answer replaces.
    pub fn add_category(&self, name: String, color: u32, symbol: String) {
        let mut shown = self.organize_untracked();
        shown.categories.push(Category {
            id: format!("pending-{}", shown.categories.len()),
            name: name.clone(),
            color,
            symbol: symbol.clone(),
        });
        self.change_organize(shown, move |m| async move {
            Arc::clone(&m).add_category(name, color, symbol).await?;
            Ok(m.organize_settings())
        });
    }

    pub fn update_category(&self, category: Category) {
        let mut shown = self.organize_untracked();
        if let Some(slot) = shown.categories.iter_mut().find(|c| c.id == category.id) {
            *slot = category.clone();
        }
        self.change_organize(shown, move |m| async move { m.update_category(category).await });
    }

    pub fn remove_category(&self, id: String) {
        let mut shown = self.organize_untracked();
        shown.categories.retain(|c| c.id != id);
        self.change_organize(shown, move |m| async move { m.remove_category(id).await });
    }

    pub fn reorder_categories(&self, order: Vec<String>) {
        let mut shown = self.organize_untracked();
        shown.categories.sort_by_key(|c| order.iter().position(|id| *id == c.id).unwrap_or(usize::MAX));
        self.change_organize(shown, move |m| async move { m.reorder_categories(order).await });
    }

    fn organize_untracked(&self) -> OrganizeSettings {
        untracked(|| self.organize())
    }

    // MARK: Preferences

    /// The app's own choices (reading subscribes).
    pub fn preferences(&self) -> Preferences {
        global::<Preferences>().get()
    }

    /// Reads the saved preferences and applies them to the core and the theme. Once per app;
    /// call from the root.
    pub fn restore_preferences(&self) {
        let restored = global::<Restored>();
        if restored.with_untracked(|r| r.0) {
            return;
        }
        restored.set(Restored(true));
        let defaults = Preferences::default();
        let saved = Preferences {
            send_read_receipts: read_flag(READ_RECEIPTS, defaults.send_read_receipts),
            show_membership_changes: read_flag(MEMBERSHIP, defaults.show_membership_changes),
            rooms_notify_for_all: read_flag(ROOMS_NOTIFY, defaults.rooms_notify_for_all),
            appearance: Storage::get_item(APPEARANCE)
                .and_then(|a| AppearanceChoice::parse(&a))
                .unwrap_or(defaults.appearance),
            increase_contrast: read_flag(CONTRAST, defaults.increase_contrast),
        };
        global::<Preferences>().set(saved);
        if !saved.send_read_receipts {
            self.set_send_read_receipts(false);
        }
        if !saved.show_membership_changes {
            self.set_show_membership_changes(false);
        }
        if saved.rooms_notify_for_all {
            self.set_rooms_notify_for_all(true);
        }
        apply_appearance(saved.appearance);
        if saved.increase_contrast {
            crate::theme::set_contrast(true);
        }
    }

    pub fn set_read_receipts_preference(&self, on: bool) {
        global::<Preferences>().update(|p| p.send_read_receipts = on);
        write(READ_RECEIPTS, flag(on));
        self.set_send_read_receipts(on);
    }

    pub fn set_membership_preference(&self, on: bool) {
        global::<Preferences>().update(|p| p.show_membership_changes = on);
        write(MEMBERSHIP, flag(on));
        self.set_show_membership_changes(on);
    }

    pub fn set_rooms_notify_preference(&self, all: bool) {
        global::<Preferences>().update(|p| p.rooms_notify_for_all = all);
        write(ROOMS_NOTIFY, flag(all));
        self.set_rooms_notify_for_all(all);
    }

    pub fn set_appearance_preference(&self, appearance: AppearanceChoice) {
        global::<Preferences>().update(|p| p.appearance = appearance);
        write(APPEARANCE, appearance.key());
        apply_appearance(appearance);
    }

    pub fn set_contrast_preference(&self, on: bool) {
        global::<Preferences>().update(|p| p.increase_contrast = on);
        write(CONTRAST, flag(on));
        crate::theme::set_contrast(on);
    }
}

fn apply_appearance(appearance: AppearanceChoice) {
    use nsh_core::platform::Appearance;
    nsh_core::element::set_color_scheme(match appearance {
        AppearanceChoice::System => Appearance::System,
        AppearanceChoice::Light => Appearance::Light,
        AppearanceChoice::Dark => Appearance::Dark,
    });
}

fn matrix(
    messenger: &Arc<xenia_core::Messenger>,
    account: AccountId,
) -> Result<Arc<xenia_core::MatrixAccount>, XeniaError> {
    messenger.matrix(account).ok_or(XeniaError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    use xenia_core::XmppServerCheck as Mirror;

    #[test]
    fn reads_every_xmpp_check() {
        assert_eq!(XmppCheck::from_core(Mirror::Ready { can_sign_up: true }), XmppCheck::Ready { can_sign_up: true });
        assert_eq!(XmppCheck::from_core(Mirror::Ready { can_sign_up: false }), XmppCheck::Ready { can_sign_up: false });
        assert_eq!(XmppCheck::from_core(Mirror::NotAServer), XmppCheck::NotAServer);
        assert_eq!(XmppCheck::from_core(Mirror::CertificateInvalid), XmppCheck::CertificateInvalid);
        assert_eq!(XmppCheck::from_core(Mirror::Insecure), XmppCheck::Insecure);
        assert_eq!(XmppCheck::from_core(Mirror::InvalidAddress), XmppCheck::InvalidAddress);
        assert_eq!(XmppCheck::from_core(Mirror::Unreachable), XmppCheck::Unreachable);
    }
}
