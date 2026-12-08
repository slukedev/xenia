//! Browse Rooms (Shift Cmd B): a server's public directory, searched as you type, each room with
//! its photo, topic and size, joined or opened in one press. An address typed in full
//! (`#room:server`, `!id:server`) can be joined even when the directory doesn't list it.

use std::time::Duration;

use nsh_core::prelude::*;
use xenia_core::{AccountId, ConversationRef, DirectoryRoom, XeniaError};

use crate::engine::{AppStore, AvatarSource, Latest, Reply, app_store};
use crate::shell::nav;
use crate::theme::{Role, TextRole, Typeset, cased, metrics, person_index, platform, tone};
use crate::ui::{
    AvatarKind, AvatarSize, ButtonVariant, Icon, IconSize, Size, avatar, button, empty_state, icon, press_row,
    search_field, select, spinner,
};

/// A pause in typing this long asks the server again.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// The accounts whose servers keep a public directory.
pub fn directory_accounts(store: AppStore) -> Vec<AccountId> {
    store.signed_in_accounts().into_iter().filter(|a| a.capabilities.public_directory).map(|a| a.id).collect()
}

/// The rooms `account`'s server lists for `query` (all of them while it's empty).
pub fn public_rooms(store: AppStore, account: AccountId, query: String) -> Reply<Vec<DirectoryRoom>> {
    let id = account.clone();
    store.call_for(account, move |m| async move {
        let matrix = m.matrix(id).ok_or(XeniaError::Unsupported)?;
        matrix.public_rooms(query).await
    })
}

/// A room address typed in full, which can be joined as it is.
pub fn typed_address(query: &str) -> Option<String> {
    let q = query.trim();
    let rest = q.strip_prefix('#').or_else(|| q.strip_prefix('!'))?;
    let (local, server) = rest.split_once(':')?;
    let fine = |s: &str| !s.is_empty() && !s.chars().any(char::is_whitespace);
    (fine(local) && fine(server)).then(|| q.to_owned())
}

/// Joins `address` on `account` (or opens it when I'm in it already), then shows it.
pub fn join(store: AppStore, account: AccountId, address: String, on_joined: impl FnOnce() + 'static) {
    let nav = nav();
    let compact = crate::shell::is_compact();
    let id = account.clone();
    let reply = store.call_for(account, move |m| async move { m.join(id, address).await });
    nav.spawn(async move {
        match reply.await {
            Ok(conversation) => {
                on_joined();
                nav.open(conversation, compact);
            }
            Err(error) => store.present(error),
        }
    });
}

#[derive(Clone, Copy)]
struct Browse {
    store: AppStore,
    account: Signal<Option<AccountId>>,
    query: Signal<String>,
    rooms: Signal<Vec<DirectoryRoom>>,
    loading: Signal<bool>,
    failed: Signal<bool>,
    /// Rooms (by id or address) being joined.
    joining: Signal<Vec<String>>,
    latest: Latest,
    wait: Stored<Option<Spawned<()>>>,
    /// The screen's: Try Again sits in a branch that loading replaces.
    owner: Owner,
}

impl Browse {
    fn load(&self, debounce: bool) {
        if let Some(wait) = self.wait.replace(None) {
            wait.cancel();
        }
        self.latest.cancel();
        let Some(account) = self.account.get_untracked() else { return };
        self.loading.set(true);
        self.failed.set(false);
        let this = *self;
        let wait = crate::engine::spawn_in(self.owner, async move {
            if debounce {
                timer(DEBOUNCE).await;
            }
            let reply = public_rooms(this.store, account, this.query.get_untracked().trim().to_owned());
            this.latest.apply(reply, move |answer| {
                match answer {
                    Ok(rooms) => this.rooms.set(rooms),
                    Err(_) => {
                        this.rooms.set(Vec::new());
                        this.failed.set(true);
                    }
                }
                this.loading.set(false);
            });
        });
        self.wait.replace(Some(wait));
    }

    fn join(&self, address: String, on_done: impl Fn() + Clone + 'static) {
        let Some(account) = self.account.get_untracked() else { return };
        if self.joining.with_untracked(|j| j.contains(&address)) {
            return;
        }
        self.joining.update(|j| j.push(address.clone()));
        let this = *self;
        let done = address.clone();
        let reply_store = self.store;
        let nav = nav();
        let compact = crate::shell::is_compact();
        let id = account.clone();
        let reply = reply_store.call_for(account, move |m| async move { m.join(id, address).await });
        nav.spawn(async move {
            let answer = reply.await;
            this.joining.update(|j| j.retain(|a| *a != done));
            match answer {
                Ok(conversation) => {
                    on_done();
                    nav.open(conversation, compact);
                }
                Err(error) => this.store.present(error),
            }
        });
    }

