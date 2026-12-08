//! Sharing into Xenia: files from Android's share sheet and the desktops' Open With (`nsh.json`
//! `fileTypes`) open Send To, as the Apple share extension does: what's shared, an optional
//! message, the conversations newest first. Choose one and Send.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{Attachment, ConversationRef, ShareOutcome, ShareTarget, SharedItem};

use crate::engine::share::{Share, filter_targets};
use crate::engine::{AppStore, AvatarSource};
use crate::theme::{Platform, Role, TextRole, Typeset, cased, metrics, platform, tone};
use crate::ui::{
    AvatarKind, AvatarSize, ButtonVariant, Icon, IconSize, avatar, button, divider, empty_state, icon, list_row,
    modal_page, page_header_titled, search_field, show_toast, spinner, status_line, text_field,
};

/// The most files one share takes.
const MAX_FILES: usize = 32;

#[derive(Default)]
struct Incoming(Option<Vec<PathBuf>>);

/// Takes the files the system opens Xenia with, for as long as the current owner lives.
pub(crate) fn start(store: AppStore) {
    let _ = store;
    spawn(async move {
        loop {
            let files = next_open_files().await;
            if !files.is_empty() {
                offer(files);
            }
        }
    });
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("XENIA_SHARE") {
        offer(vec![PathBuf::from(path)]);
    }
}

/// Opens Send To for `files` (a later share replaces one not yet sent).
pub fn offer(files: Vec<PathBuf>) {
    super::window::show_main();
    global::<Incoming>().set(Incoming(Some(files.into_iter().take(MAX_FILES).collect())));
}

/// Send To, while files wait to be shared.
pub fn share_prompt() -> impl IntoElement {
    let incoming = global::<Incoming>();
    dynamic(move || {
        let files = incoming.with(|i| i.0.clone())?;
        Some(send_to(files, Rc::new(move || incoming.set(Incoming(None)))))
    })
}

/// What a file on disk is, for sending: its name, type and size. `None` for anything that isn't
/// a readable regular file.
pub fn describe(path: &Path) -> Option<SharedItem> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let filename = path.file_name()?.to_string_lossy().into_owned();
    let mimetype = mime_of(&filename).to_owned();
    let dims = mimetype.starts_with("image/").then(|| image::image_dimensions(path).ok()).flatten();
    Some(SharedItem::File {
        attachment: Attachment {
            path: path.to_string_lossy().into_owned(),
            filename,
            mimetype,
            size: Some(meta.len()),
            width: dims.map(|d| d.0),
            height: dims.map(|d| d.1),
            duration_ms: None,
            blurhash: None,
            caption: None,
            thumbnail_path: None,
        },
    })
}

fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// "photo.jpg", or "3 items".
pub fn shared_title(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        many => format!("{} items", many.len()),
    }
}

#[derive(Clone, PartialEq)]
enum Opened {
    Opening,
    Ready,
    SignedOut,
    Failed,
}

