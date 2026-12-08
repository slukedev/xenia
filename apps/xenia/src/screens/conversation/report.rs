//! Report Message: sends a message to the server's administrators, with an optional reason, and
//! can block its sender in the same step. The report goes once, even when blocking needs
//! another try.

use std::cell::Cell;
use std::rc::Rc;

use nsh_core::prelude::*;

use super::Ctx;
use super::prep::{RowItem, RowKind};
use crate::theme::{Role, TextRole, Typeset, cased, tone};
use crate::ui::{ButtonVariant, Footer, Icon, button, control_row, group, sheet, show_toast, switch, text_field};

/// What the administrators will see, as the Apple app says it.
pub fn explanation(server: &str, sender: &str, encrypted: bool) -> String {
    if encrypted {
        format!(
            "The administrators of {server} will see who sent this message and your reason. It\u{2019}s encrypted, so \
             they can\u{2019}t read it. {sender} won\u{2019}t be told."
        )
    } else {
        format!("The administrators of {server} will see this message and who sent it. {sender} won\u{2019}t be told.")
    }
}

/// A server address as people read it: no scheme, no trailing slash.
fn shown_server(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.trim_end_matches('/').to_owned()
}

/// Whether "Report…" belongs in a message's actions.
pub fn can_report(ctx: &Ctx, item: &super::prep::MessageItem) -> bool {
    let m = &item.message;
    !m.is_own && m.event_id.is_some() && m.content != xenia_core::MessageContent::Deleted && ctx.can(|c| c.reports)
}

/// The Report Message sheet, open while `ctx.reporting` holds a message.
pub fn report_sheet(ctx: &Ctx) -> impl IntoElement {
    let reporting = ctx.reporting;
    let open = signal(false);
    effect(move || open.set(reporting.with(Option::is_some)));
    effect(move || {
        if !open.get() {
            untracked(|| reporting.set(None));
        }
    });
    let ctx = ctx.clone();
    sheet(open, "Report Message", move || {
        let Some(row) = untracked(|| reporting.get()) else { return view().into_element() };
        form(&ctx, &row, open)
    })
}

fn form(ctx: &Ctx, row: &RowItem, open: Signal<bool>) -> AnyElement {
    let RowKind::Message(item) = &row.kind else { return view().into_element() };
    let m = &item.message;
    let sender = m.sender_name.clone();
    let sender_id = m.sender_id.clone();
    let row_id = m.id.clone();
    let server = untracked(|| ctx.store.account(&ctx.conversation.account_id))
        .and_then(|a| a.server)
        .map(|s| shown_server(&s))
        .unwrap_or_else(|| "your server".to_owned());
    let encrypted = untracked(|| ctx.timeline.prepared.with(|p| p.0.encryption.is_encrypted()));
    let reason = signal(String::new());
    let also_block = signal(false);
    let sending = signal(false);
    let error = signal(None::<String>);
    let reported = Rc::new(Cell::new(false));
    let backend = ctx.backend.clone();
    let blocks = ctx.can(|c| c.blocking);
    let send = {
        let sender = sender.clone();
        move || {
            if untracked(|| sending.get()) {
                return;
            }
            sending.set(true);
            error.set(None);
            let backend = backend.clone();
            let reported = reported.clone();
            let (row_id, sender_id, sender) = (row_id.clone(), sender_id.clone(), sender.clone());
            let reason = untracked(|| reason.get()).trim().to_owned();
            let block = untracked(|| also_block.get());
            spawn(async move {
                if !reported.get() {
                    let why = (!reason.is_empty()).then_some(reason);
                    if let Err(e) = backend.report(row_id, why).await {
                        sending.set(false);
                        error.set(Some(crate::screens::accounts::copy::error(&e)));
                        return;
                    }
                    reported.set(true);
                }
                if block && backend.block(sender_id).await.is_err() {
                    sending.set(false);
                    error.set(Some(format!(
                        "The message was reported, but {sender} couldn\u{2019}t be blocked. Try again."
                    )));
                    return;
                }
                open.set(false);
                show_toast("Reported", Some(Icon::Info), None);
            });
        }
    };
    let why = text_field(cased("Reason (Optional)")).bind(move || reason.get(), move |r| reason.set(r), |_| {});
    let explained: Footer = {
        let line = explanation(&server, &sender, encrypted);
        Rc::new(move || line.clone().into())
    };
    let block_footer: Footer = Rc::new(|| "You won\u{2019}t see their messages or invitations.".into());
    let block_label = format!("Block {sender}");
    view()
        .gap_4()
        .child(
            view()
                .gap_2()
                .child(why)
                .child(text((explained)()).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground))),
        )
        .child(blocks.then(|| {
            group(
                None,
                Some(block_footer),
                vec![control_row(
                    block_label.clone(),
                    switch(move || also_block.get(), block_label.clone(), move |on| also_block.set(on)),
                )],
            )
        }))
        .child(when(
            move || error.with(Option::is_some),
            move || {
                view()
                    .gap(px(2.0))
                    .text_color(tone(Role::Destructive))
                    .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
                    .child(
                        text("Couldn\u{2019}t Report the Message")
                            .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD),
                    )
                    .child(text(move || error.get().unwrap_or_default()).typeset(TextRole::Footnote))
                    .into_element()
            },
        ))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(button().label("Cancel").variant(ButtonVariant::Secondary).on_press(move || open.set(false)))
                .child(
                    button()
                        .label("Report")
                        .variant(ButtonVariant::Destructive)
                        .disabled(move || sending.get())
                        .on_press(send),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_explanation_says_what_the_administrators_see() {
        let plain = super::explanation("example.org", "Maya", false);
        assert_eq!(
            plain,
            "The administrators of example.org will see this message and who sent it. Maya won\u{2019}t be told."
        );
        let sealed = super::explanation("example.org", "Maya", true);
        assert!(sealed.contains("can\u{2019}t read it"));
    }
}
