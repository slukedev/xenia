//! Links that open Xenia: `matrix:` and `xmpp:` from other apps (nsh.json `schemes`), and
//! `https://matrix.to/#/…` and both schemes from messages ([`open_link`]).
//!
//! A link comes from anyone, so it is checked strictly and only ever opens what is already here
//! or asks first: a person opens your chat with them, a room or group you are in opens, and
//! anything that would start, join or add something new asks. With several accounts that could
//! answer, the one already there answers; otherwise Xenia asks which. As in the Apple app.

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use xenia_core::{
    AccountId, AccountInfo, AccountState, ConversationRef, MatrixAccount, MatrixLink, Messenger, Network, XeniaError,
    parse_matrix_link,
};
use xenia_xmpp::{XmppUri, parse_uri};

use super::requests::{self, Request};
use crate::engine::{AppStore, Phase};
use crate::ui::{ButtonVariant, button, dialog_action, dialog_card};

/// The longest link looked at, as the core's XMPP parser and NSH's own limit for scheme links.
pub const MAX_LINK: usize = 2048;

/// The only web address that opens in Xenia: Matrix's link service, by its fragment.
const MATRIX_TO: &str = "https://matrix.to/#/";

/// A link Xenia opens itself.
#[derive(Debug, Clone, PartialEq)]
pub enum AppLink {
    Matrix(MatrixLink),
    Xmpp { raw: String, uri: XmppUri },
}

/// The link in `raw`, if it is one Xenia opens: a bounded, single token with no controls, of
/// the `matrix:` or `xmpp:` scheme, or a matrix.to link with nothing before its fragment.
pub fn parse(raw: &str) -> Option<AppLink> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_LINK || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("xmpp:") {
        return match parse_uri(raw).ok()? {
            // An https invite page never comes as an `xmpp:` link.
            XmppUri::InvitePage { .. } => None,
            uri => Some(AppLink::Xmpp { raw: raw.to_owned(), uri }),
        };
    }
    if lower.starts_with("matrix:") || lower.starts_with(MATRIX_TO) {
        return parse_matrix_link(raw.to_owned()).map(AppLink::Matrix);
    }
    None
}

/// Opens `url` in Xenia if it is a Matrix or XMPP link; `false` for anything else, which the
/// caller hands to the system.
pub fn open_link(url: &str) -> bool {
    let Some(link) = parse(url) else { return false };
    global::<PendingLink>().set(PendingLink(Some(link)));
    true
}

#[derive(Default)]
struct PendingLink(Option<AppLink>);

// MARK: Deciding

/// Which account answers a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountChoice {
    /// No account can.
    None,
    One(AccountId),
    /// Ask among these.
    Ask(Vec<AccountId>),
}

/// The account for a link among `candidates`: the only one, the one already there, or a
/// question.
pub fn choose_account(candidates: Vec<AccountId>, already_there: Option<AccountId>) -> AccountChoice {
    match (candidates.len(), already_there) {
        (0, _) => AccountChoice::None,
        (1, _) => AccountChoice::One(candidates[0].clone()),
        (_, Some(account)) if candidates.contains(&account) => AccountChoice::One(account),
        _ => AccountChoice::Ask(candidates),
    }
}

fn matrix_accounts(accounts: &[AccountInfo]) -> Vec<AccountInfo> {
    accounts.iter().filter(|a| a.state == AccountState::SignedIn && a.capabilities.matrix_links).cloned().collect()
}

fn xmpp_accounts(accounts: &[AccountInfo]) -> Vec<AccountInfo> {
    accounts.iter().filter(|a| a.state == AccountState::SignedIn && a.network == Network::Xmpp).cloned().collect()
}

/// What an XMPP link does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmppRoute {
    /// Create Account, filled in.
    CreateAccount {
        server: String,
        invitation: Option<String>,
    },
    AddContact {
        link: String,
        address: String,
        name: Option<String>,
    },
    OpenChat {
        address: String,
        body: Option<String>,
    },
    JoinGroup {
        address: String,
    },
    /// A person or a group: the person chooses.
    OpenAddress {
        address: String,
    },
    /// It needs an XMPP account and can't make one.
    NeedsAccount,
}

