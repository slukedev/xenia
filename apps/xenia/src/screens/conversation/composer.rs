//! The message field: grows with its text; Enter sends and Shift+Enter breaks the line on the
//! desktops, a send button on phones. Replying and editing banners, mentions, attachments from
//! the pickers, a paste or a drop, typing notices and a draft kept per conversation.

use std::path::PathBuf;
use std::time::Duration;

use nsh_core::ImageData;
use nsh_core::prelude::*;
use xenia_core::{Attachment, ComposedMessage, Member, MentionRef, compose_message, mention_query};

use super::Ctx;
use super::prep::MessageItem;
use crate::engine::{ActionError, AvatarSource};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, corner, enter_motion, metrics,
    motion_tokens, platform, tone,
};
use crate::ui::{
    ButtonVariant, Icon, IconSize, MenuEntry, avatar, button, icon, icon_button, menu, message_input, show_toast,
};

/// A message being replied to.
#[derive(Debug, Clone, PartialEq)]
pub struct Replying {
    pub row_id: String,
    pub event_id: Option<String>,
    pub name: String,
    pub line: String,
}

/// A message being edited, and the draft put aside for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Editing {
    pub row_id: String,
    pub stashed: String,
}

/// A file waiting to go with the next send.
#[derive(Debug, Clone, PartialEq)]
pub struct Staged {
    pub key: u64,
    pub attachment: Attachment,
}

/// The composer's state, in the conversation's context.
#[derive(Clone, Copy)]
pub struct Composer {
    pub text: Signal<String>,
    pub replying: Signal<Option<Replying>>,
    pub editing: Signal<Option<Editing>>,
    pub mentions: Signal<Vec<MentionRef>>,
    pub staged: Signal<Vec<Staged>>,
    pub caret: Signal<usize>,
    pub members: Signal<Option<Vec<Member>>>,
    pub focus: Signal<u64>,
    /// The largest file the server takes.
    pub upload_limit: Signal<u64>,
    typing_epoch: Stored<u64>,
    typing_sent: Stored<bool>,
    draft_epoch: Stored<u64>,
    next_key: Stored<u64>,
}

impl Composer {
    pub fn new() -> Self {
        Self {
            text: signal(String::new()),
            replying: signal(None),
            editing: signal(None),
            mentions: signal(Vec::new()),
            staged: signal(Vec::new()),
            caret: signal(0),
            members: signal(None),
            focus: signal(0),
            upload_limit: signal(DEFAULT_UPLOAD_LIMIT),
            typing_epoch: stored(0),
            typing_sent: stored(false),
            draft_epoch: stored(0),
            next_key: stored(0),
        }
    }

