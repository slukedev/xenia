//! Settings that read or change the core beyond the store's own state, and how conversations
//! read: typing and link previews, names and bubbles, the Threads and Mentions buttons, storage,
//! an account's keywords, blocked people and profile photo.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountInfo, Person, XeniaError};

use super::pages::account_avatar;
use super::{SettingsNav, SettingsRoute};
use crate::engine::conversation_prefs::{
    conversation_prefs, set_bubble_color, set_bubbles_match_account, set_color_code_people,
    set_encrypted_link_previews, set_link_previews, set_mentions_button, set_threads_button, set_typing_status,
};
use crate::engine::{ActionError, AvatarSource, app_store, spawn_in};
use crate::screens::accounts::copy;
use crate::theme::{Role, TextRole, Typeset, cased, platform, tone};
use crate::ui::{
    AvatarSize, ButtonVariant, Footer, Icon, MenuEntry, avatar, button, content_row, control_row, group, icon_button,
    list_row, menu, row, spinner, status_line, swatch_picker, switch, text_field, value_row,
};

fn footer(f: impl Fn() -> &'static str + 'static) -> Footer {
    Rc::new(move || f().into())
}

/// One switch in a group of its own, with what it means under it.
fn toggle(
    title: &'static str,
    on: impl Fn() -> bool + Clone + 'static,
    set: impl Fn(bool) + 'static,
    says: impl Fn(bool) -> &'static str + 'static,
) -> AnyElement {
    let reads = on.clone();
    group(None, Some(footer(move || says(reads()))), vec![control_row(title, switch(on, title, set))]).into_element()
}

// MARK: Privacy

/// Share Typing Status, Show Link Previews and, with previews on, Previews in Encrypted
/// Conversations.
pub fn privacy_groups() -> Vec<AnyElement> {
    vec![
        toggle(
            "Share Typing Status",
            || conversation_prefs().typing_status,
            set_typing_status,
            |on| if on { "Let people see when you’re typing." } else { "People can’t see when you’re typing." },
        ),
        toggle(
            "Show Link Previews",
            || conversation_prefs().link_previews,
            set_link_previews,
            |on| {
                if on {
                    "Previews come through your server, so websites don’t see you."
                } else {
                    "Links show as plain text."
                }
            },
        ),
        when(
            || conversation_prefs().link_previews,
            || {
                toggle(
                    "Previews in Encrypted Conversations",
                    || conversation_prefs().encrypted_link_previews,
                    set_encrypted_link_previews,
                    |on| {
                        if on {
                            "Your server can see links in encrypted conversations."
                        } else {
                            "Your server never sees links in encrypted conversations."
                        }
                    },
                )
            },
        )
        .into_element(),
    ]
}

// MARK: Conversations

/// Color-Code People, my bubbles' color, and the Threads and Mentions buttons.
pub fn conversation_groups() -> Vec<AnyElement> {
    let apple = untracked(platform).is_apple();
    let bubbles: Footer = Rc::new(|| {
        if conversation_prefs().bubbles_match_account {
            "Your messages take the color of the account they’re sent from.".into()
        } else {
            "Your messages use this color in every conversation.".into()
        }
    });
    vec![
        toggle(
            "Color-Code People",
            || conversation_prefs().color_code_people,
            set_color_code_people,
            move |on| match (on, apple) {
                (true, _) => "Each person’s name gets its own color.",
                (false, true) => "Names are gray, like in Messages.",
                (false, false) => "Names are gray.",
            },
        ),
        group(
            Some("Bubbles".into()),
            Some(bubbles),
            vec![
                control_row(
                    cased("Match Account Color"),
                    switch(
                        || conversation_prefs().bubbles_match_account,
                        "Match Account Color",
                        set_bubbles_match_account,
                    ),
                ),
                when(
                    || !conversation_prefs().bubbles_match_account,
                    || {
                        content_row(swatch_picker(
                            &copy::COLOR_NAMES,
                            || conversation_prefs().bubble_color,
                            set_bubble_color,
                        ))
                    },
                )
                .into_element(),
            ],
        )
        .into_element(),
        group(
            Some("Buttons".into()),
            Some(Rc::new(|| {
                let p = conversation_prefs();
                let threads = if p.threads_button {
                    "Threads sits beside a conversation’s name."
                } else {
                    "Threads opens from a conversation’s details."
                };
                let mentions = if p.mentions_button {
                    "Mentions sits beside a group’s name."
                } else {
                    "Mentions opens from a group’s details."
                };
                format!("{threads} {mentions}").into()
            })),
            vec![
                control_row(
                    cased("Threads"),
                    switch(|| conversation_prefs().threads_button, "Threads", set_threads_button),
                ),
                control_row(
                    cased("Mentions"),
                    switch(|| conversation_prefs().mentions_button, "Mentions", set_mentions_button),
                ),
            ],
        )
        .into_element(),
    ]
}