/// The Apple app's routing: invitations make accounts, everything else needs one.
pub fn xmpp_route(uri: &XmppUri, raw: &str, has_account: bool) -> XmppRoute {
    let needs = |route: XmppRoute| if has_account { route } else { XmppRoute::NeedsAccount };
    match uri {
        XmppUri::Register { domain, preauth, .. } => XmppRoute::CreateAccount {
            server: domain.to_string(),
            invitation: preauth.is_some().then(|| raw.to_owned()),
        },
        XmppUri::InvitePage { host, .. } => {
            XmppRoute::CreateAccount { server: host.clone(), invitation: Some(raw.to_owned()) }
        }
        XmppUri::Roster { jid, name, preauth, ibr } => {
            if has_account {
                XmppRoute::AddContact {
                    link: raw.to_owned(),
                    address: jid.to_string(),
                    name: name.as_deref().and_then(clean_name),
                }
            } else if *ibr && preauth.is_some() {
                XmppRoute::CreateAccount { server: jid.domain().to_string(), invitation: Some(raw.to_owned()) }
            } else {
                XmppRoute::NeedsAccount
            }
        }
        XmppUri::Message { jid, body } => {
            needs(XmppRoute::OpenChat { address: jid.to_string(), body: body.as_deref().and_then(clean_body) })
        }
        XmppUri::Join { room, .. } => needs(XmppRoute::JoinGroup { address: room.to_string() }),
        XmppUri::Address { jid } => needs(XmppRoute::OpenAddress { address: jid.to_string() }),
    }
}

/// A name from a link, shown in a question: one line, not too long, never empty.
fn clean_name(name: &str) -> Option<String> {
    let line = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    Some(if line.chars().count() > 64 { format!("{}…", line.chars().take(64).collect::<String>()) } else { line })
}

/// A draft from a link goes into the composer, never out on its own.
fn clean_body(body: &str) -> Option<String> {
    let trimmed = body.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(2000).collect())
}

// MARK: Questions

#[derive(Clone)]
struct Choice {
    label: String,
    variant: ButtonVariant,
    run: Rc<dyn Fn()>,
}

/// A question before a link does anything, or why it can't.
#[derive(Clone)]
struct Prompt {
    title: String,
    message: Option<String>,
    choices: Vec<Choice>,
    /// The choices are accounts, one per line.
    stacked: bool,
}

#[derive(Default, Clone)]
struct Asking(Option<Prompt>);

/// When the question on screen appeared.
#[derive(Default, Clone)]
struct AskedAt(Option<Instant>);

/// How long after a question appears another link is ignored, so a burst of links can't swap
/// the question under a press.
const SETTLE_INCOMING: Duration = Duration::from_secs(1);

/// How long a question's main button waits after its words change, so a press meant for what
/// was there doesn't answer what replaced it.
const ARM_PRIMARY: Duration = Duration::from_millis(500);

thread_local! {
    /// The newest link taken; work for an older one asks nothing.
    static LATEST: Cell<u64> = const { Cell::new(0) };
    /// The link whose work is running now, if any.
    static OPENING: Cell<Option<u64>> = const { Cell::new(None) };
}

fn next_generation() -> u64 {
    LATEST.with(|latest| {
        latest.set(latest.get() + 1);
        latest.get()
    })
}

/// Whether the work running now is for a link a newer one replaced.
fn is_stale() -> bool {
    OPENING.with(Cell::get).is_some_and(|generation| generation != LATEST.with(Cell::get))
}

fn within<T>(generation: u64, work: impl FnOnce() -> T) -> T {
    let before = OPENING.with(|opening| opening.replace(Some(generation)));
    let out = work();
    OPENING.with(|opening| opening.set(before));
    out
}

/// A link's awaited work, run as that link's: a question it asks after a newer link came is
/// dropped.
struct ForLink<F> {
    generation: u64,
    work: Pin<Box<F>>,
}

impl<F: Future<Output = ()>> Future for ForLink<F> {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        within(this.generation, || this.work.as_mut().poll(cx))
    }
}

fn ask(prompt: Prompt) {
    if is_stale() {
        log::info!("a newer link came first; its question stays");
        return;
    }
    global::<AskedAt>().set(AskedAt(Some(Instant::now())));
    global::<Asking>().set(Asking(Some(prompt)));
}

/// Whether a question appeared too recently for another link to replace it.
fn just_asked() -> bool {
    global::<Asking>().with_untracked(|a| a.0.is_some())
        && global::<AskedAt>().with_untracked(|at| at.0.is_some_and(|at| at.elapsed() < SETTLE_INCOMING))
}

