//! Signing in: the Matrix and XMPP forms, signing in again, and the server line that checks the
//! server while you type (debounced, on the engine's thread) and names who gets the password.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use xenia_core::{AccountCredentials, AccountId, AccountInfo, Network, ServerInfo, XeniaError};

use super::copy;
use crate::engine::{ActionError, AppStore, XmppCheck, app_store};
use crate::theme::{Role, TextRole, Typeset, cased, metrics, platform, tone};
use crate::ui::{ButtonVariant, FieldContent, Icon, IconSize, Size, button, icon, spinner, status_line, text_field};

const MATRIX_DEBOUNCE: Duration = Duration::from_millis(450);
const XMPP_DEBOUNCE: Duration = Duration::from_millis(400);
/// The longest server, address or username the forms send to the core.
const MAX_INPUT: usize = 255;

// MARK: Rules

/// A Matrix username as typed: "luke", "@luke" or "@luke:example.org". Returns the name and the
/// server it names, if any.
pub fn matrix_username(typed: &str) -> (String, Option<String>) {
    let typed = typed.trim();
    let bare = typed.strip_prefix('@').unwrap_or(typed);
    match bare.split_once(':') {
        Some((name, server)) if typed.starts_with('@') && !server.is_empty() => {
            (name.to_owned(), Some(server.to_owned()))
        }
        _ => (bare.to_owned(), None),
    }
}

/// A server as typed, if it may be sent to the core: a host (with a port), or an https address.
/// Plain http only reaches this machine, for local test servers.
pub fn valid_server(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > MAX_INPUT || typed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let host_part = match typed.split_once("://") {
        Some(("https", rest)) => rest,
        Some(("http", rest)) if is_loopback(host_of(rest)) => rest,
        Some(_) => return None,
        None => typed,
    };
    let host = host_of(host_part);
    let host_ok = !host.is_empty()
        && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':'))
        && !host.starts_with('.')
        && !host.starts_with('-');
    host_ok.then(|| typed.trim_end_matches('/').to_owned())
}

fn host_of(rest: &str) -> &str {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.starts_with('[') {
        return authority.split_inclusive(']').next().unwrap_or(authority);
    }
    authority
        .rsplit_once(':')
        .map_or(authority, |(host, port)| if port.chars().all(|c| c.is_ascii_digit()) { host } else { authority })
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// A server address as people read it: no scheme, no trailing slash.
pub fn display_server(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.trim_end_matches('/').to_owned()
}

/// The domain of a typed XMPP address ("luke@example.org", "xmpp:luke@example.org").
pub fn xmpp_domain(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let typed = typed.strip_prefix("xmpp:").unwrap_or(typed);
    let after = typed.rsplit_once('@').map_or(typed, |(_, domain)| domain);
    let domain = after.split('/').next()?.trim_end_matches('.');
    let ok = !domain.is_empty()
        && domain.len() <= MAX_INPUT
        && domain.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))
        && (domain.contains('.') || domain == "localhost");
    ok.then(|| domain.to_lowercase())
}

/// A whole XMPP address: a name and a domain.
pub fn valid_xmpp_address(typed: &str) -> bool {
    let typed = typed.trim();
    let Some((name, _)) = typed.strip_prefix("xmpp:").unwrap_or(typed).rsplit_once('@') else { return false };
    !name.is_empty() && !name.chars().any(char::is_whitespace) && xmpp_domain(typed).is_some()
}

// MARK: The server line

/// What the line under a form says about the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLine {
    Idle,
    Checking,
    /// Ready: the host the password goes to.
    Ready(SharedString),
    /// Something's wrong; `blocks` when signing in there can't work.
    Problem {
        message: SharedString,
        blocks: bool,
    },
}

impl ServerLine {
    /// Signing in waits for this: the server checked for what's typed now, and either named as
    /// the host the password goes to, or not answering (the core then says why it can't).
    fn is_ready(&self) -> bool {
        matches!(self, ServerLine::Ready(_) | ServerLine::Problem { blocks: false, .. })
    }
}

fn matrix_line(answer: Result<ServerInfo, ActionError>) -> ServerLine {
    match answer {
        Ok(info) if !info.supports_password => ServerLine::Problem {
            message: copy::core_error(&XeniaError::PasswordLoginUnsupported).into(),
            blocks: true,
        },
        Ok(info) if !info.supports_sliding_sync => {
            ServerLine::Problem { message: copy::core_error(&XeniaError::SlidingSyncUnsupported).into(), blocks: true }
        }
        Ok(info) => ServerLine::Ready(display_server(&info.homeserver_url).into()),
        Err(error) => {
            let blocks = !matches!(error, ActionError::Core(XeniaError::ServerUnreachable));
            ServerLine::Problem { message: copy::error(&error).into(), blocks }
        }
    }
}

