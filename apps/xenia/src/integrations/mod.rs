//! Xenia's part in each platform, through NSH: banners for new messages, the unread count on the
//! app's icon, the Windows tray, opening at login, `matrix:` and `xmpp:` links from other apps,
//! and the main window coming back from the Dock or the tray.
//!
//! The screens hear what these ask for through [`on_request`].

pub mod badge;
pub mod links;
pub mod login_item;
pub mod notifications;
pub mod push;
mod requests;
pub mod share;
mod tray;
pub mod window;

pub use links::open_link;
pub use requests::{Request, on_request};
pub use window::main_window;

use std::future::Future;

use nsh_core::prelude::*;

use crate::engine::AppStore;

/// The owner integrations run their work under: the root's, which lives as long as the app,
/// unlike an effect's run or a dialog's button.
#[derive(Default)]
struct RootOwner(Option<Owner>);

/// Starts every integration for `store`, for as long as the current owner lives. Once, from the
/// root, outside its windows: banners and the badge keep going with no window open.
pub fn start(store: AppStore) {
    global::<RootOwner>().set(RootOwner(Some(Owner::current())));
    window::start();
    notifications::start(store);
    badge::start(store);
    links::start(store);
    tray::start(store);
    push::start(store);
    share::start(store);
}

/// What the platform asks the person: a link's question, Send To for shared files.
pub fn prompts() -> impl IntoElement {
    view().child(links::prompts()).child(share::share_prompt())
}

/// Runs `work` under the root's owner, so a rerun effect or a closed dialog doesn't end it.
pub(crate) fn run_task(work: impl Future<Output = ()> + 'static) {
    match global::<RootOwner>().with_untracked(|r| r.0) {
        Some(owner) => owner.run(|| drop(spawn(work))),
        None => drop(spawn(work)),
    }
}