fn dismiss() {
    global::<Asking>().set(Asking(None));
}

fn choice(label: impl Into<String>, variant: ButtonVariant, run: impl Fn() + 'static) -> Choice {
    let run: Rc<dyn Fn()> = Rc::new(run);
    Choice { label: label.into(), variant, run }
}

fn cannot_open(message: impl Into<String>) {
    ask(Prompt {
        title: "Couldn’t Open the Link".into(),
        message: Some(message.into()),
        choices: vec![choice("OK", ButtonVariant::Primary, dismiss)],
        stacked: false,
    });
}

/// The questions links ask, over the window. The root mounts it once, beside the shell.
pub fn prompts() -> impl IntoElement {
    let asking = global::<Asking>();
    dynamic(move || {
        let Some(prompt) = asking.with(|a| a.0.clone()) else {
            return view().into_element();
        };
        // Main buttons wait a moment after the words change.
        let armed = signal(false);
        spawn(async move {
            timer(ARM_PRIMARY).await;
            armed.set(true);
        });
        let action = move |c: &Choice| {
            let run = c.run.clone();
            if matches!(c.variant, ButtonVariant::Primary | ButtonVariant::Destructive) {
                button()
                    .label(SharedString::from(c.label.clone()))
                    .variant(c.variant)
                    .disabled(move || !armed.get())
                    .on_press(move || run())
                    .into_element()
            } else {
                dialog_action(c.label.clone(), c.variant, move || run())
            }
        };
        let body = view()
            .gap_3()
            .children(prompt.message.clone().map(|m| text(m).select_text().into_element()))
            .children(if prompt.stacked {
                prompt.choices.iter().filter(|c| c.variant != ButtonVariant::Plain).map(action).collect()
            } else {
                Vec::new()
            });
        let actions = prompt
            .choices
            .iter()
            .filter(|c| !prompt.stacked || c.variant == ButtonVariant::Plain)
            .map(action)
            .collect();
        dialog_card(prompt.title, body, actions, dismiss).into_element()
    })
}

// MARK: Opening

/// Routes links for `store` once its accounts are known, for as long as the current owner lives.
pub(crate) fn start(store: AppStore) {
    spawn(async move {
        loop {
            let url = next_url_scheme_open().await;
            if just_asked() {
                log::info!("a link came just after a question appeared; ignored");
                continue;
            }
            if !open_link(&url) {
                log::info!("a link of another kind was refused");
                cannot_open("Xenia can’t open this link. Check it and try again.");
            }
        }
    });
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("XENIA_OPEN_LINK") {
        open_link(&url);
    }
    let pending = global::<PendingLink>();
    effect(move || {
        let ready = matches!(store.phase(), Phase::Ready | Phase::Welcome);
        if !ready || pending.with(|p| p.0.is_none()) {
            return;
        }
        let Some(link) = untracked(|| pending.with(|p| p.0.clone())) else { return };
        untracked(|| {
            pending.set(PendingLink(None));
            if just_asked() {
                log::info!("a link came just after a question appeared; ignored");
                return;
            }
            dismiss();
            let generation = next_generation();
            within(generation, || match link {
                AppLink::Matrix(link) => {
                    super::run_task(ForLink { generation, work: Box::pin(open_matrix(store, link)) });
                }
                AppLink::Xmpp { raw, uri } => open_xmpp(store, &raw, &uri),
            });
        });
    });
}

fn matrix_of(messenger: &Messenger, account: AccountId) -> Result<Arc<MatrixAccount>, XeniaError> {
    messenger.matrix(account).ok_or(XeniaError::Unsupported)
}

fn show(conversation: ConversationRef, event_id: Option<String>) {
    requests::send(Request::Open { conversation, event_id });
}

async fn open_matrix(store: AppStore, link: MatrixLink) {
    let accounts = matrix_accounts(&untracked(|| store.accounts()));
    if accounts.is_empty() {
        cannot_open("Add a Matrix account to open Matrix links.");
        return;
    }
    let ids: Vec<AccountId> = accounts.iter().map(|a| a.id.clone()).collect();
    let already = if ids.len() > 1 { account_already_in(store, &link, &ids).await } else { None };
    match choose_account(ids, already) {
        AccountChoice::None => {}
        AccountChoice::One(account) => open_matrix_in(store, link, account).await,
        AccountChoice::Ask(_) => {
            let choices = accounts
                .iter()
                .map(|account| {
                    let id = account.id.clone();
                    let link = link.clone();
                    choice(account.title.clone(), ButtonVariant::Secondary, move || {
                        dismiss();
                        super::run_task(open_matrix_in(store, link.clone(), id.clone()));
                    })
                })
                .chain([choice("Cancel", ButtonVariant::Plain, dismiss)])
                .collect();
            ask(Prompt { title: "Choose Account".into(), message: None, choices, stacked: true });
        }
    }
}