    /// The draft to keep: the text being written, or what an edit set aside. Reading subscribes.
    pub fn draft_text(&self) -> String {
        if self.editing.with(Option::is_some) {
            self.editing.get().map(|e| e.stashed).unwrap_or_default()
        } else {
            self.text.get()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.with(|t| t.trim().is_empty()) && self.staged.with(Vec::is_empty)
    }
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Ctx {
    pub fn reply_to(&self, item: &MessageItem) {
        let m = &item.message;
        if self.composer.editing.with(Option::is_some) {
            self.cancel_edit();
        }
        let name = if m.is_own { "Yourself".to_owned() } else { m.sender_name.clone() };
        self.composer.replying.set(Some(Replying {
            row_id: m.id.clone(),
            event_id: m.event_id.clone(),
            name,
            line: super::prep::content_line(&m.content),
        }));
        self.composer.focus.update(|f| *f += 1);
    }

    pub fn start_edit(&self, item: &MessageItem) {
        let c = self.composer;
        c.replying.set(None);
        let stashed =
            if c.editing.with(Option::is_some) { untracked(|| c.editing.get()).map(|e| e.stashed) } else { None };
        let stashed = stashed.unwrap_or_else(|| c.text.get());
        let row_id = item.message.id.clone();
        c.editing.set(Some(Editing { row_id: row_id.clone(), stashed }));
        c.text.set(item.copy_text.clone().unwrap_or_default());
        c.focus.update(|f| *f += 1);
        let reply = self.backend.editable_text(row_id.clone());
        self.spawn(async move {
            if let Ok(Some(found)) = reply.await
                && c.editing.with(|e| e.as_ref().is_some_and(|e| e.row_id == row_id))
            {
                c.text.set(found.text);
                c.mentions.set(found.mentions);
            }
        });
    }

    pub fn cancel_edit(&self) {
        let c = self.composer;
        if let Some(editing) = c.editing.get() {
            c.editing.set(None);
            c.text.set(editing.stashed);
            c.mentions.set(Vec::new());
        }
    }

    /// Puts `inserted` at the caret (an emoji from the picker) and gives the field the focus.
    pub fn insert_text(&self, inserted: &str) {
        let c = self.composer;
        let text = c.text.get();
        let head = before_caret(&text, c.caret.get()).to_owned();
        let tail = text[head.len()..].to_owned();
        let caret = head.encode_utf16().count() + inserted.encode_utf16().count();
        c.text.set(format!("{head}{inserted}{tail}"));
        c.caret.set(caret);
        c.focus.update(|f| *f += 1);
        self.typed();
        self.draft_changed();
    }

    /// Edits my newest message that can be edited (Up in an empty field).
    pub fn edit_last(&self) {
        let found = self.timeline.prepared.with(|p| {
            p.0.rows.iter().rev().find_map(|r| match &r.kind {
                super::prep::RowKind::Message(m) if m.message.is_own && m.message.can_edit => Some(m.as_ref().clone()),
                _ => None,
            })
        });
        if let Some(item) = found {
            self.start_edit(&item);
        }
    }

    /// Sends what the composer holds: the field clears at once, the message shows as sending,
    /// and on failure its text comes back to an empty field, or becomes the draft when the
    /// conversation has closed meanwhile. The work runs under no screen's owner, so closing the
    /// conversation (or the composer being built again) never drops the text or the files still
    /// to go; an attachment that fails goes back to the queue.
    pub fn send(&self) {
        let c = self.composer;
        let body = c.text.get();
        let staged = c.staged.get();
        if body.trim().is_empty() && staged.is_empty() {
            return;
        }
        let mentions = c.mentions.get();
        let editing = c.editing.get();
        let reply_to = c.replying.get().and_then(|r| r.event_id);
        let left = editing.as_ref().map(|e| e.stashed.clone()).unwrap_or_default();
        batch(|| {
            c.text.set(left.clone());
            c.mentions.set(Vec::new());
            c.staged.set(Vec::new());
            c.replying.set(None);
            c.editing.set(None);
        });
        // What the field holds now is the draft: a pending save of the sent text must not win.
        c.draft_epoch.with(|e| *e += 1);
        self.save_draft_text(left);
        self.stop_typing();
        if untracked(platform).is_mobile() {
            haptic(Haptic::Impact(HapticImpact::Light));
        }
        self.scroll_to_latest(true);
        let backend = self.backend.clone();
        let store = self.store;
        let keeper = self.clone();
        Owner::detached().run(move || {
            spawn(async move {
                for item in staged {
                    match backend.send_attachment(item.attachment.clone(), reply_to.clone()).await {
                        Ok(()) => discard(item.attachment),
                        Err(error) => {
                            // Back in the queue to try again; if the composer is gone, the
                            // staged copy goes with the next launch's cleanup.
                            queue(c, item);
                            store.present(error);
                        }
                    }
                }
                if body.trim().is_empty() {
                    return;
                }
                let text = body.clone();
                let Ok(composed): Result<ComposedMessage, _> = blocking(move || compose_message(text, mentions)).await
                else {
                    return;
                };
                let answer = match editing {
                    Some(e) => backend.edit(e.row_id, composed).await,
                    None => backend.send(composed, reply_to).await,
                };
                if let Err(error) = answer {
                    keeper.restore_unsent(body);
                    if !matches!(error, ActionError::Core(xenia_core::XeniaError::UndecidedDevices { .. })) {
                        show_toast("Message not sent.", Some(Icon::WarningCircle), None);
                    }
                    store.present(error);
                }
            });
        });
    }

    /// Text that couldn't be sent: back in the field when it is there and empty, else kept as
    /// the draft so it isn't lost.
    fn restore_unsent(&self, body: String) {
        let c = self.composer;
        match c.text.try_get() {
            Some(now) if now.is_empty() => {
                c.text.try_set(body.clone());
                self.save_draft_text(body);
            }
            Some(_) => {}
            None => self.save_draft_text(body),
        }
    }

    fn stop_typing(&self) {
        let c = self.composer;
        c.typing_epoch.with(|e| *e += 1);
        if c.typing_sent.replace(false) {
            self.backend.set_typing(false);
        }
    }

    /// Typing notices: on while keys are pressed, off five seconds after the last one.
    fn typed(&self) {
        let c = self.composer;
        if c.text.with(|t| t.is_empty()) {
            self.stop_typing();
            return;
        }
        if !self.can(|caps| caps.typing) || !crate::engine::conversation_prefs::typing_status() {
            self.stop_typing();
            return;
        }
        if !c.typing_sent.replace(true) {
            self.backend.set_typing(true);
        }
        let epoch = c.typing_epoch.with(|e| {
            *e += 1;
            *e
        });
        let this = self.clone();
        self.spawn(async move {
            timer(Duration::from_secs(5)).await;
            if c.typing_epoch.with(|e| *e == epoch) {
                this.stop_typing();
            }
        });
    }

    /// Saves the draft 600 ms after the last change.
    fn draft_changed(&self) {
        let c = self.composer;
        let epoch = c.draft_epoch.with(|e| {
            *e += 1;
            *e
        });
        let this = self.clone();
        self.spawn(async move {
            timer(Duration::from_millis(600)).await;
            if c.draft_epoch.with(|e| *e == epoch) {
                this.save_draft();
            }
        });
    }

    pub fn save_draft(&self) {
        let text = untracked(|| self.composer.draft_text());
        self.save_draft_text(text);
    }

    /// Saves `text` as the draft; reads no signal, so a closing screen's cleanup can call it.
    pub fn save_draft_text(&self, text: String) {
        if self.preview_name.is_some() {
            return;
        }
        let conversation = self.conversation.clone();
        let root = self.thread_root.clone();
        drop(self.store.request(move |m| async move { m.save_draft(conversation, root, text).await }));
    }

    pub fn load_draft(&self) {
        if self.preview_name.is_some() {
            return;
        }
        let c = self.composer;
        let conversation = self.conversation.clone();
        let root = self.thread_root.clone();
        let reply = self.store.request(move |m| async move { m.load_draft(conversation, root).await });
        self.spawn(async move {
            if let Ok(Some(draft)) = reply.await
                && c.text.with(String::is_empty)
            {
                c.text.set(draft);
            }
        });
    }

    fn load_members(&self) {
        let c = self.composer;
        if c.members.with(Option::is_some) {
            return;
        }
        c.members.set(Some(Vec::new()));
        let conversation = self.conversation.clone();
        let reply = self.store.call(move |m| async move { m.members(conversation).await });
        self.spawn(async move {
            if let Ok(found) = reply.await {
                c.members.set(Some(found));
            }
        });
    }

    /// The largest file this account's server takes, learned once per composer.
    fn learn_upload_limit(&self) {
        let c = self.composer;
        let account = self.conversation.account_id.clone();
        let reply = self.store.call_for(account.clone(), move |m| async move {
            Ok::<_, xenia_core::XeniaError>(m.upload_limit(account).await)
        });
        self.spawn(async move {
            if let Ok(Some(limit)) = reply.await
                && limit > 0
            {
                c.upload_limit.try_set(limit);
            }
        });
    }

    /// Puts picked, pasted or dropped files in the queue, staging their bytes in the cache folder
    /// on a worker thread. A file over the server's limit is refused before it is copied.
    pub fn stage_files(&self, files: Vec<Incoming>) {
        if !self.can(|caps| caps.attachments) {
            show_toast(
                "This account\u{2019}s server doesn\u{2019}t accept photos or files.",
                Some(Icon::WarningCircle),
                None,
            );
            return;
        }
        let c = self.composer;
        let Some(folder) = outgoing_folder() else { return };
        let limit = untracked(|| c.upload_limit.get());
        for file in files {
            if file.len > limit {
                too_large(&file.name);
                continue;
            }
            let key = c.next_key.with(|k| {
                *k += 1;
                *k
            });
            let folder = folder.clone();
            self.spawn(async move {
                match blocking(move || write_staged(&folder, key, file)).await {
                    Ok(Some(attachment)) => queue(c, Staged { key, attachment }),
                    _ => show_toast("Xenia couldn\u{2019}t read this file.", Some(Icon::WarningCircle), None),
                }
            });
        }
    }

    /// Stages files that are already on disk (a drop, files copied in a file manager), refusing
    /// one over the server's limit before reading it.
    pub fn stage_paths(&self, paths: Vec<PathBuf>) {
        if !self.can(|caps| caps.attachments) {
            return;
        }
        let c = self.composer;
        let limit = untracked(|| c.upload_limit.get());
        for path in paths {
            let key = c.next_key.with(|k| {
                *k += 1;
                *k
            });
            self.spawn(async move {
                let checked = blocking(move || {
                    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if len > limit { Err(path) } else { Ok(describe(&path, None)) }
                })
                .await;
                match checked {
                    Ok(Ok(Some(attachment))) => queue(c, Staged { key, attachment }),
                    Ok(Err(path)) => {
                        too_large(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                    }
                    _ => {}
                }
            });
        }
    }
}

/// A file handed to the composer: its bytes, owned (a paste) or shared with the platform (a pick
/// or a drop), copied to the staging folder on a worker thread.
pub struct Incoming {
    pub name: String,
    pub mime: String,
    pub len: u64,
    pub data: Payload,
}

pub enum Payload {
    Owned(Vec<u8>),
    Shared(ImageData),
}

impl Payload {
    fn bytes(&self) -> &[u8] {
        match self {
            Payload::Owned(b) => b,
            Payload::Shared(d) => d.bytes(),
        }
    }
}

/// Adds `item` to the queue, or removes its staged copy when the composer is gone.
fn queue(c: Composer, item: Staged) {
    match c.staged.try_get() {
        Some(mut queue) => {
            queue.push(item);
            c.staged.try_set(queue);
        }
        None => discard(item.attachment),
    }
}

/// The server's limit when it doesn't say one: 100 MB.
pub const DEFAULT_UPLOAD_LIMIT: u64 = 100 * 1000 * 1000;

fn too_large(name: &str) {
    let name = super::files::display_name(name);
    show_toast(format!("{name} is too large to send."), Some(Icon::WarningCircle), None);
}

/// Staged copies left by an earlier run (one that quit while a file waited) go the first time
/// this run stages one.
fn clear_outgoing_once(folder: &std::path::Path) {
    static CLEARED: std::sync::Once = std::sync::Once::new();
    CLEARED.call_once(|| {
        let _ = std::fs::remove_dir_all(folder);
    });
}

fn outgoing_folder() -> Option<PathBuf> {
    crate::platform::StoragePaths::for_app(data_dir()).ok().map(|p| p.cache.join("outgoing"))
}

fn write_staged(folder: &std::path::Path, key: u64, file: Incoming) -> Option<Attachment> {
    clear_outgoing_once(folder);
    std::fs::create_dir_all(folder).ok()?;
    let safe: String = file.name.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '\0')).take(120).collect();
    let safe = if safe.trim().is_empty() { "Pasted File".to_owned() } else { safe };
    let path = folder.join(format!("{key}-{safe}"));
    std::fs::write(&path, file.data.bytes()).ok()?;
    describe(&path, Some((safe, file.mime)))
}

/// The attachment record for the file at `path`: its type, size and, for photos, dimensions.
fn describe(path: &std::path::Path, named: Option<(String, String)>) -> Option<Attachment> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let filename =
        named.as_ref().map(|n| n.0.clone()).or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))?;
    let mimetype = named.map(|n| n.1).filter(|m| !m.is_empty()).unwrap_or_else(|| guess_mime(&filename).to_owned());
    let dims = mimetype.starts_with("image/").then(|| image::image_dimensions(path).ok()).flatten();
    Some(Attachment {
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
    })
}