fn xmpp_line(check: XmppCheck, domain: &str) -> ServerLine {
    match copy::xmpp_problem(check, domain) {
        None if check == XmppCheck::InvalidAddress => ServerLine::Idle,
        None => ServerLine::Ready(domain.to_owned().into()),
        Some(message) => ServerLine::Problem { message: message.into(), blocks: check != XmppCheck::Unreachable },
    }
}

/// Checks the server a moment after typing stops; a newer edit drops an older check.
#[derive(Clone, Copy)]
struct ServerCheck {
    line: Signal<ServerLine>,
    pending: Stored<Option<Spawned<()>>>,
}

impl ServerCheck {
    fn new() -> Self {
        Self { line: signal(ServerLine::Idle), pending: stored(None) }
    }

    fn stop(&self) {
        if let Some(task) = self.pending.replace(None) {
            task.cancel();
        }
    }

    fn matrix(&self, store: AppStore, server: String) {
        self.stop();
        let Some(server) = valid_server(&server) else {
            self.line.set(ServerLine::Idle);
            return;
        };
        // Checking from the first keystroke: a password never goes to a host not yet checked.
        let line = self.line;
        line.set(ServerLine::Checking);
        self.pending.replace(Some(spawn(async move {
            timer(MATRIX_DEBOUNCE).await;
            line.set(matrix_line(store.check_matrix_server(server).await));
        })));
    }

    fn xmpp(&self, store: AppStore, address: String) {
        self.stop();
        let Some(domain) = xmpp_domain(&address) else {
            self.line.set(ServerLine::Idle);
            return;
        };
        // Checking from the first keystroke: a password never goes to a host not yet checked.
        let line = self.line;
        line.set(ServerLine::Checking);
        self.pending.replace(Some(spawn(async move {
            timer(XMPP_DEBOUNCE).await;
            let check = store.check_xmpp_server(domain.clone()).await.unwrap_or(XmppCheck::Unreachable);
            line.set(xmpp_line(check, &domain));
        })));
    }
}

fn server_line(line: Signal<ServerLine>) -> impl IntoElement {
    dynamic(move || match line.get() {
        ServerLine::Idle => view().into_element(),
        ServerLine::Checking => view()
            .flex_row()
            .items_center()
            .gap_2()
            .text_color(tone(Role::MutedForeground))
            .child(spinner(IconSize::Inline))
            .child(text(cased("Checking…")).typeset(TextRole::Footnote))
            .into_element(),
        ServerLine::Ready(host) => view()
            .flex_row()
            .items_center()
            .gap_2()
            .label(format!("Signs in at {host}"))
            .child(view().text_color(tone(Role::Success)).child(icon(Icon::Lock, IconSize::Inline)))
            .child(
                text(host)
                    .typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD)
                    .text_color(tone(Role::Foreground))
                    .selectable(true)
                    .flex_1(),
            )
            .child(view().text_color(tone(Role::Success)).child(icon(Icon::CheckCircle, IconSize::Inline)))
            .into_element(),
        ServerLine::Problem { message, blocks } => {
            status_line(Icon::Warning, if blocks { Role::Destructive } else { Role::Warning }, move || message.clone())
                .into_element()
        }
    })
}

// MARK: Shared pieces