    fn open(&self, room: &DirectoryRoom, on_done: impl Fn() + Clone + 'static) {
        let Some(account) = self.account.get_untracked() else { return };
        on_done();
        nav().open(ConversationRef { account_id: account, id: room.id.clone() }, crate::shell::is_compact());
    }
}

/// Browse Rooms from `from`'s server, or the first account with a directory.
pub fn browse_rooms(from: Option<AccountId>, on_close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let accounts = directory_accounts(store);
    let first = from.filter(|a| accounts.contains(a)).or_else(|| accounts.first().cloned());
    let browse = Browse {
        store,
        account: signal(first),
        query: signal(String::new()),
        rooms: signal(Vec::new()),
        loading: signal(false),
        failed: signal(false),
        joining: signal(Vec::new()),
        latest: Latest::new(),
        wait: stored(None),
        owner: Owner::current(),
    };
    browse.load(false);
    let margin = untracked(metrics).margin;
    let several = accounts.len() > 1;
    let picker = several.then(|| {
        let items: Vec<(SharedString, SharedString)> = accounts
            .iter()
            .filter_map(|id| store.account(id))
            .map(|a| (SharedString::from(a.id.to_string()), SharedString::from(a.title)))
            .collect();
        let ids = accounts.clone();
        select(
            cased("Account"),
            items,
            move || browse.account.get().map(|a| SharedString::from(a.to_string())),
            move |value: Option<SharedString>| {
                let chosen = value.and_then(|v| ids.iter().find(|a| a.to_string() == v.as_str()).cloned());
                if chosen.is_some() && chosen != browse.account.get_untracked() {
                    browse.account.set(chosen);
                    browse.load(false);
                }
            },
        )
    });
    let none = accounts.is_empty();
    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("browse-rooms")
        .child(view().px(px(margin)).py_2().gap_2().child(picker).child((!none).then(|| {
            search_field(
                cased("Search Rooms"),
                move || browse.query.get(),
                move |q| {
                    browse.query.set(q);
                    browse.load(true);
                },
            )
        })))
        .child(if none {
            empty_state(Icon::Globe, cased("No Public Rooms"), None, None).into_element()
        } else {
            results(browse, on_close).into_element()
        })
}

fn results(browse: Browse, on_close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let close = on_close.clone();
    let rows = virtual_list(
        move || browse.rooms.with(Vec::len),
        move |at: Position| {
            let room = computed(move || browse.rooms.with(|r| r.get(at.index()).cloned()));
            let close = close.clone();
            dynamic(move || {
                let room = room.get();
                let close = close.clone();
                untracked(move || room.map(|room| room_row(browse, room, close)))
            })
        },
    )
    .keys(move || browse.rooms.with(|r| r.iter().map(|r| r.id.clone()).collect::<Vec<_>>()))
    .estimated_item_size(Points(68.0))
    .header(address_row(browse, on_close))
    .flex_1()
    .label("Rooms");
    view().flex_1().min_h(px(0.0)).child(rows).child(placeholder(browse))
}

/// "Join #room:server" when the words are an address the directory didn't list.
fn address_row(browse: Browse, on_close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let address = computed(move || {
        let typed = typed_address(&browse.query.get())?;
        let listed = browse
            .rooms
            .with(|r| r.iter().any(|room| room.alias.as_deref() == Some(typed.as_str()) || room.id == typed));
        (!listed).then_some(typed)
    });
    dynamic(move || {
        let address = address.get();
        let on_close = on_close.clone();
        untracked(move || {
            address.map(|address| {
                let label = format!("Join {address}");
                let pending = address.clone();
                let target = address.clone();
                press_row(
                    label.clone(),
                    move || browse.join(target.clone(), on_close.clone()),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .size(px(40.0))
                                .items_center()
                                .justify_center()
                                .child(icon(Icon::Plus, IconSize::Bar)),
                        )
                        .child(text(label).typeset(TextRole::Body).number_of_lines(1).flex_1())
                        .child(when(
                            move || browse.joining.with(|j| j.contains(&pending)),
                            || spinner(IconSize::Inline),
                        )),
                )
                .into_element()
            })
        })
    })
}

fn members(count: u64) -> String {
    if count == 1 { "1 member".into() } else { format!("{count} members") }
}