fn guess_mime(name: &str) -> &'static str {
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

/// A staged copy Xenia made is removed once it went; the user's own files are never touched.
fn discard(attachment: Attachment) {
    let path = PathBuf::from(attachment.path);
    let Some(folder) = outgoing_folder() else { return };
    if path.starts_with(&folder) {
        drop(blocking(move || std::fs::remove_file(path)));
    }
}

/// Up to six people whose name starts with what follows the "@" being typed.
fn suggestions(members: &[Member], query: &str) -> Vec<Member> {
    let q = query.to_lowercase();
    members
        .iter()
        .filter(|m| !m.is_you)
        .filter(|m| {
            m.name.to_lowercase().split_whitespace().any(|w| w.starts_with(&q))
                || m.user_id.trim_start_matches('@').to_lowercase().starts_with(&q)
        })
        .take(6)
        .cloned()
        .collect()
}

/// `text` up to `caret`, counted in UTF-16 units as the field reports.
fn before_caret(text: &str, caret: usize) -> &str {
    let mut units = 0;
    for (i, ch) in text.char_indices() {
        if units >= caret {
            return &text[..i];
        }
        units += ch.len_utf16();
    }
    text
}

fn insert_mention(ctx: &Ctx, member: &Member) {
    let c = ctx.composer;
    let text = c.text.get();
    let caret = c.caret.get();
    let head = before_caret(&text, caret);
    let Some(at) = head.rfind('@') else { return };
    let tail = &text[head.len()..];
    let next = format!("{}@{} {}", &text[..at], member.name, tail);
    let new_caret = (text[..at].encode_utf16().count() + member.name.encode_utf16().count() + 2) as u32;
    c.mentions.update(|m| m.push(MentionRef { user_id: member.user_id.clone(), name: member.name.clone() }));
    c.text.set(next);
    c.caret.set(new_caret as usize);
}