// MARK: Pushes

/// On iOS, when pushes can't reach this device: why, and Try Again.
pub fn push_problem_group() -> AnyElement {
    use crate::integrations::push::{PushProblem, problem, retry};
    when(
        || problem().is_some(),
        || {
            let detail: Footer = Rc::new(|| match problem() {
                Some(PushProblem::ServerRefused) => "Your server didn’t respond. Try again in a moment.".into(),
                _ => "Check your connection and try again.".into(),
            });
            group(
                None,
                None,
                vec![
                    crate::ui::control_row_with(
                        cased("Only While Xenia Is Open"),
                        detail,
                        crate::ui::icon(Icon::Warning, crate::ui::IconSize::Inline).text_color(tone(Role::Warning)),
                    ),
                    row("Try Again").on_press(retry).surface(Role::Card).into_element(),
                ],
            )
        },
    )
    .into_element()
}

// MARK: Storage

/// A size as the system's file browsers show it: "None", "820 KB", "12.4 MB".
pub fn bytes(count: u64) -> String {
    if count == 0 {
        return "None".to_owned();
    }
    let units = ["bytes", "KB", "MB", "GB", "TB"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < units.len() {
        value /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{count} bytes"),
        _ if value >= 100.0 => format!("{value:.0} {}", units[unit]),
        _ => format!("{value:.1} {}", units[unit]),
    }
}

/// Measured each time Settings shows it; `None` while measuring.
#[derive(Default, Clone)]
struct StorageSize(Option<u64>);

/// Reads how much downloaded photos and files take, for the rows that show it.
pub fn measure_storage() {
    let store = app_store();
    let reply = store.storage_usage();
    spawn(async move {
        if let Ok(size) = reply.await {
            global::<StorageSize>().set(StorageSize(Some(size)));
        }
    });
}

/// The size for a row's value: "…" until measured.
pub fn storage_value() -> SharedString {
    global::<StorageSize>().with(|s| s.0).map(bytes).unwrap_or_else(|| "…".to_owned()).into()
}

/// Photos and Files, and Clear.
pub fn storage_groups() -> Vec<AnyElement> {
    let store = app_store();
    measure_storage();
    let clearing = signal(false);
    let cleared = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    let clear = move || {
        if untracked(|| clearing.get() || cleared.get()) {
            return;
        }
        clearing.set(true);
        failed.set(None);
        let reply = store.clear_media_cache();
        spawn(async move {
            let answer = reply.await;
            clearing.set(false);
            match answer {
                Ok(()) => {
                    cleared.set(true);
                    haptic(Haptic::Notification(HapticNotification::Success));
                    measure_storage();
                }
                Err(error) => failed.set(Some(copy::error(&error).into())),
            }
        });
    };
    let empty = || global::<StorageSize>().with(|s| s.0 == Some(0));
    vec![
        group(
            Some("Storage".into()),
            Some(Rc::new(|| "Photos and files download again when opened. Messages stay.".into())),
            vec![
                value_row(cased("Photos and Files"), storage_value),
                content_row(
                    button()
                        .label(move || {
                            SharedString::from(if cleared.get() { "Cleared" } else { "Clear Photos and Files" })
                        })
                        .icon(move || if cleared.get() { Icon::Check } else { Icon::Trash })
                        .variant(ButtonVariant::Secondary)
                        .loading(clearing)
                        .disabled(move || cleared.get() || empty())
                        .on_press(clear)
                        .test_id("clear-storage"),
                ),
                when(
                    move || failed.with(Option::is_some),
                    move || {
                        content_row(status_line(Icon::WarningCircle, Role::Destructive, move || {
                            failed.get().unwrap_or_default()
                        }))
                    },
                )
                .into_element(),
            ],
        )
        .into_element(),
    ]
}

// MARK: Keywords (Matrix)

/// Words that notify like a mention, from the account's push rules: every device follows them.
pub fn keywords_group(id: AccountId) -> AnyElement {
    let store = app_store();
    let words: Signal<Option<Vec<String>>> = signal(None);
    let typed = signal(String::new());
    let failed: Signal<Option<SharedString>> = signal(None);
    // Removing a word redraws the row that asked; the answer must still land.
    let owner = Owner::current();
    let load = {
        let id = id.clone();
        move || {
            let reply = store.notification_keywords(id.clone());
            spawn_in(owner, async move {
                match reply.await {
                    Ok(found) => words.set(Some(found)),
                    Err(_) => words.set(Some(Vec::new())),
                }
            });
        }
    };
    load();
    let add = {
        let id = id.clone();
        let load = load.clone();
        move |raw: String| {
            let word = raw.trim().to_owned();
            typed.set(String::new());
            let known = untracked(|| words.get()).unwrap_or_default();
            if word.is_empty() || known.iter().any(|w| w.to_lowercase() == word.to_lowercase()) {
                return;
            }
            failed.set(None);
            words.update(|w| {
                let list = w.get_or_insert_with(Vec::new);
                list.push(word.clone());
                list.sort_by_key(|w| w.to_lowercase());
            });
            let reply = store.add_notification_keyword(id.clone(), word);
            let load = load.clone();
            spawn_in(owner, async move {
                if let Err(error) = reply.await {
                    failed.set(Some(copy::error(&error).into()));
                    load();
                }
            });
        }
    };
    let remove = {
        let id = id.clone();
        Rc::new(move |word: String| {
            failed.set(None);
            words.update(|w| {
                if let Some(list) = w {
                    list.retain(|x| *x != word);
                }
            });
            let reply = store.remove_notification_keyword(id.clone(), word);
            let load = load.clone();
            spawn_in(owner, async move {
                if let Err(error) = reply.await {
                    failed.set(Some(copy::error(&error).into()));
                    load();
                }
            });
        })
    };
    let rows = dynamic(move || {
        let list = words.get().unwrap_or_default();
        let remove = remove.clone();
        view()
            .children(list.into_iter().map(move |word| {
                let remove = remove.clone();
                let gone = word.clone();
                let title: SharedString = word.clone().into();
                list_row(move || title.clone())
                    .trailing(
                        icon_button(Icon::CloseCircle, format!("Remove “{word}”"))
                            .on_press(move || remove(gone.clone())),
                    )
                    .surface(Role::Card)
                    .into_element()
            }))
            .into_element()
    });
    group(
        Some("Keywords".into()),
        Some(Rc::new(move || {
            failed.get().unwrap_or_else(|| "Get notified when a message contains these words.".into())
        })),
        vec![
            rows.into_element(),
            content_row(text_field(cased("Keyword")).placeholder(cased("Add a Keyword")).bind(
                move || typed.get(),
                move |t| typed.set(t),
                add,
            )),
        ],
    )
    .into_element()
}

// MARK: Blocked people

/// How many are blocked, per account, as last loaded: the phones' row shows it.
#[derive(Default, Clone)]
struct BlockedCounts(std::collections::HashMap<AccountId, usize>);

fn blocked_value(id: &AccountId) -> SharedString {
    global::<BlockedCounts>()
        .with(|c| c.0.get(id).copied())
        .map(|n| if n == 0 { "None".to_owned() } else { n.to_string() })
        .unwrap_or_default()
        .into()
}

/// The phones' row: Blocked People and how many, opening the list.
pub fn blocked_row(id: AccountId, nav: SettingsNav) -> AnyElement {
    let shown = id.clone();
    group(
        None,
        None,
        vec![
            row("Blocked People")
                .leading(crate::ui::row_icon(Icon::Blocked, Role::Destructive))
                .trailing(
                    text(move || blocked_value(&shown)).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)),
                )
                .chevron()
                .on_press(move || nav.push(SettingsRoute::Blocked(id.clone())))
                .surface(Role::Card)
                .into_element(),
        ],
    )
    .into_element()
}