/// The form's column: centered, as wide as reads well, padded to the dialect's margin.
pub(super) fn form_column(children: Vec<AnyElement>) -> impl IntoElement {
    let margin = untracked(metrics).margin;
    scroll().flex_1().bg(tone(Role::Background)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(
        view().w_full().max_w(px(440.0)).self_center().gap_4().px(px(margin)).py_6().pb_safe_area().children(children),
    )
}

/// The network's mark: its glyph on its tile.
pub fn network_tile(network: Network, side: f32) -> AnyElement {
    let (glyph, fill, ink) = match network {
        Network::Matrix => (Icon::Hash, Role::Foreground, Role::Background),
        Network::Xmpp => (Icon::Chats, Role::Primary, Role::PrimaryForeground),
    };
    view()
        .size(px(side))
        .rounded(px(side * 0.24))
        .bg(tone(fill))
        .text_color(tone(ink))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(crate::ui::icon_points(glyph, side * 0.56, true))
        .accessibility_elements_hidden(true)
        .into_element()
}

fn form_title(network: Network, title: impl Into<SharedString>) -> AnyElement {
    view()
        .items_center()
        .gap_3()
        .pb_2()
        .child(network_tile(network, 56.0))
        .child(text(title.into()).typeset(TextRole::Title).text_center().role(AccessibilityRole::Header))
        .into_element()
}

fn error_line(error: Signal<Option<SharedString>>) -> impl IntoElement {
    when(
        move || error.get().is_some(),
        move || status_line(Icon::WarningCircle, Role::Destructive, move || error.get().unwrap_or_default()),
    )
}

fn submit_button(
    label: &'static str,
    can_submit: impl Fn() -> bool + 'static,
    working: Signal<bool>,
    submit: impl Fn() + 'static,
) -> AnyElement {
    button()
        .label(SharedString::from(label))
        .variant(ButtonVariant::Primary)
        .control_size(Size::Large)
        .disabled(move || !can_submit())
        .loading(working)
        .on_press(submit)
        .w_full()
        .into_element()
}

fn haptic_failure() {
    if untracked(platform).is_mobile() {
        haptic(Haptic::Notification(HapticNotification::Error));
    }
}

// MARK: Matrix

/// Signing in to a Matrix account. `on_done` runs once it's added.
pub fn matrix_form(on_done: Rc<dyn Fn(AccountInfo)>) -> impl IntoElement {
    let store = app_store();
    let username = signal(String::new());
    let password = signal(String::new());
    let server = signal(String::new());
    let working = signal(false);
    let error: Signal<Option<SharedString>> = signal(None);
    let check = ServerCheck::new();
    {
        let reply = store.request(|m| async move { m.default_server() });
        spawn(async move {
            if let Ok(default) = reply.await
                && untracked(|| server.get().is_empty())
            {
                let shown = display_server(&default);
                server.set(shown.clone());
                check.matrix(store, shown);
            }
        });
    }
    let can_submit = move || {
        !working.get()
            && !matrix_username(&username.get()).0.is_empty()
            && !password.with(String::is_empty)
            && valid_server(&server.get()).is_some()
            && check.line.with(ServerLine::is_ready)
    };
    let submit = move || {
        if !untracked(can_submit) {
            return;
        }
        let (name, _) = matrix_username(&username.get_untracked());
        let Some(host) = valid_server(&server.get_untracked()) else { return };
        let secret = password.get_untracked();
        password.set(String::new());
        working.set(true);
        error.set(None);
        let credentials = AccountCredentials::Matrix { server: host.clone(), username: name, password: secret };
        let reply = store.add_account(credentials, None);
        let on_done = on_done.clone();
        spawn(async move {
            match reply.await {
                Ok(account) => {
                    working.set(false);
                    on_done(account);
                }
                Err(failure) => {
                    working.set(false);
                    error.set(Some(copy::add_error(&failure, Network::Matrix).into()));
                    haptic_failure();
                    check.matrix(store, host);
                }
            }
        });
    };
    let submit = Rc::new(submit);
    let on_submit = submit.clone();
    let on_submit_2 = submit.clone();
    form_column(vec![
        form_title(Network::Matrix, "Matrix"),
        text_field(cased("Username"))
            .placeholder(cased("Username"))
            .content(FieldContent::Username)
            .disabled(move || working.get())
            .bind(
                move || username.get(),
                move |typed| {
                    error.set(None);
                    if let (_, Some(named)) = matrix_username(&typed)
                        && valid_server(&named).is_some()
                    {
                        server.set(named.clone());
                        check.matrix(store, named);
                    }
                    username.set(typed);
                },
                move |_| on_submit(),
            )
            .into_element(),
        text_field(cased("Password"))
            .placeholder(cased("Password"))
            .masked(true)
            .content(FieldContent::Password)
            .disabled(move || working.get())
            .bind(
                move || password.get(),
                move |typed| {
                    error.set(None);
                    password.set(typed);
                },
                move |_| on_submit_2(),
            )
            .into_element(),
        text_field(cased("Server"))
            .placeholder("matrix.org")
            .content(FieldContent::Url)
            .disabled(move || working.get())
            .error(move || {
                let typed = server.get();
                (!typed.trim().is_empty() && valid_server(&typed).is_none())
                    .then(|| SharedString::from("Enter a server like matrix.org."))
            })
            .bind(
                move || server.get(),
                move |typed| {
                    error.set(None);
                    server.set(typed.clone());
                    check.matrix(store, typed);
                },
                move |_| {},
            )
            .into_element(),
        server_line(check.line).into_element(),
        error_line(error).into_element(),
        submit_button("Sign In", can_submit, working, move || submit()),
        view()
            .items_center()
            .child(
                button()
                    .label(SharedString::from("Create Account"))
                    .icon(Icon::OpenExternal)
                    .variant(ButtonVariant::Plain)
                    .on_press(|| drop(open_url("https://matrix.org/try-matrix/"))),
            )
            .into_element(),
    ])
}

// MARK: XMPP

/// Signing in to an XMPP account. `create` opens Create Account for the typed server;
/// `invitation` opens Use Invitation.
pub fn xmpp_form(
    on_done: Rc<dyn Fn(AccountInfo)>,
    create: Rc<dyn Fn(String)>,
    invitation: Rc<dyn Fn()>,
) -> impl IntoElement {
    let store = app_store();
    let address = signal(String::new());
    let password = signal(String::new());
    let working = signal(false);
    let error: Signal<Option<SharedString>> = signal(None);
    let check = ServerCheck::new();
    let can_submit = move || {
        !working.get()
            && valid_xmpp_address(&address.get())
            && !password.with(String::is_empty)
            && check.line.with(ServerLine::is_ready)
    };
    let submit = Rc::new(move || {
        if !untracked(can_submit) {
            return;
        }
        let typed = address.get_untracked().trim().to_owned();
        let secret = password.get_untracked();
        password.set(String::new());
        working.set(true);
        error.set(None);
        let reply = store.add_account(AccountCredentials::Xmpp { address: typed.clone(), password: secret }, None);
        let on_done = on_done.clone();
        spawn(async move {
            match reply.await {
                Ok(account) => {
                    working.set(false);
                    on_done(account);
                }
                Err(failure) => {
                    working.set(false);
                    error.set(Some(copy::add_error(&failure, Network::Xmpp).into()));
                    haptic_failure();
                    check.xmpp(store, typed);
                }
            }
        });
    });
    let on_submit = submit.clone();
    let on_submit_2 = submit.clone();
    let p = untracked(platform);
    form_column(vec![
        form_title(Network::Xmpp, "XMPP"),
        text_field(cased("Address"))
            .placeholder("name@example.org")
            .content(FieldContent::Username)
            .disabled(move || working.get())
            .bind(
                move || address.get(),
                move |typed| {
                    error.set(None);
                    address.set(typed.clone());
                    check.xmpp(store, typed);
                },
                move |_| on_submit(),
            )
            .into_element(),
        text_field(cased("Password"))
            .placeholder(cased("Password"))
            .masked(true)
            .content(FieldContent::Password)
            .disabled(move || working.get())
            .bind(
                move || password.get(),
                move |typed| {
                    error.set(None);
                    password.set(typed);
                },
                move |_| on_submit_2(),
            )
            .into_element(),
        server_line(check.line).into_element(),
        error_line(error).into_element(),
        submit_button("Sign In", can_submit, working, move || submit()),
        view()
            .flex_row()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .child(
                button()
                    .label(SharedString::from("Create Account"))
                    .variant(ButtonVariant::Plain)
                    .on_press(move || create(xmpp_domain(&untracked(|| address.get())).unwrap_or_default())),
            )
            .child(
                button()
                    .label(SharedString::from(if p.is_mobile() { "Use Invitation" } else { "Use Invitation…" }))
                    .icon(Icon::QrCode)
                    .variant(ButtonVariant::Plain)
                    .on_press(move || invitation()),
            )
            .into_element(),
    ])
}

// MARK: Signing in again

/// Signing in again to `account`, whose session ended: the address is fixed, only the password
/// is asked. Closes (`on_done`) once signed in, or if the account goes meanwhile.
pub fn sign_in_again_form(account: AccountId, on_done: Rc<dyn Fn()>) -> impl IntoElement {
    let store = app_store();
    let Some(info) = untracked(|| store.account(&account)) else {
        return view().into_element();
    };
    let password = signal(String::new());
    let working = signal(false);
    let error: Signal<Option<SharedString>> = signal(None);
    let gone = {
        let account = account.clone();
        move || store.account(&account).is_none()
    };
    {
        let on_done = on_done.clone();
        effect(move || {
            if gone() {
                on_done();
            }
        });
    }
    let network = info.network;
    let address = info.address.clone().unwrap_or_else(|| info.title.clone());
    let server = info.server.clone().unwrap_or_default();
    let can_submit = move || !working.get() && !password.with(String::is_empty);
    let submit = {
        let address = address.clone();
        let server = server.clone();
        Rc::new(move || {
            if !untracked(can_submit) {
                return;
            }
            let secret = password.get_untracked();
            password.set(String::new());
            working.set(true);
            error.set(None);
            let credentials = match network {
                Network::Matrix => {
                    AccountCredentials::Matrix { server: server.clone(), username: address.clone(), password: secret }
                }
                Network::Xmpp => AccountCredentials::Xmpp { address: address.clone(), password: secret },
            };
            let reply = store.sign_in_again(account.clone(), credentials);
            let on_done = on_done.clone();
            spawn(async move {
                match reply.await {
                    Ok(_) => {
                        working.set(false);
                        on_done();
                    }
                    Err(failure) => {
                        working.set(false);
                        error.set(Some(copy::add_error(&failure, network).into()));
                        haptic_failure();
                    }
                }
            });
        })
    };
    let on_submit = submit.clone();
    let reason = match info.state {
        xenia_core::AccountState::SignedOut { reason } => copy::sign_out_reason(reason),
        _ => copy::sign_out_reason(None),
    };
    form_column(vec![
        form_title(network, info.title.clone()),
        text(reason).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)).text_center().into_element(),
        view()
            .gap_1()
            .child(text(address.clone()).typeset_weight(TextRole::Body, FontWeight::SEMIBOLD).selectable(true))
            .child((!server.is_empty()).then(|| {
                text(display_server(&server)).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground))
            }))
            .into_element(),
        text_field(cased("Password"))
            .placeholder(cased("Password"))
            .masked(true)
            .content(FieldContent::Password)
            .disabled(move || working.get())
            .bind(
                move || password.get(),
                move |typed| {
                    error.set(None);
                    password.set(typed);
                },
                move |_| on_submit(),
            )
            .into_element(),
        error_line(error).into_element(),
        submit_button("Sign In", can_submit, working, move || submit()),
    ])
    .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_checked_server_takes_a_password() {
        assert!(!ServerLine::Idle.is_ready());
        assert!(!ServerLine::Checking.is_ready());
        assert!(!ServerLine::Problem { message: "No".into(), blocks: true }.is_ready());
        assert!(ServerLine::Problem { message: "Unreachable".into(), blocks: false }.is_ready());
        assert!(ServerLine::Ready("example.org".into()).is_ready());
    }

    #[test]
    fn matrix_usernames_fill_the_server() {
        assert_eq!(matrix_username("@luke:example.org"), ("luke".into(), Some("example.org".into())));
        assert_eq!(matrix_username(" luke "), ("luke".into(), None));
        assert_eq!(matrix_username("@luke"), ("luke".into(), None));
    }

    #[test]
    fn servers_are_checked_before_the_core_sees_them() {
        assert_eq!(valid_server("matrix.org").as_deref(), Some("matrix.org"));
        assert_eq!(valid_server("https://m.example.org/").as_deref(), Some("https://m.example.org"));
        assert_eq!(valid_server("localhost:8008").as_deref(), Some("localhost:8008"));
        assert_eq!(valid_server("http://localhost:8008").as_deref(), Some("http://localhost:8008"));
        assert!(valid_server("http://example.org").is_none(), "plain http only to this machine");
        assert!(valid_server("ftp://example.org").is_none());
        assert!(valid_server("exa mple.org").is_none());
        assert!(valid_server("").is_none());
        assert!(valid_server("<script>").is_none());
    }

    #[test]
    fn xmpp_addresses_name_their_domain() {
        assert_eq!(xmpp_domain("luke@Example.org").as_deref(), Some("example.org"));
        assert_eq!(xmpp_domain("xmpp:luke@example.org/phone").as_deref(), Some("example.org"));
        assert_eq!(xmpp_domain("luke@localhost").as_deref(), Some("localhost"));
        assert!(xmpp_domain("luke@").is_none());
        assert!(xmpp_domain("luke@exa mple").is_none());
        assert!(valid_xmpp_address("luke@example.org"));
        assert!(!valid_xmpp_address("example.org"));
        assert!(!valid_xmpp_address("@example.org"));
    }

    #[test]
    fn servers_show_without_scheme() {
        assert_eq!(display_server("https://matrix-client.matrix.org/"), "matrix-client.matrix.org");
    }
}
