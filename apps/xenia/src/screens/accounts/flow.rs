//! The pages of adding an account, from the first-run welcome to a signed-in account, as routes
//! any stack can show (the welcome's own, the Add Account sheet's, Settings').

use std::rc::Rc;

use nsh_core::element::NavPage;
use nsh_core::prelude::*;
use xenia_core::{AccountId, Network};

use super::create::create_form;
use super::invite::{contact_code, invitation_form};
use super::nav::{Stack, page};
use super::sign_in::{matrix_form, network_tile, sign_in_again_form, xmpp_form};
use crate::integrations::Request;
use crate::theme::{
    MotionDuration, Platform, Role, TextRole, Typeset, enter_motion, metrics, motion_tokens, platform, tone,
};
use crate::ui::{ButtonVariant, Icon, Size, button, group, hero_tile, list_row, settings_page};

/// A page of the account flow.
#[derive(Debug, Clone, PartialEq)]
pub enum AccountRoute {
    /// First run: no accounts yet.
    Welcome,
    /// Matrix or XMPP.
    Choose,
    Matrix,
    Xmpp,
    /// Make an XMPP account on `server`, or with an invitation link.
    Create {
        server: String,
        invitation: Option<String>,
    },
    /// Paste an invitation link.
    Invitation,
    SignInAgain(AccountId),
    /// My contact code to scan.
    ContactCode(AccountId),
}

impl AccountRoute {
    pub fn key(&self) -> String {
        match self {
            AccountRoute::Create { server, invitation } => format!("create:{server}:{}", invitation.is_some()),
            AccountRoute::SignInAgain(id) => format!("again:{id}"),
            AccountRoute::ContactCode(id) => format!("code:{id}"),
            other => format!("{other:?}"),
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            AccountRoute::Welcome => "Xenia",
            AccountRoute::Choose => "Add Account",
            AccountRoute::Matrix | AccountRoute::Xmpp => "Sign In",
            AccountRoute::Create { .. } => "Create Account",
            AccountRoute::Invitation => "Use Invitation",
            AccountRoute::SignInAgain(_) => "Sign In Again",
            AccountRoute::ContactCode(_) => "Share Contact",
        }
    }
}

/// How a page moves on: `push` shows another, `back` returns, `done` closes the flow.
#[derive(Clone)]
pub struct FlowActions {
    pub push: Rc<dyn Fn(AccountRoute)>,
    pub back: Option<Rc<dyn Fn()>>,
    pub done: Rc<dyn Fn()>,
}

/// Cancel, on the first page of a flow opened on its own over a phone's app, where nothing else
/// leads out of it.
fn cancel(back: &Option<Rc<dyn Fn()>>, done: &Rc<dyn Fn()>) -> Vec<AnyElement> {
    if back.is_some() || !untracked(platform).is_mobile() {
        return Vec::new();
    }
    let done = done.clone();
    vec![button().label("Cancel").variant(ButtonVariant::Plain).on_press(move || done()).into_element()]
}

/// The page for `route`.
pub fn account_page(route: AccountRoute, actions: FlowActions) -> NavPage {
    let title = route.title();
    let added: Rc<dyn Fn(xenia_core::AccountInfo)> = {
        let done = actions.done.clone();
        Rc::new(move |_| done())
    };
    let push = actions.push.clone();
    let back = actions.back.clone();
    match route {
        AccountRoute::Welcome => {
            let push = push.clone();
            nsh_base::nav_page()
                .title(title)
                .header_visible(false)
                .child(welcome(Rc::new(move || push(AccountRoute::Choose))))
        }
        AccountRoute::Choose => {
            let cancel = cancel(&back, &actions.done);
            page(title, back, cancel, false, choose(push))
        }
        AccountRoute::Matrix => page(title, back, Vec::new(), false, matrix_form(added)),
        AccountRoute::Xmpp => {
            let create_push = push.clone();
            let create: Rc<dyn Fn(String)> =
                Rc::new(move |server| create_push(AccountRoute::Create { server, invitation: None }));
            let invitation: Rc<dyn Fn()> = Rc::new(move || push(AccountRoute::Invitation));
            page(title, back, Vec::new(), false, xmpp_form(added, create, invitation))
        }
        AccountRoute::Create { server, invitation } => {
            page(title, back, Vec::new(), false, create_form(server, invitation, added))
        }
        AccountRoute::Invitation => {
            let open: Rc<dyn Fn(String)> = Rc::new(move |link| {
                push(AccountRoute::Create { server: String::new(), invitation: Some(link) });
            });
            page(title, back, Vec::new(), false, invitation_form(open))
        }
        AccountRoute::SignInAgain(account) => {
            let cancel = cancel(&back, &actions.done);
            page(title, back, cancel, false, sign_in_again_form(account, actions.done.clone()))
        }
        AccountRoute::ContactCode(account) => page(title, back, Vec::new(), false, contact_code(account)),
    }
}