/// The people `id` blocked, each with Unblock.
pub fn blocked_group(id: AccountId) -> AnyElement {
    let store = app_store();
    let people: Signal<Option<Result<Vec<Person>, ()>>> = signal(None);
    let unblocking: Signal<Option<String>> = signal(None);
    let failed: Signal<Option<SharedString>> = signal(None);
    let counts = global::<BlockedCounts>();
    {
        let id = id.clone();
        let reply = store.blocked_people(id.clone());
        spawn(async move {
            let answer = reply.await.map_err(|_| ());
            if let Ok(list) = &answer {
                counts.update(|c| {
                    c.0.insert(id, list.len());
                });
            }
            people.set(Some(answer));
        });
    }
    let account = id.clone();
    let unblock = Rc::new(move |person: Person| {
        let id = id.clone();
        if untracked(|| unblocking.get()).is_some() {
            return;
        }
        unblocking.set(Some(person.user_id.clone()));
        failed.set(None);
        let reply = store.unblock(id.clone(), person.user_id.clone());
        spawn(async move {
            let answer = reply.await;
            unblocking.set(None);
            match answer {
                Ok(()) => {
                    let mut left = 0;
                    people.update(|p| {
                        if let Some(Ok(list)) = p {
                            list.retain(|x| x.user_id != person.user_id);
                            left = list.len();
                        }
                    });
                    counts.update(|c| {
                        c.0.insert(id, left);
                    });
                }
                Err(error) => failed.set(Some(copy::error(&error).into())),
            }
        });
    });
    let rows = dynamic(move || match people.get() {
        None => content_row(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(text("Loading…").typeset(TextRole::Body).text_color(tone(Role::MutedForeground)).flex_1())
                .child(spinner(crate::ui::IconSize::Inline)),
        ),
        Some(Err(())) => content_row(
            text("Couldn’t load blocked people.").typeset(TextRole::Body).text_color(tone(Role::MutedForeground)),
        ),
        Some(Ok(list)) if list.is_empty() => {
            content_row(text("No one is blocked.").typeset(TextRole::Body).text_color(tone(Role::MutedForeground)))
        }
        Some(Ok(list)) => view()
            .children(list.into_iter().map(|person| {
                let unblock = unblock.clone();
                let busy = person.user_id.clone();
                let name: SharedString = person.name().into();
                let address: SharedString = person.user_id.clone().into();
                let face = avatar(person.name())
                    .size(AvatarSize::Row)
                    .color(crate::theme::person_index(&person.user_id))
                    .source(AvatarSource::of_person(&account, &person));
                list_row(move || name.clone())
                    .subtitle(move || address.clone())
                    .leading(face)
                    .trailing(
                        button()
                            .label(SharedString::from("Unblock"))
                            .variant(ButtonVariant::Secondary)
                            .loading(move || unblocking.with(|u| u.as_deref() == Some(busy.as_str())))
                            .on_press(move || unblock(person.clone())),
                    )
                    .surface(Role::Card)
                    .into_element()
            }))
            .into_element(),
    });
    group(
        Some("Blocked".into()),
        Some(Rc::new(move || {
            failed.get().unwrap_or_else(|| "Blocked people can’t message or invite you. They aren’t notified.".into())
        })),
        vec![rows.into_element()],
    )
    .into_element()
}