/// The composer, under the timeline.
pub fn composer(ctx: &Ctx) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    let c = ctx.composer;
    let mobile = p.is_mobile();
    let send_ctx = ctx.clone();
    let key_ctx = ctx.clone();
    let change_ctx = ctx.clone();
    let paste_ctx = ctx.clone();
    let query = computed(move || c.text.with(|t| mention_query(before_caret(t, c.caret.get())).map(|q| q.to_owned())));
    let mention_ctx = ctx.clone();
    effect(move || {
        if query.with(Option::is_some) {
            untracked(|| mention_ctx.load_members());
        }
    });
    let shown = computed(move || match query.get() {
        Some(q) => c.members.with(|m| m.as_deref().map(|m| suggestions(m, &q)).unwrap_or_default()),
        None => Vec::new(),
    });
    let name = if ctx.in_thread { "Reply" } else { "Message" };
    let field = message_input(name);
    // The account shows only where it matters: the same person reached from several accounts.
    let field = match shared_contact_account(ctx) {
        Some(title) => field.placeholder(format!("{name} \u{b7} {title}")),
        None => field,
    };
    let field = field
        .value(move || c.text.get())
        .selected_range(move || {
            let n = c.caret.get() as u32;
            (n, n)
        })
        .on_change(move |t: &str| {
            c.text.set(t.to_owned());
            change_ctx.typed();
            change_ctx.draft_changed();
        })
        .on_selection_change(move |s: &Selection| c.caret.set(s.end as usize))
        .on_submit(move |_: &str| send_ctx.send())
        .on_key_press(move |key: &str| match key {
            "ArrowUp" if c.text.with(String::is_empty) && c.editing.with(Option::is_none) => key_ctx.edit_last(),
            "Escape" => {
                if c.editing.with(Option::is_some) {
                    key_ctx.cancel_edit();
                } else {
                    c.replying.set(None);
                }
            }
            _ => {}
        })
        .paste_max_size(move || c.upload_limit.get())
        .on_paste(move |e: &PasteEvent| {
            for f in &e.too_large {
                too_large(&f.name);
            }
            if !e.files.is_empty() {
                paste_ctx.stage_files(
                    e.files
                        .iter()
                        .map(|f| Incoming {
                            name: f.name.clone(),
                            mime: f.mime.clone(),
                            len: f.len,
                            data: Payload::Owned(f.data.clone()),
                        })
                        .collect(),
                );
            } else if !e.uris.is_empty() {
                paste_ctx.stage_paths(e.uris.iter().filter_map(|u| file_path(u)).collect());
            } else if e.text.is_empty() && e.too_large.is_empty() {
                // An image copied with no file behind it (a screenshot to the clipboard).
                paste_image(&paste_ctx);
            }
        });
    let focused = signal(false);
    let field = field.on_focus(move |_: &()| focused.set(true)).on_blur(move |_: &()| focused.set(false));
    let up_ctx = ctx.clone();
    // Up edits my last message only from an empty, focused field; the binding comes and goes
    // with that, not with each keystroke.
    let up_ready = computed(move || focused.get() && c.text.with(String::is_empty) && c.editing.with(Option::is_none));
    let up_binding = when(
        move || up_ready.get(),
        move || {
            let up = up_ctx.clone();
            on_key_with(
                "up",
                KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() },
                move |_| up.edit_last(),
            );
            view().absolute().into_element()
        },
    );
    // Tab takes the first suggested person, as the field's list shows it highlighted.
    let tab_ctx = ctx.clone();
    let tab_binding = when(
        move || shown.with(|s| !s.is_empty()),
        move || {
            let ctx = tab_ctx.clone();
            on_key_with(
                "tab",
                KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() },
                move |_| {
                    if let Some(first) = untracked(|| shown.get()).into_iter().next() {
                        insert_mention(&ctx, &first);
                    }
                },
            );
            view().absolute().into_element()
        },
    );
    let field_ref = element_ref();
    effect(move || {
        if c.focus.get() > 0 {
            field_ref.focus();
        }
    });
    let send_now = ctx.clone();
    let can_send = move || !c.is_empty();
    // On the desktops an empty field offers emoji where Send will be, as Messages on the Mac.
    let emoji_open = signal(false);
    let emoji_button = when(
        move || !mobile && !can_send(),
        move || icon_button(Icon::Emoji, "Emoji").on_press(move || emoji_open.set(true)).into_element(),
    );
    let emoji_ctx = ctx.clone();
    let emoji_picker = when(
        move || emoji_open.get(),
        move || {
            let ctx = emoji_ctx.clone();
            let close = move || emoji_open.set(false);
            let card = view().flex_1().items_center().justify_center().child(
                view()
                    .py_2()
                    .rounded(corner(RadiusRole::Popup))
                    .bg(tone(Role::Popover))
                    .text_color(tone(Role::PopoverForeground))
                    .shadow_xl()
                    .child(crate::ui::emoji_picker(
                        move |emoji| {
                            ctx.insert_text(&emoji);
                            emoji_open.set(false);
                        },
                        close,
                    )),
            );
            crate::ui::lifted("Emoji", crate::ui::Backdrop::Dim, card, close).into_element()
        },
    );
    // iOS shows Send once there is something to send, as Messages does; Android keeps it in
    // place, plainly unavailable until then.
    let keeps_send = p == Platform::Android;
    let send_button = when(
        move || keeps_send || can_send(),
        move || {
            let s = send_now.clone();
            let sending = motion().entering(enter_motion(MotionDuration::Base, 0.0, true));
            view()
                .bind_motion(&sending)
                .child(
                    button()
                        .icon(if c.editing.with(Option::is_some) { Icon::Check } else { Icon::ArrowUp })
                        .variant(move || if can_send() { ButtonVariant::Primary } else { ButtonVariant::Secondary })
                        .accessibility_label(if c.editing.with(Option::is_some) { "Save" } else { "Send" })
                        .disabled(move || !can_send())
                        .on_press(move || s.send()),
                )
                .into_element()
        },
    );
    let attach_ctx = ctx.clone();
    let attaches = ctx.can(|caps| caps.attachments);
    let polls = ctx.can(|caps| caps.polls) && !ctx.in_thread;
    let attach = (attaches || polls).then(|| {
        let photos = attach_ctx.clone();
        let files = attach_ctx.clone();
        let mut entries = Vec::new();
        if attaches {
            entries.push(MenuEntry::item(Some(Icon::Photo), "Photos & Videos", move || pick(&photos, true)));
            entries.push(MenuEntry::item(Some(Icon::File), "Files", move || pick(&files, false)));
        }
        if polls {
            let creating = attach_ctx.creating_poll;
            entries.push(MenuEntry::item(Some(Icon::Poll), "Poll", move || creating.set(true)));
        }
        menu(icon_button(Icon::Plus, "Attach"), entries)
    });
    ctx.learn_upload_limit();
    keep_staged_tidy(c);
    let glass = p == Platform::Ios;
    let bar = view()
        .gap_1()
        .px(px(m.margin.min(12.0)))
        .pt_1()
        .pb_2()
        .child(mention_list(ctx, shown))
        .child(banners(ctx))
        .child(staged_row(ctx))
        .child(
            view()
                .flex_row()
                .items_end()
                .gap_2()
                .child(attach)
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .items_end()
                        .rounded(move || {
                            if p.is_apple() || p == Platform::Android {
                                px(22.0).into()
                            } else {
                                corner(RadiusRole::Field)()
                            }
                        })
                        .bg(tone(match p {
                            Platform::Ios => Role::GlassTint,
                            Platform::Android => Role::Layer,
                            Platform::Windows | Platform::MacOs => Role::Background,
                            _ => Role::Secondary,
                        }))
                        .when(glass, |v| v.glass_effect(nsh_core::GlassEffect::Regular))
                        .when(matches!(p, Platform::Windows | Platform::MacOs | Platform::Ios), |v| {
                            v.border_1().border_color(tone(Role::Input))
                        })
                        .moves_colors(MotionDuration::Instant, Ease::Move)
                        .child(field.element_ref(&field_ref))
                        .child(up_binding)
                        .child(tab_binding),
                )
                .child(emoji_button)
                .child(send_button),
        );
    view().pb_safe_area().child(bar).child(emoji_picker)
}