/// The first run: the mark, the name, and one action.
fn welcome(add: Rc<dyn Fn()>) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let rise = m.distance(1);
    let step = |i: usize| {
        motion().entering(enter_motion(MotionDuration::Slower, rise, false).timing(|t| t.delay(i as f32 * 60.0)))
    };
    let (mark, name, action) = (step(0), step(1), step(2));
    view()
        .flex_1()
        .bg(tone(Role::Background))
        .items_center()
        .justify_center()
        .gap_6()
        .p(px(untracked(metrics).margin))
        .p_safe_area()
        .child(view().bind_motion(&mark).child(hero_tile(|| Icon::Chats, || Role::Primary)))
        .child(
            text("Xenia")
                .bind_motion(&name)
                .typeset(TextRole::Display)
                .text_color(tone(Role::Foreground))
                .role(AccessibilityRole::Header),
        )
        .child(
            view().bind_motion(&action).w_full().max_w(px(320.0)).child(
                button()
                    .label(SharedString::from("Add Account"))
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Large)
                    .on_press(move || add())
                    .w_full(),
            ),
        )
}

/// Matrix or XMPP, and an invitation on the desktops.
fn choose(push: Rc<dyn Fn(AccountRoute)>) -> impl IntoElement {
    let p = untracked(platform);
    let row = |network: Network, name: &'static str, push: Rc<dyn Fn(AccountRoute)>| {
        let route = if network == Network::Matrix { AccountRoute::Matrix } else { AccountRoute::Xmpp };
        list_row(move || name.into())
            .leading(network_tile(network, if p.is_mobile() { 32.0 } else { 26.0 }))
            .chevron()
            .on_press(move || push(route.clone()))
            .surface(Role::Card)
            .into_element()
    };
    let invitation = push.clone();
    let mut groups = vec![
        group(None, None, vec![row(Network::Matrix, "Matrix", push.clone()), row(Network::Xmpp, "XMPP", push.clone())])
            .into_element(),
    ];
    groups.push(
        group(
            None,
            None,
            vec![
                list_row(move || {
                    if untracked(platform) == Platform::Ios {
                        "Use Invitation".into()
                    } else {
                        "Use Invitation…".into()
                    }
                })
                .leading(crate::ui::row_icon(Icon::QrCode, Role::Primary))
                .on_press(move || invitation(AccountRoute::Invitation))
                .surface(Role::Card)
                .into_element(),
            ],
        )
        .into_element(),
    );
    settings_page(groups)
}

/// The first-run screen: welcome, then the add-account pages in its own stack.
pub fn welcome_screen() -> impl IntoElement {
    let stack = Stack::new(AccountRoute::Welcome);
    crate::integrations::on_request(move |request| {
        let route = match request {
            Request::AddAccount => AccountRoute::Choose,
            Request::CreateAccount { server, invitation } => AccountRoute::Create { server, invitation },
            Request::Show | Request::Open { .. } | Request::NewMessage => return,
        };
        stack.reset(AccountRoute::Welcome);
        if route != AccountRoute::Choose {
            stack.push(AccountRoute::Choose);
        }
        stack.push(route);
    });
    flow_stack(stack, Rc::new(move || stack.reset(AccountRoute::Welcome)))
}

/// Adding an account: Matrix or XMPP, then its form. `on_done` runs once the account is added
/// (or the flow is closed by the caller).
pub fn add_account_flow(on_done: impl Fn() + 'static) -> impl IntoElement {
    add_account_flow_at(AccountRoute::Choose, on_done)
}

/// Adding an account opened on `route`, with Matrix or XMPP behind it.
pub fn add_account_flow_at(route: AccountRoute, on_done: impl Fn() + 'static) -> impl IntoElement {
    let stack = Stack::new(AccountRoute::Choose);
    if route != AccountRoute::Choose {
        stack.push(route);
    }
    flow_stack(stack, Rc::new(on_done))
}

/// Signing in again to `account` on its own: the shell's signed-out notice opens this.
pub fn sign_in_again_flow(account: AccountId, on_done: impl Fn() + 'static) -> impl IntoElement {
    let stack = Stack::new(AccountRoute::SignInAgain(account));
    flow_stack(stack, Rc::new(on_done))
}

fn flow_stack(stack: Stack<AccountRoute>, done: Rc<dyn Fn()>) -> impl IntoElement {
    stack.view(AccountRoute::key, move |route| {
        let push: Rc<dyn Fn(AccountRoute)> = Rc::new(move |r| stack.push(r));
        let depth = untracked(|| stack.depth());
        let back: Option<Rc<dyn Fn()>> = (depth > 1).then(|| Rc::new(move || stack.pop()) as Rc<dyn Fn()>);
        account_page(route, FlowActions { push, back, done: done.clone() })
    })
}
