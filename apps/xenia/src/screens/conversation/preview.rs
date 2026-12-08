//! Debug builds only: the conversation screen over made-up rows, for screenshots and tests.
//!
//! `XENIA_PREVIEW=conversation` opens it instead of the app; `XENIA_PLATFORM` picks the dialect
//! and `XENIA_SIZE=390x844` the window. `XENIA_PREVIEW=details` shows the details page and
//! `XENIA_PREVIEW=menu` the phone's message menu.

use std::rc::Rc;
use std::sync::Arc;

use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;
use tokio::sync::mpsc;

use super::fixtures::{self, FakeBackend};
use super::{Ctx, Timeline};
use crate::engine::{AppStore, Bridge, ephemeral_options};

/// What the preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Conversation,
    Details,
    Menu,
}

pub fn requested() -> Option<Preview> {
    match std::env::var("XENIA_PREVIEW").ok()?.as_str() {
        "conversation" => Some(Preview::Conversation),
        "details" => Some(Preview::Details),
        "menu" => Some(Preview::Menu),
        _ => None,
    }
}

fn size() -> Size<Points> {
    let raw = std::env::var("XENIA_SIZE").unwrap_or_default();
    let (w, h) =
        raw.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).unwrap_or((1280.0, 800.0));
    Size { width: Points(w), height: Points(h) }
}

/// A conversation over `rows`, with `older` pages of history to load, and the fake backend
/// behind it.
pub fn context(
    store: AppStore,
    rows: Vec<xenia_core::TimelineRow>,
    older: Vec<Vec<xenia_core::TimelineRow>>,
) -> (Ctx, Rc<FakeBackend>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let timeline = Timeline::new();
    timeline.follow(rx);
    let backend = FakeBackend::new(rows, older, tx);
    let mut ctx = Ctx::new(store, fixtures::conversation(), backend.clone(), timeline, None);
    ctx.preview_name = Some("Weekend Plans".into());
    ctx.is_group = true;
    (ctx, backend)
}

/// A thread over made-up replies, when `ctx` is a preview.
pub fn thread(ctx: &Ctx, root: &str) -> Option<Ctx> {
    let name = ctx.preview_name.clone()?;
    let (tx, rx) = mpsc::unbounded_channel();
    let timeline = Timeline::new();
    timeline.follow(rx);
    let backend = FakeBackend::new(fixtures::history("t", 3), Vec::new(), tx);
    let mut t = Ctx::new(ctx.store, ctx.conversation.clone(), backend, timeline, Some(root.to_owned()));
    t.preview_name = Some(name);
    t.is_group = ctx.is_group;
    Some(t)
}

/// The preview's window.
pub fn root(which: Preview) -> impl IntoElement {
    crate::theme::install();
    let dir = std::env::temp_dir().join(format!("xenia-preview-{}", std::process::id()));
    let store = AppStore::new(Bridge::start(ephemeral_options(&dir)));
    app_window().id("main").default_size(size()).content(move || {
        let older = vec![fixtures::history("old", 20)];
        let (ctx, backend) = context(store, fixtures::sample(), older);
        backend.push_typing(&["Maya"]);
        match which {
            Preview::Conversation => {}
            Preview::Details => {
                // As a press would: after the screen is up.
                let details = ctx.details;
                spawn(async move {
                    timer(std::time::Duration::from_millis(800)).await;
                    details.set(true);
                });
            }
            Preview::Menu => {
                let lifted = ctx.lifted;
                let prepared = ctx.timeline.prepared;
                effect(move || {
                    let found = prepared.with(|p| p.0.rows.iter().find(|r| r.id == "m4").map(Arc::clone));
                    if found.is_some() && untracked(|| lifted.with(Option::is_none)) {
                        lifted.set(found);
                    }
                });
            }
        }
        view().flex_1().child(super::screen(ctx, true)).child(
            view().absolute().bottom(px(16.0)).left(px(0.0)).right(px(0.0)).items_center().child(crate::ui::toaster()),
        )
    })
}
