//! What opens over the window: the command palette, Settings where each dialect
//! puts them (their own window on the desktops, a page over the app on phones and tablets), and
//! the verification someone asked for.

use nsh_core::desktop::WindowKind;
use nsh_core::element::desktop::{OpenChange, window as app_window};
use nsh_core::prelude::*;

use super::{Nav, mounts};
use crate::engine::AppStore;
use crate::screens::{rooms, search};
use crate::theme::{cased, platform};
use crate::ui::{modal_page, palette_card};

pub fn surfaces(store: AppStore, nav: Nav) -> impl IntoElement {
    let mobile = untracked(platform).is_mobile();
    let mac = untracked(platform) == crate::theme::Platform::MacOs;
    let settings = if is_desktop() && !mobile {
        // A window of its own, as Settings are on the desktops: it keeps its place, and the
        // conversation stays usable beside it.
        app_window()
            .id("settings")
            .kind(WindowKind::Dialog)
            .parent("main")
            .title(cased("Settings"))
            .default_size(size(px(if mac { 650.0 } else { 720.0 }), px(560.0)))
            .attributes(settings_window_attributes(mac))
            .restore_bounds(true)
            .open(move || nav.settings.get())
            .on_open_change(move |e: &OpenChange| nav.settings.set(e.open))
            .content(mounts::settings)
            .into_element()
    } else {
        when(
            move || nav.settings.get(),
            move || modal_page(cased("Settings"), mounts::settings(), move || nav.settings.set(false)),
        )
        .into_element()
    };
    // Signing an account in again goes straight to its form: a small window of its own on the
    // desktops, a page over the app on phones.
    let sign_in_again = if is_desktop() && !mobile {
        app_window()
            .id("sign-in-again")
            .kind(WindowKind::Dialog)
            .parent("main")
            .title(cased("Sign In Again"))
            .default_size(size(px(460.0), px(520.0)))
            .open(move || nav.signing_in.with(Option::is_some))
            .on_open_change(move |e: &OpenChange| {
                if !e.open {
                    nav.signing_in.set(None);
                }
            })
            .content(move || {
                let account = untracked(|| nav.signing_in.get());
                account.map(|id| mounts::sign_in_again(id, move || nav.signing_in.set(None)))
            })
            .into_element()
    } else {
        dynamic(move || {
            nav.signing_in.get().map(|id| {
                untracked(move || {
                    let close = move || nav.signing_in.set(None);
                    modal_page(cased("Sign In Again"), mounts::sign_in_again(id, close), close)
                })
            })
        })
        .into_element()
    };
    let add_account = if is_desktop() && !mobile {
        app_window()
            .id("add-account")
            .kind(WindowKind::Dialog)
            .parent("main")
            .title(cased("Add Account"))
            .default_size(size(px(460.0), px(560.0)))
            .open(move || nav.adding_account.get())
            .on_open_change(move |e: &OpenChange| nav.adding_account.set(e.open))
            .content(move || {
                mounts::add_account(nav.account_route.get_untracked(), move || nav.adding_account.set(false))
            })
            .into_element()
    } else {
        when(
            move || nav.adding_account.get(),
            move || {
                let close = move || nav.adding_account.set(false);
                modal_page(cased("Add Account"), mounts::add_account(nav.account_route.get_untracked(), close), close)
            },
        )
        .into_element()
    };
    // Browse Rooms: a window of its own on the desktops, as on the Mac; a page over the app on
    // phones and tablets.
    let browse = if is_desktop() && !mobile {
        app_window()
            .id("browse-rooms")
            .kind(WindowKind::Dialog)
            .parent("main")
            .title(cased("Browse Rooms"))
            .default_size(size(px(520.0), px(600.0)))
            .restore_bounds(true)
            .open(move || nav.browsing.with(Option::is_some))
            .on_open_change(move |e: &OpenChange| {
                if !e.open {
                    nav.browsing.set(None);
                }
            })
            .content(move || {
                let from = untracked(|| nav.browsing.get()).flatten();
                rooms::browse_rooms(from, move || nav.browsing.set(None))
            })
            .into_element()
    } else {
        dynamic(move || {
            nav.browsing.get().map(|from| {
                untracked(move || {
                    let close = move || nav.browsing.set(None);
                    modal_page(cased("Browse Rooms"), rooms::browse_rooms(from, close), close)
                })
            })
        })
        .into_element()
    };
    // New Message presents itself as each dialect does (a sheet, a dialog).
    let compose = dynamic(move || {
        nav.composing
            .get()
            .map(|opening| untracked(move || mounts::new_message(opening, move |done| nav.composed(done))))
    });
    view()
        .child(sign_in_again)
        .child(add_account)
        .child(browse)
        .child(compose)
        .child(when(
            move || nav.palette.get(),
            move || {
                let close = move || nav.palette.set(false);
                palette_card("Commands", search::command_palette_panel(close), close)
            },
        ))
        .child(settings)
        .child(dynamic(move || {
            // A new request replaces the sheet; the sheet takes the request when it closes.
            store.verification().map(|request| untracked(move || mounts::verification(request)))
        }))
}

/// The Mac's Settings window keeps one width, as its own apps' do; only its height changes.
fn settings_window_attributes(mac: bool) -> nsh_core::desktop::WindowAttributes {
    let mut attributes = nsh_core::desktop::WindowAttributes::default();
    if mac {
        attributes.min_size = Some(Some(size(px(650.0), px(360.0))));
        attributes.max_size = Some(Some(size(px(650.0), px(10_000.0))));
    }
    attributes
}