/// The one account among `accounts` already in the link's chat or room.
async fn account_already_in(store: AppStore, link: &MatrixLink, accounts: &[AccountId]) -> Option<AccountId> {
    let mut found = Vec::new();
    match link {
        MatrixLink::User { user_id } => {
            let directory = untracked(|| store.directory());
            for summary in directory.by_ref.values() {
                if accounts.contains(&summary.account_id)
                    && !summary.is_invite
                    && summary.dm_user_id.as_deref() == Some(user_id.as_str())
                    && !found.contains(&summary.account_id)
                {
                    found.push(summary.account_id.clone());
                }
            }
        }
        MatrixLink::Room { address, .. } | MatrixLink::Message { address, .. } => {
            for account in accounts {
                if let Ok(Some(_)) = joined_room(store, account.clone(), address.clone()).await {
                    found.push(account.clone());
                }
            }
        }
    }
    (found.len() == 1).then(|| found.remove(0))
}

async fn joined_room(
    store: AppStore,
    account: AccountId,
    address: String,
) -> Result<Option<String>, crate::engine::ActionError> {
    let id = account.clone();
    store.call_for(account, move |m| async move { matrix_of(&m, id)?.joined_room(address).await }).await
}

async fn open_matrix_in(store: AppStore, link: MatrixLink, account: AccountId) {
    match link {
        MatrixLink::User { user_id } => {
            let me = untracked(|| store.account(&account)).and_then(|a| a.address);
            if me.as_deref() == Some(user_id.as_str()) {
                return;
            }
            let directory = untracked(|| store.directory());
            let existing = directory
                .by_ref
                .values()
                .find(|s| s.account_id == account && !s.is_invite && s.dm_user_id.as_deref() == Some(user_id.as_str()));
            if let Some(chat) = existing {
                show(ConversationRef { account_id: chat.account_id.clone(), id: chat.id.clone() }, None);
                return;
            }
            let (id, user) = (account.clone(), user_id.clone());
            let name = store
                .call_for(account.clone(), move |m| async move { m.profile(id, user).await })
                .await
                .map(|p| p.name())
                .unwrap_or_else(|_| user_id.clone());
            let message = if name == user_id {
                format!("Start a conversation with {user_id}.")
            } else {
                format!("Start a conversation with {name} ({user_id}).")
            };
            ask(Prompt {
                title: format!("Message {name}?"),
                message: Some(message),
                choices: vec![
                    choice("Cancel", ButtonVariant::Secondary, dismiss),
                    choice("Message", ButtonVariant::Primary, move || {
                        dismiss();
                        let (id, user) = (account.clone(), user_id.clone());
                        let reply = store
                            .call_for(account.clone(), move |m| async move { m.start_direct_chat(id, user).await });
                        super::run_task(async move {
                            match reply.await {
                                Ok(conversation) => show(conversation, None),
                                Err(error) => store.present(error),
                            }
                        });
                    }),
                ],
                stacked: false,
            });
        }
        MatrixLink::Room { address, via } => open_room(store, account, address, via, None).await,
        MatrixLink::Message { address, event_id, via } => open_room(store, account, address, via, Some(event_id)).await,
    }
}

async fn open_room(store: AppStore, account: AccountId, address: String, via: Vec<String>, event_id: Option<String>) {
    match joined_room(store, account.clone(), address.clone()).await {
        Ok(Some(room)) => show(ConversationRef { account_id: account, id: room }, event_id),
        Ok(None) => ask(Prompt {
            title: format!("Join {address}?"),
            message: Some("You’re not in this room yet. Once you join, people in it can see you’re there.".into()),
            choices: vec![
                choice("Cancel", ButtonVariant::Secondary, dismiss),
                choice("Join", ButtonVariant::Primary, move || {
                    dismiss();
                    let (id, address, via, event_id) =
                        (account.clone(), address.clone(), via.clone(), event_id.clone());
                    let reply = store.call_for(account.clone(), move |m| async move {
                        matrix_of(&m, id.clone())?.join_link(address, via).await
                    });
                    let account = account.clone();
                    super::run_task(async move {
                        match reply.await {
                            Ok(room) => show(ConversationRef { account_id: account, id: room }, event_id),
                            Err(error) => store.present(error),
                        }
                    });
                }),
            ],
            stacked: false,
        }),
        Err(error) => store.present(error),
    }
}