fn room_row(browse: Browse, room: DirectoryRoom, on_close: impl Fn() + Clone + 'static) -> AnyElement {
    let Some(account) = browse.account.get_untracked() else { return view().into_element() };
    let mobile = untracked(platform).is_mobile();
    let address = room.alias.clone().unwrap_or_else(|| room.id.clone());
    let label = match &room.topic {
        Some(topic) if !topic.is_empty() => format!("{}, {}, {}", room.name, topic, members(room.member_count)),
        _ => format!("{}, {}", room.name, members(room.member_count)),
    };
    let face = avatar(room.name.clone())
        .size(AvatarSize::Points(40.0))
        .kind(AvatarKind::Room)
        .color(person_index(&room.id))
        .source(AvatarSource::new(&account, room.avatar_url.as_deref()));
    let detail = room.topic.clone().filter(|t| !t.trim().is_empty());
    let action: AnyElement = if room.is_joined {
        let chosen = room.clone();
        let close = on_close.clone();
        button()
            .label("Open")
            .variant(ButtonVariant::Secondary)
            .control_size(Size::Small)
            .on_press(move || browse.open(&chosen, close.clone()))
            .into_element()
    } else if room.can_join {
        let target = address.clone();
        let pending = address.clone();
        let close = on_close.clone();
        let name = format!("Join {}", room.name);
        dynamic(move || {
            let busy = browse.joining.with(|j| j.contains(&pending));
            let target = target.clone();
            let close = close.clone();
            let name = name.clone();
            untracked(move || {
                if busy {
                    view().w(px(56.0)).items_center().child(spinner(IconSize::Inline)).into_element()
                } else {
                    button()
                        .label("Join")
                        .accessibility_label(name)
                        .variant(ButtonVariant::Primary)
                        .control_size(Size::Small)
                        .on_press(move || browse.join(target.clone(), close.clone()))
                        .into_element()
                }
            })
        })
        .into_element()
    } else {
        text(cased("Invite Only")).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground)).into_element()
    };
    let chosen = room.clone();
    let press_target = address.clone();
    let close = on_close.clone();
    let content = view()
        .flex_row()
        .items_center()
        .gap_3()
        .flex_1()
        .min_w(px(0.0))
        .child(face)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(text(room.name.clone()).typeset_weight(TextRole::Body, FontWeight::SEMIBOLD).number_of_lines(1))
                .child(detail.map(|t| {
                    text(t).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)).number_of_lines(2)
                }))
                .child(
                    text(members(room.member_count))
                        .typeset(TextRole::Footnote)
                        .tabular_nums()
                        .text_color(tone(Role::MutedForeground)),
                ),
        )
        .child(action);
    let can_join = room.can_join;
    press_row(
        label,
        move || {
            if chosen.is_joined {
                browse.open(&chosen, close.clone());
            } else if can_join {
                browse.join(press_target.clone(), close.clone());
            }
        },
        view().flex_1().min_w(px(0.0)).py(px(if mobile { 4.0 } else { 2.0 })).child(content),
    )
    .into_element()
}

/// Loading, failing, or nothing listed.
fn placeholder(browse: Browse) -> impl IntoElement {
    let state = computed(move || {
        let empty = browse.rooms.with(Vec::is_empty);
        let typed = typed_address(&browse.query.get()).is_some();
        (empty && browse.loading.get(), browse.failed.get(), empty && !browse.loading.get() && !typed)
    });
    dynamic(move || {
        let (loading, failed, empty) = state.get();
        untracked(move || {
            let shown: AnyElement = if failed {
                let retry = button()
                    .label("Try Again")
                    .variant(ButtonVariant::Secondary)
                    .on_press(move || browse.load(false))
                    .into_element();
                empty_state(Icon::Warning, cased("Can\u{2019}t Load Rooms"), None, Some(retry)).into_element()
            } else if loading {
                view().flex_1().items_center().justify_center().child(spinner(IconSize::Bar)).into_element()
            } else if empty {
                empty_state(Icon::Globe, cased("No Public Rooms"), None, None).into_element()
            } else {
                return None;
            };
            Some(view().absolute().inset_0().child(shown).into_element())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::typed_address;

    #[test]
    fn a_full_address_can_be_joined_as_typed() {
        assert_eq!(typed_address(" #rust:matrix.org ").as_deref(), Some("#rust:matrix.org"));
        assert_eq!(typed_address("!abc:example.org").as_deref(), Some("!abc:example.org"));
        for not in ["rust", "#rust", "#:matrix.org", "#rust:", "@luke:example.org", "#a b:c"] {
            assert_eq!(typed_address(not), None, "{not}");
        }
    }
}