fn send_to(files: Vec<PathBuf>, close: Rc<dyn Fn()>) -> impl IntoElement {
    let store = crate::engine::app_store();
    let session: Stored<Option<Share>> = stored(None);
    let opened = signal(Opened::Opening);
    let targets: Signal<Rc<Vec<ShareTarget>>> = signal(Rc::new(Vec::new()));
    let items: Signal<Option<Vec<SharedItem>>> = signal(None);
    let names = signal(Vec::<String>::new());
    let selected: Signal<Option<ConversationRef>> = signal(None);
    let comment = signal(String::new());
    let query = signal(String::new());
    let sending = signal(false);
    let failure: Signal<Option<SharedString>> = signal(None);

    // The files are looked at off the UI thread.
    spawn(async move {
        let described =
            blocking(move || files.iter().filter_map(|p| describe(p)).collect::<Vec<_>>()).await.unwrap_or_default();
        names.set(
            described
                .iter()
                .map(|i| match i {
                    SharedItem::File { attachment } => attachment.filename.clone(),
                    SharedItem::Text { text } => text.clone(),
                })
                .collect(),
        );
        items.set(Some(described));
    });
    let reply = store.open_share();
    spawn(async move {
        match reply.await {
            Ok(Some(share)) => {
                let listed = store.share_targets(&share);
                session.replace(Some(share));
                let found = listed.await.unwrap_or_default();
                targets.set(Rc::new(found));
                opened.set(Opened::Ready);
            }
            Ok(None) => opened.set(Opened::SignedOut),
            Err(error) => {
                log::warn!("sharing couldn't open the accounts: {error}");
                opened.set(Opened::Failed);
            }
        }
    });

    let send = {
        let close = close.clone();
        move || {
            let (Some(share), Some(conversation), Some(shared)) =
                (session.get(), untracked(|| selected.get()), untracked(|| items.get()))
            else {
                return;
            };
            if untracked(|| sending.get()) || shared.is_empty() {
                return;
            }
            sending.set(true);
            failure.set(None);
            let name =
                untracked(|| targets.with(|t| t.iter().find(|t| same(t, &conversation)).map(|t| t.name.clone())))
                    .unwrap_or_default();
            let reply = store.send_share(&share, conversation, shared, untracked(|| comment.get()).trim().to_owned());
            let close = close.clone();
            spawn(async move {
                let answer = reply.await;
                sending.set(false);
                match answer {
                    Ok(ShareOutcome::Sent | ShareOutcome::HandedOff) => {
                        haptic(Haptic::Notification(HapticNotification::Success));
                        show_toast(format!("Sent to {name}"), Some(Icon::Check), None);
                        close();
                    }
                    Err(error) => {
                        haptic(Haptic::Notification(HapticNotification::Error));
                        failure.set(Some(crate::screens::accounts::copy::error(&error).into()));
                    }
                }
            });
        }
    };
    let send = Rc::new(send);
    let cancel = {
        let close = close.clone();
        move || {
            if !untracked(|| sending.get()) {
                close();
            }
        }
    };
    let can_send = move || {
        selected.with(Option::is_some) && items.with(|i| i.as_ref().is_some_and(|i| !i.is_empty())) && !sending.get()
    };
    let send_button = {
        let send = send.clone();
        button()
            .label(SharedString::from("Send"))
            .variant(ButtonVariant::Primary)
            .loading(sending)
            .disabled(move || !can_send())
            .on_press(move || send())
            .test_id("share-send")
    };
    let cancel_button = {
        let cancel = cancel.clone();
        button()
            .label(SharedString::from("Cancel"))
            .variant(ButtonVariant::Plain)
            .disabled(move || sending.get())
            .on_press(cancel)
    };
    let header = page_header_titled(
        text(cased("Send To")).typeset(TextRole::Headline).role(AccessibilityRole::Header),
        vec![cancel_button.into_element()],
        vec![send_button.into_element()],
    );
    let margin = untracked(metrics).margin;
    let what = view()
        .flex_row()
        .items_center()
        .gap_3()
        .px(px(margin))
        .py_3()
        .child(icon(Icon::Attach, IconSize::Inline).text_color(tone(Role::MutedForeground)))
        .child(
            text(move || {
                if items.with(Option::is_none) {
                    return "…".to_owned();
                }
                names.with(|n| {
                    if n.is_empty() {
                        "Xenia couldn’t read what you’re sharing.".to_owned()
                    } else {
                        shared_title(n)
                    }
                })
            })
            .typeset(TextRole::Body)
            .number_of_lines(1)
            .flex_1(),
        );
    let message = view().px(px(margin)).pb_2().child(
        text_field(cased("Message")).placeholder(cased("Add a message")).disabled(move || sending.get()).bind(
            move || comment.get(),
            move |typed| comment.set(typed),
            |_| {},
        ),
    );
    let problem = when(
        move || failure.with(Option::is_some),
        move || {
            view()
                .px(px(margin))
                .pb_2()
                .child(status_line(Icon::WarningCircle, Role::Destructive, move || failure.get().unwrap_or_default()))
        },
    );
    let search = view().px(px(margin)).pb_2().child(search_field(
        cased("Search Conversations"),
        move || query.get(),
        move |typed| query.set(typed),
    ));
    let shown = computed(move || Rc::new(targets.with(|t| query.with(|q| filter_targets(t, q)))));
    let several = move || store.accounts().len() > 1;
    let body = dynamic(move || match opened.get() {
        Opened::Opening => view().flex_1().items_center().justify_center().child(spinner(IconSize::Bar)).into_element(),
        Opened::SignedOut => empty_state(
            Icon::PersonCircle,
            cased("Sign In to Xenia"),
            Some("Add an account, then share again.".into()),
            None,
        )
        .into_element(),
        Opened::Failed => empty_state(
            Icon::WarningCircle,
            cased("Can’t Share Right Now"),
            Some("Xenia couldn’t open your conversations. Try again in a moment.".into()),
            None,
        )
        .into_element(),
        Opened::Ready => virtual_list(
            move || shown.with(|s| s.len()),
            move |at: Position| {
                let row = computed(move || shown.with(|s| s.get(at.index()).cloned()));
                dynamic(move || {
                    let Some(target) = row.get() else { return view().into_element() };
                    untracked(|| target_row(store, target, selected, several()))
                })
            },
        )
        .keys(move || shown.with(|s| s.iter().map(|t| format!("{}|{}", t.account_id, t.id)).collect::<Vec<_>>()))
        .estimated_item_size(Points(untracked(metrics).row + 8.0))
        .empty(empty_state(Icon::Chats, cased("No Conversations"), None, None))
        .flex_1()
        .test_id("share-targets")
        .into_element(),
    });
    let content = view()
        .flex_1()
        .child(header)
        .child(what)
        .child(message)
        .child(problem)
        .child(search)
        .child(divider(0.0))
        .child(body);
    let surface = if untracked(platform) == Platform::Ios { Role::GroupedBackground } else { Role::Background };
    modal_page("Send To", view().flex_1().bg(tone(surface)).child(content), cancel)
}