/// The local path of a `file:` URL from a drop or a paste; anything else is no file.
fn file_path(uri: &str) -> Option<PathBuf> {
    let parsed = url::Url::parse(uri).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    parsed.to_file_path().ok()
}

/// Bytes of a `data:` URL in base64, as the clipboard hands an image over.
fn data_url_bytes(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (head, body) = rest.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    Some((mime.to_owned(), base64_decode(body)?))
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let clean: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=').collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n = 0_u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// The clipboard's image, when a paste brought no file and no text.
fn paste_image(host: &Ctx) {
    let ctx = host.clone();
    let limit = untracked(|| ctx.composer.upload_limit.get());
    host.spawn(async move {
        let Some(found) = clipboard_image().await else { return };
        let decoded = blocking(move || data_url_bytes(&found.url)).await;
        let Ok(Some((mime, bytes))) = decoded else { return };
        if bytes.len() as u64 > limit {
            too_large("Pasted Image");
            return;
        }
        let ext = match mime.as_str() {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let len = bytes.len() as u64;
        ctx.stage_files(vec![Incoming { name: format!("Pasted Image.{ext}"), mime, len, data: Payload::Owned(bytes) }]);
    });
}

/// Files still waiting when the composer goes (the conversation closed) are removed from the
/// staging folder; ones being sent are removed by their send.
fn keep_staged_tidy(c: Composer) {
    let waiting = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Attachment>::new()));
    let mirror = waiting.clone();
    effect(move || {
        let now = c.staged.with(|s| s.iter().map(|x| x.attachment.clone()).collect::<Vec<_>>());
        mirror.replace(now);
    });
    cleanup(move || {
        for attachment in waiting.take() {
            discard(attachment);
        }
    });
}

