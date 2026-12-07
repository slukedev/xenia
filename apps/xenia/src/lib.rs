//! Xenia on Native Shell. The root owns the app's one engine (`engine`), which every screen reads
//! through `engine::app_store()`; the platform's services are in `platform`.

pub mod engine;
pub mod platform;
pub mod screens;
mod shell;
pub mod theme;
pub mod ui;

use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

use crate::engine::{AppStore, Bridge};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("xenia/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// The application's root: the process's engine, its store, and the main window. With
/// `XENIA_GALLERY` set it shows the `ui` gallery instead.
#[component]
pub fn App() -> impl IntoElement {
    #[cfg(debug_assertions)]
    if let Some(which) = screens::conversation::preview::requested() {
        return screens::conversation::preview::root(which).into_element();
    }
    if screens::settings::preview_requested() {
        return screens::settings::preview_root().into_element();
    }
    if ui::gallery::requested() {
        return app_window().id("main").content(ui::gallery::gallery).into_element();
    }
    root(AppStore::new(Bridge::shared(engine::system_options))).into_element()
}

/// The root's content for `store`: what tests mount with an engine of their own.
pub fn root(store: AppStore) -> impl IntoElement {
    theme::install();
    engine::follow_lifecycle(store);
    // One declaration everywhere: off the desktops `window()` shows its content in the app's
    // one surface.
    app_window().id("main").content(move || {
        view().flex_1().child(shell::content(store)).child(
            view()
                .absolute()
                .bottom(px(16.0))
                .pb_safe_area()
                .left(px(0.0))
                .right(px(0.0))
                .items_center()
                .child(ui::toaster()),
        )
    })
}