fn open_xmpp(store: AppStore, raw: &str, uri: &XmppUri) {
    let accounts = xmpp_accounts(&untracked(|| store.accounts()));
    match xmpp_route(uri, raw, !accounts.is_empty()) {
        XmppRoute::CreateAccount { server, invitation } => {
            requests::send(Request::CreateAccount { server, invitation });
        }
        XmppRoute::NeedsAccount => ask(Prompt {
            title: "No XMPP Account".into(),
            message: Some("Add an XMPP account to use this link.".into()),
            choices: vec![
                choice("Cancel", ButtonVariant::Secondary, dismiss),
                choice("Add Account", ButtonVariant::Primary, || {
                    dismiss();
                    requests::send(Request::AddAccount);
                }),
            ],
            stacked: false,
        }),
        route => {
            let ids: Vec<AccountId> = accounts.iter().map(|a| a.id.clone()).collect();
            let existing = match &route {
                XmppRoute::OpenChat { address, .. }
                | XmppRoute::JoinGroup { address }
                | XmppRoute::OpenAddress { address } => existing_conversation(store, address, &ids),
                _ => None,
            };
            if let Some(conversation) = existing {
                if let XmppRoute::OpenChat { body: Some(body), .. } = &route {
                    fill_draft(store, conversation.clone(), body.clone());
                }
                show(conversation, None);
                return;
            }
            match choose_account(ids, None) {
                AccountChoice::None => {}
                AccountChoice::One(account) => ask_xmpp(store, route, account),
                AccountChoice::Ask(_) => {
                    let choices = accounts
                        .iter()
                        .map(|account| {
                            let (id, route) = (account.id.clone(), route.clone());
                            choice(account.title.clone(), ButtonVariant::Secondary, move || {
                                ask_xmpp(store, route.clone(), id.clone())
                            })
                        })
                        .chain([choice("Cancel", ButtonVariant::Plain, dismiss)])
                        .collect();
                    ask(Prompt { title: "Choose Account".into(), message: None, choices, stacked: true });
                }
            }
        }
    }
}

fn existing_conversation(store: AppStore, address: &str, accounts: &[AccountId]) -> Option<ConversationRef> {
    let directory = untracked(|| store.directory());
    directory
        .by_ref
        .values()
        .find(|s| accounts.contains(&s.account_id) && !s.is_invite && s.id.eq_ignore_ascii_case(address))
        .map(|s| ConversationRef { account_id: s.account_id.clone(), id: s.id.clone() })
}

/// The question an XMPP link asks in `account`, and what its answer does.
fn ask_xmpp(store: AppStore, route: XmppRoute, account: AccountId) {
    let act = move |work: XmppWork| {
        let account = account.clone();
        move || {
            dismiss();
            run_xmpp(store, account.clone(), work.clone());
        }
    };
    let cancel = || choice("Cancel", ButtonVariant::Secondary, dismiss);
    let prompt = match route {
        XmppRoute::AddContact { link, address, name } => Prompt {
            title: format!("Add {}?", name.as_deref().unwrap_or(&address)),
            // The name is the code's own say: the address is who they really are.
            message: name.is_some().then(|| address.clone()),
            choices: vec![cancel(), choice("Add", ButtonVariant::Primary, act(XmppWork::Redeem(link)))],
            stacked: false,
        },
        XmppRoute::OpenChat { address, body } => Prompt {
            title: format!("Message {address}?"),
            message: None,
            choices: vec![cancel(), choice("Message", ButtonVariant::Primary, act(XmppWork::Chat(address, body)))],
            stacked: false,
        },
        XmppRoute::JoinGroup { address } => Prompt {
            title: format!("Join {address}?"),
            message: Some("Once you join, people in the group can see you’re there.".into()),
            choices: vec![cancel(), choice("Join", ButtonVariant::Primary, act(XmppWork::Join(address)))],
            stacked: false,
        },
        XmppRoute::OpenAddress { address } => Prompt {
            title: format!("Open {address}?"),
            message: None,
            choices: vec![
                cancel(),
                choice("Join Group", ButtonVariant::Secondary, act(XmppWork::Join(address.clone()))),
                choice("Message", ButtonVariant::Primary, act(XmppWork::Chat(address, None))),
            ],
            stacked: false,
        },
        XmppRoute::CreateAccount { .. } | XmppRoute::NeedsAccount => return,
    };
    ask(prompt);
}