fn same(target: &ShareTarget, conversation: &ConversationRef) -> bool {
    target.account_id == conversation.account_id && target.id == conversation.id
}

fn target_row(
    store: AppStore,
    target: ShareTarget,
    selected: Signal<Option<ConversationRef>>,
    several: bool,
) -> AnyElement {
    let conversation = ConversationRef { account_id: target.account_id.clone(), id: target.id.clone() };
    let face = avatar(target.name.clone())
        .kind(if target.is_direct { AvatarKind::Person } else { AvatarKind::Room })
        .color(crate::theme::person_index(&target.avatar_seed))
        .size(AvatarSize::Row)
        .source(AvatarSource::new(&target.account_id, target.avatar_url.as_deref()));
    let name: SharedString = target.name.clone().into();
    let mut row = list_row(move || name.clone()).leading(face);
    if several {
        let account = untracked(|| store.account(&target.account_id)).map(|a| a.title).unwrap_or_default();
        row = row.subtitle(move || account.clone().into());
    }
    let mine = conversation.clone();
    let chosen = move || selected.with(|s| s.as_ref() == Some(&mine));
    let check = chosen.clone();
    row.trailing(when(check, || icon(Icon::Check, IconSize::Inline).text_color(tone(Role::AccentText))))
        .selected(chosen)
        .on_press(move || {
            haptic(Haptic::Selection);
            selected.set(Some(conversation.clone()));
        })
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_named_by_its_file_or_its_count() {
        assert_eq!(shared_title(&["photo.jpg".to_owned()]), "photo.jpg");
        assert_eq!(shared_title(&["a".to_owned(), "b".to_owned(), "c".to_owned()]), "3 items");
    }

    #[test]
    fn only_regular_files_are_shared() -> Result<(), std::io::Error> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("notes.pdf");
        std::fs::write(&file, b"%PDF-1.7")?;
        match describe(&file) {
            Some(SharedItem::File { attachment }) => {
                assert_eq!(attachment.filename, "notes.pdf");
                assert_eq!(attachment.mimetype, "application/pdf");
                assert_eq!(attachment.size, Some(8));
            }
            other => panic!("not a file: {other:?}"),
        }
        assert!(describe(dir.path()).is_none(), "a folder");
        assert!(describe(&dir.path().join("gone.png")).is_none());
        Ok(())
    }
}
