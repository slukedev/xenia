//! Making an XMPP account: on a server that takes sign-ups, or from an invitation link. Errors
//! show under the field they're about.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountCredentials, AccountInfo, Network, XeniaError};

use super::copy;
use super::sign_in::{form_column, network_tile, valid_server, xmpp_domain};
use crate::engine::{ActionError, app_store};
use crate::theme::{Role, TextRole, Typeset, tone};
use crate::ui::{ButtonVariant, FieldContent, Icon, IconSize, Size, button, icon, status_line, text_field};

/// The longest invitation link read.
pub const MAX_LINK: usize = 4096;

/// Which field a sign-up error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Server,
    Username,
    Password,
    Invitation,
    Form,
}

fn field_of(error: &ActionError) -> Field {
    match error {
        ActionError::Core(
            XeniaError::RegistrationClosed
            | XeniaError::NotAServer
            | XeniaError::ServerUnreachable
            | XeniaError::CertificateInvalid
            | XeniaError::InsecureServer,
        ) => Field::Server,
        ActionError::Core(XeniaError::UsernameTaken | XeniaError::InvalidUsername) => Field::Username,
        ActionError::Core(XeniaError::WeakPassword) => Field::Password,
        ActionError::Core(XeniaError::InviteInvalid) => Field::Invitation,
        _ => Field::Form,
    }
}

/// An invitation link as pasted, if it may be one: an `xmpp:` link or an https page, short
/// enough, without spaces.
pub fn valid_link(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > MAX_LINK || typed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    (lower.starts_with("xmpp:") || lower.starts_with("https://")).then(|| typed.to_owned())
}

/// The host an invitation link points to, to show where the account will be.
pub fn link_host(link: &str) -> Option<String> {
    if let Some(rest) = link.strip_prefix("https://") {
        return rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty()).map(str::to_owned);
    }
    let rest = link.strip_prefix("xmpp:")?;
    xmpp_domain(rest.split('?').next().unwrap_or_default())
}

