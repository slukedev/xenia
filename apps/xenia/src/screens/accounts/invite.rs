//! Invitations: pasting an invitation link to make an account, and showing my contact code for
//! others to scan.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use xenia_core::AccountId;

use super::copy;
use super::create::valid_link;
use super::sign_in::{form_column, network_tile};
use crate::engine::app_store;
use crate::theme::{Role, TextRole, Typeset, cased, tone};
use crate::ui::{
    ButtonVariant, FieldContent, Icon, Size, SkeletonShape, button, qr_code, skeleton, status_line, text_field,
};

/// How long Copied shows before the button says Copy again.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Use Invitation: paste an invitation link (from a QR code someone sent, or a web page).
/// `open` goes on with a link that reads as one.
pub fn invitation_form(open: Rc<dyn Fn(String)>) -> impl IntoElement {
    let link = signal(String::new());
    let problem: Signal<Option<SharedString>> = signal(None);
    let go = {
        let open = open.clone();
        Rc::new(move |typed: String| {
            match valid_link(&typed)
                .or_else(|| crate::integrations::links::parse(&typed).map(|_| typed.trim().to_owned()))
            {
                Some(valid) => {
                    problem.set(None);
                    open(valid);
                }
                None => problem.set(Some("Xenia couldn’t find an XMPP link there. Try another link.".into())),
            }
        })
    };
    let on_submit = go.clone();
    let on_open = go.clone();
    let on_paste = go.clone();
    form_column(vec![
        view()
            .items_center()
            .gap_3()
            .pb_2()
            .child(network_tile(xenia_core::Network::Xmpp, 56.0))
            .child(text(cased("Use Invitation")).typeset(TextRole::Title).role(AccessibilityRole::Header))
            .into_element(),
        text_field(cased("Invitation Link"))
            .placeholder("xmpp:name@example.org")
            .content(FieldContent::Code)
            .error(move || problem.get())
            .bind(
                move || link.get(),
                move |typed| {
                    problem.set(None);
                    link.set(typed);
                },
                move |typed| on_submit(typed),
            )
            .into_element(),
        view()
            .flex_row()
            .gap_3()
            .child(
                button()
                    .label(SharedString::from("Paste"))
                    .icon(Icon::Copy)
                    .variant(ButtonVariant::Secondary)
                    .control_size(Size::Large)
                    .on_press(move || {
                        let read = clipboard_string();
                        let on_paste = on_paste.clone();
                        spawn(async move {
                            let text = read.await;
                            if !text.trim().is_empty() {
                                let text = text.trim().chars().take(super::create::MAX_LINK + 1).collect::<String>();
                                link.set(text.clone());
                                on_paste(text);
                            }
                        });
                    })
                    .flex_1(),
            )
            .child(
                button()
                    .label(SharedString::from("Open"))
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Large)
                    .disabled(move || link.with(|l| l.trim().is_empty()))
                    .on_press(move || on_open(untracked(|| link.get())))
                    .flex_1(),
            )
            .into_element(),
    ])
}

/// Share Contact: my contact link for `account` as a QR code, with Copy.
pub fn contact_code(account: AccountId) -> impl IntoElement {
    let store = app_store();
    let link: Signal<Option<Result<String, SharedString>>> = signal(None);
    let copied = signal(false);
    let reset: Stored<Option<Spawned<()>>> = stored(None);
    // Try Again sits in the branch that clearing the link replaces.
    let owner = Owner::current();
    let load = {
        let account = account.clone();
        move || {
            link.set(None);
            let reply = store.contact_link(account.clone());
            crate::engine::spawn_in(owner, async move {
                link.set(Some(reply.await.map_err(|e| SharedString::from(copy::error(&e)))));
            });
        }
    };
    load();
    let info = {
        let account = account.clone();
        move || store.account(&account)
    };
    let title = {
        let info = info.clone();
        move || info().map(|a| SharedString::from(a.title)).unwrap_or_default()
    };
    let address = move || {
        info().and_then(|a| a.address.filter(|addr| *addr != a.title)).map(SharedString::from).unwrap_or_default()
    };
    form_column(vec![
        view()
            .items_center()
            .gap_4()
            .child(dynamic(move || match link.get() {
                None => skeleton(SkeletonShape::Block(240.0)).w(px(240.0)).into_element(),
                Some(Ok(link)) => qr_code(&link, 240.0, format!("Contact code: {link}")).into_element(),
                Some(Err(message)) => view()
                    .gap_3()
                    .items_center()
                    .child(text(cased("Couldn’t Make Your Code")).typeset(TextRole::Headline))
                    .child(status_line(Icon::WarningCircle, Role::Destructive, move || message.clone()))
                    .child(button().label(SharedString::from("Try Again")).variant(ButtonVariant::Secondary).on_press(
                        {
                            let load = load.clone();
                            move || load()
                        },
                    ))
                    .into_element(),
            }))
            .child(view().items_center().gap_1().child(text(title).typeset(TextRole::Headline).text_center()).child(
                text(address).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)).selectable(true),
            ))
            .into_element(),
        button()
            .label(move || SharedString::from(if copied.get() { "Copied" } else { "Copy" }))
            .icon(move || if copied.get() { Icon::Check } else { Icon::Copy })
            .variant(ButtonVariant::Secondary)
            .control_size(Size::Large)
            .disabled(move || !matches!(link.get(), Some(Ok(_))))
            .on_press(move || {
                if let Some(Ok(text)) = untracked(|| link.get()) {
                    drop(set_clipboard(text));
                    copied.set(true);
                    if let Some(task) = reset.replace(Some(spawn(async move {
                        timer(COPIED_FOR).await;
                        copied.set(false);
                    }))) {
                        task.cancel();
                    }
                }
            })
            .w_full()
            .into_element(),
    ])
}