/// The files Xenia was handed by a drop.
pub fn dropped(ctx: &Ctx, e: &FileDropEvent) {
    if !e.files.is_empty() {
        ctx.stage_files(e.files.iter().map(shared).collect());
    }
    let paths: Vec<PathBuf> = e.uris.iter().filter_map(|u| file_path(u)).collect();
    if !paths.is_empty() {
        ctx.stage_paths(paths);
    }
}

fn pick(host: &Ctx, images: bool) {
    let ctx = host.clone();
    host.spawn(async move {
        let limit = untracked(|| ctx.composer.upload_limit.get());
        let files = if images {
            let mut request = nsh_core::picker::PickRequest::default();
            request.limit = 10;
            pick_images(request).await
        } else {
            let mut request = nsh_core::picker::FilePickRequest::default();
            request.limit = 10;
            request.max_size = Some(limit);
            pick_files(request).await
        };
        let (read, unread): (Vec<_>, Vec<_>) =
            files.into_iter().partition(|f| f.status == nsh_core::picker::PickedStatus::Read);
        for f in &unread {
            too_large(&f.name);
        }
        if !read.is_empty() {
            ctx.stage_files(read.iter().map(shared).collect());
        }
    });
}

/// A picked or dropped file, its bytes shared with the platform until a worker copies them.
fn shared(f: &nsh_core::picker::PickedFile) -> Incoming {
    Incoming {
        name: f.name.clone(),
        mime: f.mime.clone(),
        len: f.len.max(f.data.len() as u64),
        data: Payload::Shared(f.data.clone()),
    }
}