/// Create Account for XMPP. `server` is prefilled; `invitation` is a link that makes the
/// account (its server is fixed then).
pub fn create_form(server: String, invitation: Option<String>, on_done: Rc<dyn Fn(AccountInfo)>) -> impl IntoElement {
    let store = app_store();
    let fixed_host = invitation.as_deref().and_then(link_host);
    let server = signal(fixed_host.clone().unwrap_or(server));
    let username = signal(String::new());
    let password = signal(String::new());
    let working = signal(false);
    let failure: Signal<Option<(Field, SharedString)>> = signal(None);
    let error_for = move |field: Field| move || failure.get().and_then(|(f, message)| (f == field).then_some(message));
    let clear = move || failure.set(None);
    let invitation = Rc::new(invitation);
    let can_submit = {
        let invitation = invitation.clone();
        move || {
            !working.get()
                && !username.with(|u| u.trim().is_empty())
                && !password.with(String::is_empty)
                && (invitation.is_some() || valid_server(&server.get()).is_some())
        }
    };
    let submit = {
        let invitation = invitation.clone();
        let can_submit = can_submit.clone();
        Rc::new(move || {
            if !untracked(&can_submit) {
                return;
            }
            let name = username.get_untracked().trim().trim_start_matches('@').to_owned();
            let secret = password.get_untracked();
            password.set(String::new());
            working.set(true);
            failure.set(None);
            let reply = match invitation.as_ref() {
                Some(link) => store.sign_up_with_link(link.clone(), name, secret),
                None => store.add_account(
                    AccountCredentials::XmppSignUp {
                        server: server.get_untracked().trim().to_owned(),
                        username: name,
                        password: secret,
                        invite_token: None,
                    },
                    None,
                ),
            };
            let on_done = on_done.clone();
            spawn(async move {
                let answer = reply.await;
                working.set(false);
                match answer {
                    Ok(account) => on_done(account),
                    Err(error) => {
                        failure.set(Some((field_of(&error), copy::add_error(&error, Network::Xmpp).into())));
                    }
                }
            });
        })
    };
    let on_submit = submit.clone();
    let on_submit_2 = submit.clone();
    let fixed = fixed_host.is_some();
    let mut children = vec![
        view()
            .items_center()
            .gap_3()
            .pb_2()
            .child(network_tile(Network::Xmpp, 56.0))
            .child(text("Create Account").typeset(TextRole::Title).role(AccessibilityRole::Header))
            .into_element(),
    ];
    if let Some(host) = fixed_host {
        children.push(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .p_3()
                .rounded(crate::theme::corner(crate::theme::RadiusRole::Field))
                .bg(tone(Role::Secondary))
                .child(view().text_color(tone(Role::Primary)).child(icon(Icon::Envelope, IconSize::Inline)))
                .child(text("Invitation").typeset(TextRole::Body).flex_1())
                .child(text(host).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)))
                .into_element(),
        );
        children.push(
            when(
                move || error_for(Field::Invitation)().is_some(),
                move || {
                    status_line(Icon::WarningCircle, Role::Destructive, move || {
                        error_for(Field::Invitation)().unwrap_or_default()
                    })
                },
            )
            .into_element(),
        );
    } else {
        children.push(
            text_field("Server")
                .placeholder("example.org")
                .content(FieldContent::Url)
                .disabled(move || working.get() || fixed)
                .error(error_for(Field::Server))
                .bind(
                    move || server.get(),
                    move |typed| {
                        clear();
                        server.set(typed);
                    },
                    move |_| {},
                )
                .into_element(),
        );
    }
    children.extend([
        view()
            .flex_row()
            .items_end()
            .gap_2()
            .child(
                view().flex_1().child(
                    text_field("Username")
                        .placeholder("name")
                        .content(FieldContent::Username)
                        .disabled(move || working.get())
                        .error(error_for(Field::Username))
                        .bind(
                            move || username.get(),
                            move |typed| {
                                clear();
                                username.set(typed);
                            },
                            move |_| on_submit(),
                        ),
                ),
            )
            .child(
                text(move || {
                    let host = server.get();
                    let host = host.trim();
                    if host.is_empty() { SharedString::default() } else { format!("@{host}").into() }
                })
                .typeset(TextRole::Body)
                .text_color(tone(Role::MutedForeground))
                .number_of_lines(1)
                .max_w(px(180.0))
                .pb_3(),
            )
            .into_element(),
        text_field("Password")
            .placeholder("Password")
            .masked(true)
            .content(FieldContent::NewPassword)
            .disabled(move || working.get())
            .error(error_for(Field::Password))
            .bind(
                move || password.get(),
                move |typed| {
                    clear();
                    password.set(typed);
                },
                move |_| on_submit_2(),
            )
            .into_element(),
        when(
            move || error_for(Field::Form)().is_some(),
            move || {
                status_line(Icon::WarningCircle, Role::Destructive, move || {
                    error_for(Field::Form)().unwrap_or_default()
                })
            },
        )
        .into_element(),
        button()
            .label(SharedString::from("Create"))
            .variant(ButtonVariant::Primary)
            .control_size(Size::Large)
            .disabled(move || !can_submit())
            .loading(working)
            .on_press(move || submit())
            .w_full()
            .into_element(),
    ]);
    form_column(children)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_xmpp_and_https_links_are_read() {
        assert!(valid_link("xmpp:example.org?register;preauth=abc").is_some());
        assert!(valid_link("https://invite.example.org/abc").is_some());
        assert!(valid_link("http://invite.example.org/abc").is_none());
        assert!(valid_link("javascript:alert(1)").is_none());
        assert!(valid_link(&"x".repeat(MAX_LINK + 1)).is_none());
    }

    #[test]
    fn links_name_their_server() {
        assert_eq!(link_host("xmpp:example.org?register;preauth=abc").as_deref(), Some("example.org"));
        assert_eq!(link_host("xmpp:luke@example.org?roster").as_deref(), Some("example.org"));
        assert_eq!(link_host("https://invite.example.org/abc").as_deref(), Some("invite.example.org"));
    }

    #[test]
    fn sign_up_errors_land_on_their_field() {
        assert_eq!(field_of(&ActionError::Core(XeniaError::UsernameTaken)), Field::Username);
        assert_eq!(field_of(&ActionError::Core(XeniaError::RegistrationClosed)), Field::Server);
        assert_eq!(field_of(&ActionError::Core(XeniaError::WeakPassword)), Field::Password);
        assert_eq!(field_of(&ActionError::Core(XeniaError::InviteInvalid)), Field::Invitation);
        assert_eq!(field_of(&ActionError::Core(XeniaError::RateLimited)), Field::Form);
    }
}
