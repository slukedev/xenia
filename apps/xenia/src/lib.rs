//! Xenia on Native Shell. The root owns the app's one engine (`engine`), which every screen reads
//! through `engine::app_store()`; the platform's services are in `platform`.

pub mod engine;
pub mod integrations;
pub mod platform;
pub mod screens;
mod shell;
pub mod theme;
pub mod ui;

use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

use crate::engine::{AppStore, Bridge};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("xenia/native")]
fn native(registry: &mut Registry) {
    integrations::push::observe();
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
    // Appearance, contrast and the core's settings as the user left them, before the first frame.
    store.restore_preferences();
    engine::follow_lifecycle(store);
    integrations::start(store);
    // One declaration everywhere: off the desktops `window()` shows its content in the app's
    // one surface. On the desktops the app draws its own title row.
    integrations::main_window().attributes(main_window_attributes()).content(move || {
        view()
            .flex_1()
            .child(shell::content(store))
            .child(screens::compose::launch_preview())
            .child(integrations::prompts())
            .child(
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

/// On desktop the main window hides the system's title bar: each column's own bar takes its
/// place, as tall as the dialect's, with the window controls centered in it. Phone dialects
/// (previewed in a desktop window) keep the system's bar above their own header.
fn main_window_attributes() -> WindowAttributes {
    let height = match untracked(theme::platform) {
        theme::Platform::MacOs => 52.0,
        theme::Platform::Windows => 48.0,
        theme::Platform::Gnome => 47.0,
        theme::Platform::Ios | theme::Platform::Android => return WindowAttributes::default(),
    };
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(height));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    attributes
}