fn banners(ctx: &Ctx) -> impl IntoElement {
    let c = ctx.composer;
    let cancel = ctx.clone();
    let m = untracked(motion_tokens);
    dynamic(move || {
        let (title, line, editing) = if c.editing.with(Option::is_some) {
            ("Editing Message".to_owned(), String::new(), true)
        } else {
            let r = c.replying.get()?;
            (format!("Replying to {}", r.name), r.line, false)
        };
        let cancel = cancel.clone();
        // Escape drops the reply or the edit, from the field too.
        let escape = cancel.clone();
        on_key_with(
            "escape",
            KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() },
            move |_| {
                if editing {
                    escape.cancel_edit();
                } else {
                    c.replying.set(None);
                }
            },
        );
        let arrive = motion().entering(enter_motion(MotionDuration::Base, m.distance(0), false));
        Some(
            view()
                .bind_motion(&arrive)
                .flex_row()
                .items_center()
                .gap_2()
                .pl_3()
                .pr_1()
                .py_1()
                .rounded(corner(RadiusRole::Card))
                .bg(tone(Role::Layer))
                .child(
                    icon(if editing { Icon::Edit } else { Icon::Reply }, IconSize::Inline)
                        .text_color(tone(Role::AccentText)),
                )
                .child(
                    view().flex_1().child(text(title).typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD)).child(
                        (!line.is_empty()).then(|| {
                            text(line)
                                .typeset(TextRole::Footnote)
                                .number_of_lines(1)
                                .text_color(tone(Role::MutedForeground))
                        }),
                    ),
                )
                .child(icon_button(Icon::Close, if editing { "Cancel Editing" } else { "Cancel Reply" }).on_press(
                    move || {
                        if editing {
                            cancel.cancel_edit();
                        } else {
                            c.replying.set(None);
                        }
                    },
                )),
        )
    })
}