// MARK: Profile photo

fn photo_error(error: &ActionError) -> String {
    match error {
        ActionError::Core(XeniaError::PhotoNotAccepted { message }) if message == "unreadable" => {
            "Xenia couldn’t read that image.".to_owned()
        }
        ActionError::Core(XeniaError::PhotoNotAccepted { .. }) => {
            "Your server didn’t accept that photo. Try a smaller one.".to_owned()
        }
        other => copy::error(other),
    }
}

/// The account's photo, opening Choose Photo and Remove Photo where its network has photos.
pub fn profile_photo(account: Rc<dyn Fn() -> AccountInfo>, size: f32) -> AnyElement {
    let store = app_store();
    let first = untracked(|| account());
    let art = {
        let account = account.clone();
        move || account_avatar(&account(), AvatarSize::Points(size))
    };
    if !first.capabilities.profile_photo {
        return dynamic(art).into_element();
    }
    let id = first.id.clone();
    let working = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    // The menu is rebuilt when the photo changes, which is what these change.
    let owner = Owner::current();
    let choose = {
        let id = id.clone();
        move || {
            let id = id.clone();
            spawn_in(owner, async move {
                let mut request = nsh_core::picker::PickRequest::new(false, 1);
                request.max_dimension = Some(DevicePixels(1024));
                let Some(picked) = pick_images(request).await.into_iter().next() else { return };
                working.set(true);
                failed.set(None);
                let answer = store.set_profile_photo(id, picked.data.bytes().to_vec()).await;
                working.set(false);
                if let Err(error) = answer {
                    failed.set(Some(photo_error(&error).into()));
                }
            });
        }
    };
    let remove = move || {
        let reply = store.remove_profile_photo(id.clone());
        working.set(true);
        failed.set(None);
        spawn_in(owner, async move {
            let answer = reply.await;
            working.set(false);
            if let Err(error) = answer {
                failed.set(Some(photo_error(&error).into()));
            }
        });
    };
    let has_photo = {
        let account = account.clone();
        move || account().avatar_url.is_some()
    };
    let trigger = move || {
        view()
            .relative()
            .child(dynamic(art.clone()))
            .child(when(
                move || working.get(),
                move || {
                    view()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .items_center()
                        .justify_center()
                        .bg(tone(Role::Scrim))
                        .child(spinner(crate::ui::IconSize::Bar))
                },
            ))
            .child(
                view()
                    .absolute()
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .size(px(size * 0.32))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(tone(Role::Primary))
                    .border(px(2.0))
                    .border_color(tone(Role::GroupedBackground))
                    .child(
                        crate::ui::icon(Icon::Camera, crate::ui::IconSize::Inline)
                            .text_color(tone(Role::PrimaryForeground)),
                    ),
            )
            .accessible(true)
            .label("Profile Photo")
    };
    view()
        .items_center()
        .gap_2()
        .child(dynamic(move || {
            let mut entries = vec![MenuEntry::item(Some(Icon::Photo), "Choose Photo…", choose.clone())];
            if has_photo() {
                entries.push(MenuEntry::destructive(Some(Icon::Trash), "Remove Photo", remove.clone()));
            }
            menu(trigger(), entries).into_element()
        }))
        .child(when(
            move || failed.with(Option::is_some),
            move || status_line(Icon::WarningCircle, Role::Destructive, move || failed.get().unwrap_or_default()),
        ))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_as_file_browsers_show_them() {
        assert_eq!(bytes(0), "None");
        assert_eq!(bytes(512), "512 bytes");
        assert_eq!(bytes(820_000), "820 KB");
        assert_eq!(bytes(12_400_000), "12.4 MB");
        assert_eq!(bytes(3_000_000_000), "3.0 GB");
    }

    #[test]
    fn an_unreadable_photo_says_so() {
        let error = ActionError::Core(XeniaError::PhotoNotAccepted { message: "unreadable".into() });
        assert_eq!(photo_error(&error), "Xenia couldn’t read that image.");
    }
}