#[derive(Debug, Clone)]
enum XmppWork {
    Redeem(String),
    Chat(String, Option<String>),
    Join(String),
}

fn run_xmpp(store: AppStore, account: AccountId, work: XmppWork) {
    let id = account.clone();
    let draft = match &work {
        XmppWork::Chat(_, body) => body.clone(),
        _ => None,
    };
    let reply = store.call_for(account, move |m| async move {
        match work {
            XmppWork::Redeem(link) => m.redeem_contact_link(id, link).await,
            XmppWork::Chat(address, _) => m.start_direct_chat(id, address).await,
            XmppWork::Join(address) => m.join(id, address).await,
        }
    });
    super::run_task(async move {
        match reply.await {
            Ok(conversation) => {
                if let Some(body) = draft {
                    fill_draft(store, conversation.clone(), body);
                }
                show(conversation, None);
            }
            Err(error) => store.present(error),
        }
    });
}

/// A link's message goes into the composer for the person to send, never over a draft they
/// already have.
fn fill_draft(store: AppStore, conversation: ConversationRef, body: String) {
    drop(store.request(move |m| async move {
        let draft = m.load_draft(conversation.clone(), None).await.unwrap_or_default();
        if draft.trim().is_empty() {
            m.save_draft(conversation, None, body).await;
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_for_an_older_link_asks_nothing() {
        let first = next_generation();
        let second = next_generation();
        assert!(within(first, is_stale), "a newer link replaced the first");
        assert!(!within(second, is_stale));
        assert!(!is_stale(), "what a person presses is never stale");
    }

    #[component]
    fn PromptHarness() -> impl IntoElement {
        crate::theme::install();
        view()
            .flex_1()
            .child(button().label(SharedString::from("Ask")).on_press(|| {
                ask(Prompt {
                    title: "Join #room?".into(),
                    message: None,
                    choices: vec![
                        choice("Cancel", ButtonVariant::Secondary, dismiss),
                        choice("Join", ButtonVariant::Primary, dismiss),
                    ],
                    stacked: false,
                })
            }))
            .child(prompts())
    }

    #[test]
    fn a_new_question_waits_before_its_main_button_answers() -> Result<(), String> {
        let config = nsh_engine::EngineConfig::new(nsh_engine::Root::of::<PromptHarness>());
        let mut app = nsh_testing::Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("role:button[Ask]")?;
        app.press("role:button[Ask]")?;
        app.wait_for("text:Join #room?")?;
        assert!(!app.screen().enabled("role:button[Join]")?, "Join waits a moment");
        assert!(app.screen().enabled("role:button[Cancel]")?);
        std::thread::sleep(ARM_PRIMARY + Duration::from_millis(200));
        app.wait_for("text:Join #room?")?;
        assert!(app.screen().enabled("role:button[Join]")?, "then Join answers");
        app.press("role:button[Join]")?;
        app.wait_for_gone("text:Join #room?", Duration::from_secs(2))?;
        Ok(())
    }

    fn account(n: u8) -> AccountId {
        serde_json::from_value(serde_json::json!(format!("6f9619ff-8b86-d011-b42d-00c04fc964f{n}")))
            .expect("an account id")
    }

    #[test]
    fn matrix_links_of_every_form_parse() {
        assert_eq!(
            parse("matrix:u/alice:example.org"),
            Some(AppLink::Matrix(MatrixLink::User { user_id: "@alice:example.org".into() }))
        );
        assert!(matches!(
            parse("https://matrix.to/#/#design:example.org?via=example.org"),
            Some(AppLink::Matrix(MatrixLink::Room { ref address, ref via })) if address == "#design:example.org" && via == &["example.org"]
        ));
        assert!(matches!(
            parse("  https://matrix.to/#/!room:example.org/$event  "),
            Some(AppLink::Matrix(MatrixLink::Message { .. }))
        ));
    }

    #[test]
    fn links_that_could_hide_where_they_go_are_refused() {
        for bad in [
            "",
            "https://example.org/#/@alice:example.org",
            "https://evil@matrix.to/#/@alice:example.org",
            "https://matrix.to.evil.org/#/@alice:example.org",
            "http://matrix.to/#/@alice:example.org",
            "matrix:u/alice:example.org\u{0}",
            "matrix:u/alice:example.org extra",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "xmpp:not an address",
            "xmpp:alice@example.org?unknown-action",
        ] {
            assert_eq!(parse(bad), None, "{bad:?} should be refused");
        }
        assert_eq!(parse(&format!("matrix:u/{}:example.org", "a".repeat(MAX_LINK))), None);
    }

    #[test]
    fn xmpp_links_parse_with_their_action() {
        assert!(matches!(
            parse("xmpp:alice@example.org?message"),
            Some(AppLink::Xmpp { uri: XmppUri::Message { .. }, .. })
        ));
        assert!(matches!(
            parse("xmpp:room@muc.example.org?join"),
            Some(AppLink::Xmpp { uri: XmppUri::Join { .. }, .. })
        ));
        assert!(matches!(parse("XMPP:alice@example.org"), Some(AppLink::Xmpp { uri: XmppUri::Address { .. }, .. })));
    }

    fn route(link: &str, has_account: bool) -> XmppRoute {
        let Some(AppLink::Xmpp { raw, uri }) = parse(link) else { panic!("{link} parses") };
        xmpp_route(&uri, &raw, has_account)
    }

    #[test]
    fn xmpp_links_need_an_account_unless_they_make_one() {
        assert_eq!(route("xmpp:alice@example.org?message", false), XmppRoute::NeedsAccount);
        assert_eq!(route("xmpp:room@muc.example.org?join", false), XmppRoute::NeedsAccount);
        assert_eq!(
            route("xmpp:alice@example.org?message;body=Hi%20there", true),
            XmppRoute::OpenChat { address: "alice@example.org".into(), body: Some("Hi there".into()) }
        );
        assert_eq!(
            route("xmpp:room@muc.example.org?join", true),
            XmppRoute::JoinGroup { address: "room@muc.example.org".into() }
        );
        assert_eq!(
            route("xmpp:alice@example.org", true),
            XmppRoute::OpenAddress { address: "alice@example.org".into() }
        );
    }

    #[test]
    fn an_invitation_opens_create_account_filled_in() {
        let link = "xmpp:example.org?register;preauth=abcdefghijklmnopqrstuvwx";
        assert_eq!(
            route(link, false),
            XmppRoute::CreateAccount { server: "example.org".into(), invitation: Some(link.into()) }
        );
        let contact = "xmpp:alice@example.org?roster;preauth=abcdefghijklmnopqrstuvwx;ibr=y";
        assert!(
            matches!(route(contact, false), XmppRoute::CreateAccount { ref server, .. } if server == "example.org")
        );
        assert!(
            matches!(route(contact, true), XmppRoute::AddContact { ref address, .. } if address == "alice@example.org")
        );
    }

    #[test]
    fn the_account_already_there_answers_otherwise_the_person_chooses() {
        assert_eq!(choose_account(vec![], None), AccountChoice::None);
        assert_eq!(choose_account(vec![account(1)], None), AccountChoice::One(account(1)));
        assert_eq!(choose_account(vec![account(1), account(2)], Some(account(2))), AccountChoice::One(account(2)));
        assert_eq!(
            choose_account(vec![account(1), account(2)], Some(account(3))),
            AccountChoice::Ask(vec![account(1), account(2)])
        );
        assert_eq!(
            choose_account(vec![account(1), account(2)], None),
            AccountChoice::Ask(vec![account(1), account(2)])
        );
    }

    #[test]
    fn names_and_drafts_from_links_are_tidied() {
        assert_eq!(clean_name("  Maya \n Lin "), Some("Maya Lin".into()));
        assert_eq!(clean_name(" \n "), None);
        assert_eq!(clean_name(&"x".repeat(100)).map(|n| n.chars().count()), Some(65));
        assert_eq!(clean_body("   "), None);
        assert_eq!(clean_body(&"y".repeat(5000)).map(|b| b.len()), Some(2000));
    }
}