fn staged_row(ctx: &Ctx) -> impl IntoElement {
    let c = ctx.composer;
    when(
        move || c.staged.with(|s| !s.is_empty()),
        move || {
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(each(
                    move || c.staged.get(),
                    |s| s.key,
                    move |s, _| {
                        let s = s.get();
                        let key = s.key;
                        let name = s.attachment.filename.clone();
                        let glyph = if s.attachment.mimetype.starts_with("image/") {
                            Icon::Photo
                        } else if s.attachment.mimetype.starts_with("video/") {
                            Icon::Video
                        } else {
                            Icon::File
                        };
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pl_2()
                            .rounded(corner(RadiusRole::Control))
                            .bg(tone(Role::Layer))
                            .child(icon(glyph, IconSize::Inline))
                            .child(text(name.clone()).typeset(TextRole::Footnote).number_of_lines(1).max_w(px(160.0)))
                            .child(icon_button(Icon::Close, format!("Remove {name}")).on_press(move || {
                                c.staged.update(|s| {
                                    if let Some(i) = s.iter().position(|x| x.key == key) {
                                        discard(s.remove(i).attachment);
                                    }
                                })
                            }))
                    },
                ))
                .into_element()
        },
    )
}

/// The account's title when this is a chat with someone also in a chat on another account, so
/// the field says which one sends ("Message · Work").
fn shared_contact_account(ctx: &Ctx) -> Option<String> {
    let store = ctx.store;
    if !untracked(|| store.has_several_accounts()) {
        return None;
    }
    let here = untracked(|| store.conversation(&ctx.conversation))?;
    if !here.is_dm {
        return None;
    }
    let elsewhere = untracked(|| store.directory())
        .0
        .newest_first()
        .into_iter()
        .any(|c| c.is_dm && c.account_id != here.account_id && c.name == here.name);
    if !elsewhere {
        return None;
    }
    untracked(|| store.account(&here.account_id)).map(|a| a.title)
}

fn mention_list(ctx: &Ctx, shown: Memo<Vec<Member>>) -> impl IntoElement {
    let pick_ctx = ctx.clone();
    let account = ctx.conversation.account_id.clone();
    when(
        move || shown.with(|s| !s.is_empty()),
        move || {
            let pick_ctx = pick_ctx.clone();
            let account = account.clone();
            view()
                .rounded(corner(RadiusRole::Popup))
                .bg(tone(Role::Popover))
                .shadow_md()
                .py_1()
                .role(AccessibilityRole::List)
                .label("Mentions")
                .child(each(
                    move || shown.get(),
                    |m| m.user_id.clone(),
                    move |member, _| {
                        let member = member.get();
                        let ctx = pick_ctx.clone();
                        let chosen = member.clone();
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .min_h(px(40.0))
                            .hover(|s| s.bg(tone(Role::Hover)))
                            .active(|s| s.bg(tone(Role::Pressed)))
                            .moves_colors(MotionDuration::Instant, Ease::Move)
                            .role(AccessibilityRole::Button)
                            .on_press(move || insert_mention(&ctx, &chosen))
                            .child(
                                avatar(member.name.clone())
                                    .size(crate::ui::AvatarSize::Points(24.0))
                                    .source(AvatarSource::new(&account, member.avatar_url.as_deref())),
                            )
                            .child(text(member.name.clone()).typeset(TextRole::Body).number_of_lines(1).flex_1())
                            .child(
                                text(member.user_id.clone())
                                    .typeset(TextRole::Footnote)
                                    .number_of_lines(1)
                                    .text_color(tone(Role::MutedForeground)),
                            )
                    },
                ))
                .into_element()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{base64_decode, data_url_bytes, file_path};

    #[test]
    fn only_file_urls_name_files() {
        #[cfg(unix)]
        assert_eq!(file_path("file:///tmp/a%20b%C3%A9.txt"), Some("/tmp/a b\u{e9}.txt".into()));
        assert_eq!(file_path("https://example.org/a"), None);
        assert_eq!(file_path("/etc/passwd"), None);
        assert_eq!(file_path("smb://server/share/a"), None);
    }

    #[test]
    fn clipboard_images_decode() {
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ"), Some(b"hello world".to_vec()));
        assert_eq!(base64_decode("a"), None);
        assert_eq!(base64_decode("@@@@"), None);
        assert_eq!(data_url_bytes("data:image/png;base64,iVBO"), Some(("image/png".into(), vec![0x89, 0x50, 0x4e])));
        assert_eq!(data_url_bytes("data:text/plain,hi"), None);
        assert_eq!(data_url_bytes("https://example.org/a.png"), None);
    }
}
