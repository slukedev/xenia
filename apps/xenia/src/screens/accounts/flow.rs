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
use crate::ui::{ButtonVariant, Icon, Size, button, group, list_row, settings_page};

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

/// Where a pasted invitation leads in this flow: Create Account for a sign-up link or an
/// invite page; `None` for any other Xenia link (a contact code, a matrix.to link), which opens
/// as links do.
fn invitation_route(link: &str) -> Option<AccountRoute> {
    use crate::integrations::links::{AppLink, XmppRoute, parse, xmpp_route};
    match parse(link) {
        Some(AppLink::Xmpp { raw, uri }) => match xmpp_route(&uri, &raw, false) {
            XmppRoute::CreateAccount { server, invitation } => Some(AccountRoute::Create { server, invitation }),
            _ => None,
        },
        Some(AppLink::Matrix(_)) => None,
        // An https invite page; the core reads it. An `xmpp:` link the parser refused goes to Create
        // Account too, which names its server or refuses it, as before.
        None => Some(AccountRoute::Create { server: String::new(), invitation: Some(link.to_owned()) }),
    }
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
            let done = actions.done.clone();
            let open: Rc<dyn Fn(String)> = Rc::new(move |link| match invitation_route(&link) {
                Some(route) => push(route),
                // A contact code or a room: the link prompt asks about it over the app.
                None => {
                    crate::integrations::open_link(&link);
                    done();
                }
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

/// The app's own icon, as each system shows it, decoded off the UI thread.
fn app_icon(p: Platform, side: f32) -> AnyElement {
    let bytes: &'static [u8] = match p {
        Platform::MacOs => include_bytes!("../../../icons/icon-macos.png"),
        Platform::Windows | Platform::Gnome => include_bytes!("../../../icons/icon-desktop.png"),
        Platform::Ios | Platform::Android => include_bytes!("../../../icons/icon.png"),
    };
    let picture: Signal<Option<nsh_core::element::ImageSrc>> = signal(None);
    let pixels = (side * 3.0).round() as u32;
    spawn(async move {
        let decoded = blocking(move || {
            let image = image::load_from_memory(bytes).ok()?;
            let image = image.resize_exact(pixels, pixels, image::imageops::FilterType::CatmullRom).into_rgba8();
            Some((image.width(), image.height(), image.into_raw()))
        })
        .await
        .ok()
        .flatten();
        if let Some((w, h, rgba)) = decoded {
            picture.set(Some(nsh_core::element::ImageSrc::rgba(w, h, rgba)));
        }
    });
    // iOS masks its square to the squircle, Android to its launcher's circle; the desktops' icons
    // carry their own shape.
    let radius = match p {
        Platform::Ios => side * 0.2237,
        Platform::Android => side / 2.0,
        _ => 0.0,
    };
    view()
        .w(px(side))
        .h(px(side))
        .rounded(px(radius))
        .overflow_hidden()
        .accessibility_elements_hidden(true)
        .child(when(
            move || picture.with(Option::is_some),
            move || {
                image(move || picture.get().unwrap_or_else(|| nsh_core::element::ImageSrc::rgba(1, 1, [0, 0, 0, 0])))
                    .w(px(side))
                    .h(px(side))
            },
        ))
        .into_element()
}

/// On the desktops the first run is a small window of its own size, as the Mac's welcome
/// windows are; the window takes its own size back once an account is added.
fn welcome_window() {
    use nsh_core::desktop::{WindowAttributes, WindowFrame};
    use nsh_core::element::desktop::current_window;
    if !is_desktop() || untracked(platform).is_mobile() {
        return;
    }
    let window = current_window();
    let before = untracked(|| window.state()).map(|s| s.placement);
    let welcome = size(px(480.0), px(360.0));
    let mut fixed = WindowAttributes::default();
    fixed.min_size = Some(Some(welcome));
    fixed.max_size = Some(Some(welcome));
    fixed.resizable = Some(false);
    window.set(fixed);
    window.set_bounds(WindowFrame { width: Some(px(480.0)), height: Some(px(360.0)), ..WindowFrame::default() });
    window.center(None);
    cleanup(move || {
        let mut free = WindowAttributes::default();
        free.min_size = Some(None);
        free.max_size = Some(None);
        free.resizable = Some(true);
        window.set(free);
        match before {
            Some(placement) => window.set_placement(placement),
            None => window.set_bounds(WindowFrame {
                width: Some(px(1100.0)),
                height: Some(px(720.0)),
                ..WindowFrame::default()
            }),
        }
        window.center(None);
    });
}

/// The first run: the app's icon, its name, and one action, in each platform's own shape. Phones
/// pin the action to the bottom, in thumb's reach; the desktops are a small window with a
/// content-sized button.
fn welcome(add: Rc<dyn Fn()>) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(motion_tokens);
    let rise = m.distance(1);
    let step = |i: usize| {
        motion().entering(enter_motion(MotionDuration::Slower, rise, false).timing(|t| t.delay(i as f32 * 60.0)))
    };
    let (mark, name, action) = (step(0), step(1), step(2));
    let label = crate::theme::cased(if p.is_mobile() { "Add Account" } else { "Add Account\u{2026}" });
    let press = move || add();
    let title = text("Xenia")
        .bind_motion(&name)
        .typeset(if p.is_mobile() { TextRole::Display } else { TextRole::Title })
        .text_color(tone(Role::Foreground))
        .role(AccessibilityRole::Header);
    if p.is_mobile() {
        let margin = untracked(metrics).margin;
        return view()
            .flex_1()
            .bg(tone(Role::Background))
            .p_safe_area()
            .child(
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_4()
                    .px(px(margin))
                    .child(view().bind_motion(&mark).child(app_icon(p, 112.0)))
                    .child(title),
            )
            .child(
                view().bind_motion(&action).px(px(margin)).pb_4().w_full().items_center().child(
                    view().w_full().max_w(px(480.0)).child(
                        button()
                            .label(SharedString::from(label))
                            .variant(ButtonVariant::Primary)
                            .control_size(Size::Large)
                            .on_press(press)
                            .w_full(),
                    ),
                ),
            )
            .into_element();
    }
    welcome_window();
    let icon = if p == Platform::MacOs { 128.0 } else { 96.0 };
    view()
        .flex_1()
        .bg(tone(if p == Platform::Windows { Role::Layer } else { Role::Background }))
        .items_center()
        .justify_center()
        .gap_4()
        .p_6()
        .child(view().bind_motion(&mark).child(app_icon(p, icon)))
        .child(title)
        .child(
            view().bind_motion(&action).pt_2().child(
                button()
                    .label(SharedString::from(label))
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Large)
                    .on_press(press),
            ),
        )
        .into_element()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations_make_accounts_and_contact_codes_open_as_links() {
        let sign_up = "xmpp:example.org?register;preauth=abcdefghijklmnopqrstuvwx";
        assert_eq!(
            invitation_route(sign_up),
            Some(AccountRoute::Create { server: "example.org".into(), invitation: Some(sign_up.into()) })
        );
        assert_eq!(
            invitation_route("https://invite.example.org/abc"),
            Some(AccountRoute::Create {
                server: String::new(),
                invitation: Some("https://invite.example.org/abc".into())
            })
        );
        assert_eq!(invitation_route("xmpp:friend@example.org?roster"), None);
        assert_eq!(invitation_route("https://matrix.to/#/@friend:example.org"), None);
    }
}
