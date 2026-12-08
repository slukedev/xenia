//! New Message's screen: the header rows, the suggestions under them and the message field,
//! in each platform's presentation.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::dialog;
use nsh_core::prelude::*;
use xenia_core::{AccountInfo, ConversationRef, XeniaError};

use super::model::{Compose, Recipient, Start};
use super::services::Services;
use super::{Opening, copy};
use crate::engine::{ActionError, AvatarSource};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, cased, corner, enter_motion, metrics,
    motion_tokens, platform, tone, type_spec,
};
use crate::ui::{
    AvatarSize, ButtonVariant, Icon, IconSize, Size, avatar, bare_input, button, divider, empty_state, header_margin,
    icon_button, list_row, message_input, select, spinner, token,
};

/// Typing settles this long before the directory is asked, and the To line before an existing
/// conversation is looked for, so a burst of keys asks once.
const SETTLE: Duration = Duration::from_millis(250);

type Done = Rc<dyn Fn(Option<ConversationRef>)>;

/// What every part of the screen shares.
#[derive(Clone)]
struct Ctx {
    state: Signal<Compose>,
    services: Services,
    done: Done,
    /// It ended: Escape reaching both the field and the dialog ends it once.
    ended: Stored<bool>,
    to_field: ElementRef,
    name_field: ElementRef,
    message_field: ElementRef,
    shake: Motion,
}

impl Ctx {
    fn read<R>(&self, f: impl FnOnce(&Compose) -> R) -> R {
        self.state.with(f)
    }

    fn edit<R>(&self, f: impl FnOnce(&mut Compose) -> R) -> R {
        let mut out = None;
        self.state.update(|c| out = Some(f(c)));
        out.unwrap_or_else(|| unreachable!("update runs its closure"))
    }

    fn cancel(&self) {
        self.finish(None);
    }

    fn finish(&self, conversation: Option<ConversationRef>) {
        if !self.ended.replace(true) {
            (self.done)(conversation);
        }
    }

    /// Return in the To line: who's typed becomes a token; with nothing typed, on to the name
    /// or the message.
    fn submit_to(&self) {
        if self.read(|c| c.query.trim().is_empty()) {
            if self.read(|c| !c.recipients.is_empty()) {
                if self.read(|c| c.shows_group_name() && c.group_name.is_empty()) {
                    self.name_field.focus();
                } else {
                    self.message_field.focus();
                }
            }
            return;
        }
        if self.edit(Compose::commit) {
            haptic(Haptic::Selection);
        }
        self.to_field.focus();
    }

    fn send(&self) {
        let Some(start) = self.edit(Compose::begin_send) else { return };
        let ctx = self.clone();
        spawn(async move {
            match ctx.run(start).await {
                Ok(conversation) => {
                    ctx.edit(|c| c.sending = false);
                    ctx.finish(Some(conversation));
                }
                Err(error) => {
                    ctx.edit(|c| c.failed(error_text(&error)));
                    haptic(Haptic::Notification(HapticNotification::Error));
                    let _ = ctx.shake.play(shake());
                }
            }
        });
    }

    async fn run(&self, start: Start) -> Result<ConversationRef, ActionError> {
        match start {
            Start::Into { conversation, message } => {
                if let Some(message) = message {
                    self.services.send(conversation.clone(), message).await?;
                }
                Ok(conversation)
            }
            Start::New { account, people, name, message, target } => {
                let (conversation, sent) = self.services.start(account, people, name, message.clone()).await?;
                self.edit(|c| c.made(target, conversation.clone()));
                if let (false, Some(message)) = (sent, message) {
                    self.services.send(conversation.clone(), message).await?;
                }
                Ok(conversation)
            }
        }
    }
}

fn error_text(error: &ActionError) -> String {
    match error {
        ActionError::Core(XeniaError::Unsupported) => copy::NO_GROUP_SERVICE.to_owned(),
        other => crate::screens::accounts::copy::error(other),
    }
}

/// The error line's nudge when a send fails: a few points left and right, settling.
fn shake() -> MotionSpec {
    let m = untracked(motion_tokens);
    MotionSpec::new(KeyframeTiming::new(m.ms(MotionDuration::Slow)).easing(m.easing(crate::theme::Ease::Move)))
        .values(MotionChannel::TranslateX, [0.0, -7.0, 6.0, -3.0, 0.0])
}

pub(super) fn screen(
    services: Services,
    accounts: Rc<dyn Fn() -> Vec<AccountInfo>>,
    known: Signal<Vec<Recipient>>,
    opening: Opening,
    done: Done,
) -> AnyElement {
    let mut start = Compose::new(untracked(|| accounts()), opening.from.as_ref(), opening.as_group);
    start.known = known.get_untracked();
    for address in &opening.to {
        start.set_query(&format!("{address},"));
    }
    start.group_name = opening.group_name.clone();
    start.set_query(&opening.query);
    let ctx = Ctx {
        state: signal(start),
        services,
        done,
        ended: stored(false),
        to_field: element_ref(),
        name_field: element_ref(),
        message_field: element_ref(),
        shake: motion(),
    };
    follow_accounts(&ctx, accounts);
    follow_known(&ctx, known);
    search_directory(&ctx);
    find_existing(&ctx);
    name_typed(&ctx);
    // Both while typing: Cmd/Ctrl+Return starts it; Escape closes the + list, else ends it (a
    // popup open over the screen takes Escape first).
    let always = || KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
    let send = ctx.clone();
    on_key_with("mod+enter", always(), move |_| send.send());
    let escape = ctx.clone();
    on_key_with("escape", always(), move |_| {
        if escape.read(|c| c.browsing) {
            escape.edit(|c| c.browsing = false);
        } else {
            escape.cancel();
        }
    });
    let title = SharedString::from(cased(if opening.as_group { copy::NEW_GROUP } else { copy::NEW_MESSAGE }));
    present(&ctx, title.clone(), body(&ctx, title))
}

// MARK: Work off the screen

fn follow_accounts(ctx: &Ctx, accounts: Rc<dyn Fn() -> Vec<AccountInfo>>) {
    let state = ctx.state;
    effect(move || {
        let now = accounts();
        state.update(|c| c.update_accounts(now));
    });
}

/// The people already chatted with, when the sorting off the UI thread hands them over. Rows
/// keep their identity: the suggestions are keyed by person.
fn follow_known(ctx: &Ctx, known: Signal<Vec<Recipient>>) {
    let state = ctx.state;
    let first = stored(true);
    effect(move || {
        let people = known.get();
        if first.replace(false) {
            return;
        }
        state.update(|c| c.known = people);
    });
}

/// The From account's directory, a moment after typing stops. An answer for words that are no
/// longer typed is dropped (`Compose::searched`), and the wait for it is cancelled.
fn search_directory(ctx: &Ctx) {
    let state = ctx.state;
    let services = ctx.services.clone();
    let asked = computed(move || state.with(Compose::search));
    let running: Stored<Option<Spawned<()>>> = stored(None);
    effect(move || {
        let asked = asked.get();
        if let Some(task) = running.replace(None) {
            task.cancel();
        }
        let Some(asked) = asked else { return };
        state.update(|c| c.searching = true);
        let services = services.clone();
        let task = spawn(async move {
            timer(SETTLE).await;
            let answer = services.search_people(asked.account.clone(), asked.term.clone()).await;
            state.update(|c| match answer {
                Ok(people) => {
                    c.searched(&asked, people);
                }
                Err(_) if c.search().as_ref() == Some(&asked) => {
                    c.directory.clear();
                    c.searching = false;
                }
                Err(_) => {}
            });
        });
        running.replace(Some(task));
    });
}

/// Whether the people in the To line already have a conversation, a moment after they change,
/// so adding several in a row asks once.
fn find_existing(ctx: &Ctx) {
    let state = ctx.state;
    let services = ctx.services.clone();
    let lookup = computed(move || state.with(Compose::lookup));
    let running: Stored<Option<Spawned<()>>> = stored(None);
    effect(move || {
        let asked = lookup.get();
        if let Some(task) = running.replace(None) {
            task.cancel();
        }
        let Some(asked) = asked else { return };
        let services = services.clone();
        let task = spawn(async move {
            timer(SETTLE).await;
            if let Ok(found) = services.find_conversation(asked.account.clone(), asked.people.clone()).await {
                state.update(|c| c.found(found, &asked));
            }
        });
        running.replace(Some(task));
    });
}

/// An address typed in full shows as its owner's name once the server says it.
fn name_typed(ctx: &Ctx) {
    let state = ctx.state;
    let services = ctx.services.clone();
    let unnamed = computed(move || state.with(Compose::unnamed));
    let asked: Stored<HashSet<String>> = stored(HashSet::new());
    // Each name is asked once, so its answer must outlive the run: the next address typed
    // reruns the effect.
    let owner = Owner::current();
    effect(move || {
        for person in unnamed.get() {
            if !asked.with(|a| a.insert(person.key())) {
                continue;
            }
            let services = services.clone();
            crate::engine::spawn_in(owner, async move {
                if let Ok(found) = services.profile(person.account.clone(), person.address.clone()).await {
                    state.update(|c| c.named(&person, &found));
                }
            });
        }
    });
}

// MARK: Presentation

/// The screen in its platform's presentation. Escape, back and Cancel all end it with nothing.
fn present(ctx: &Ctx, title: SharedString, body: AnyElement) -> AnyElement {
    let p = untracked(platform);
    let m = untracked(motion_tokens);
    let cancel = ctx.clone();
    let base = dialog().label(title).on_cancel(move || cancel.cancel()).flex_1();
    match p {
        Platform::Ios => base
            .presentation(ModalPresentation::PageSheet)
            .detents(vec![SheetDetent::Large])
            .child(view().flex_1().bg(tone(Role::Background)).text_color(tone(Role::Foreground)).child(body))
            .into_element(),
        Platform::Android => {
            let rise = motion().entering(enter_motion(MotionDuration::Slow, m.distance(3), false));
            base.presentation(ModalPresentation::FullScreen)
                .child(
                    view()
                        .flex_1()
                        .bind_motion(&rise)
                        .bg(tone(Role::Background))
                        .text_color(tone(Role::Foreground))
                        .child(body),
                )
                .into_element()
        }
        _ => {
            // The Mac's sheet comes down from under the title bar; Windows' and GNOME's dialogs
            // grow in, centered.
            let mac = p == Platform::MacOs;
            let card = motion().entering(if mac {
                enter_motion(MotionDuration::Slow, -m.distance(3), false)
            } else {
                enter_motion(MotionDuration::Slow, m.distance(1), true)
            });
            let scrim = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
            base.presentation(ModalPresentation::FullScreen)
                .items_center()
                .when(mac, |d| d.justify_start())
                .when(!mac, |d| d.justify_center().p_6())
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .bg(tone(Role::Scrim))
                        .opacity(if mac { 0.35 } else { 1.0 })
                        .bind_motion(&scrim)
                        .accessibility_elements_hidden(true),
                )
                .child(
                    view()
                        .bind_motion(&card)
                        .w_full()
                        .max_w(px(560.0))
                        .h(px(500.0))
                        .when(mac, |c| c.mt(px(28.0)).rounded_b(corner(RadiusRole::Card)))
                        .when(!mac, |c| c.rounded(corner(RadiusRole::Card)))
                        .overflow_hidden()
                        .bg(tone(Role::Popover))
                        .text_color(tone(Role::PopoverForeground))
                        .border_1()
                        .border_color(tone(Role::Border))
                        .shadow_xl()
                        .child(body),
                )
                .into_element()
        }
    }
}

// MARK: The page

fn body(ctx: &Ctx, title: SharedString) -> AnyElement {
    let state = ctx.state;
    let p = untracked(platform);
    let none = computed(move || state.with(|c| c.accounts.is_empty()));
    let page_ctx = ctx.clone();
    view()
        .flex_1()
        .child(bar(ctx, title))
        .child(dynamic(move || {
            if none.get() {
                // In the app, Add Account ends New Message and opens the account flow.
                let add = use_context::<crate::shell::Nav>().map(|nav| {
                    let ctx = page_ctx.clone();
                    button()
                        .label(cased(copy::ADD_ACCOUNT))
                        .variant(ButtonVariant::Primary)
                        .on_press(move || {
                            ctx.cancel();
                            nav.adding_account.set(true);
                        })
                        .into_element()
                });
                return empty_state(
                    Icon::PersonAdd,
                    cased(copy::NO_ACCOUNTS),
                    Some(copy::NO_ACCOUNTS_BODY.into()),
                    add,
                )
                .into_element();
            }
            let ctx = page_ctx.clone();
            view()
                .flex_1()
                .child(header(&ctx))
                .child(divider(0.0))
                .child(below(&ctx))
                .child(composer(&ctx, p))
                .child((p == Platform::Windows).then(|| dialog_footer(&ctx)))
                .into_element()
        }))
        .into_element()
}

/// The bar: Cancel, the title and Create on the phones and GNOME; the Mac puts Create by the
/// message, in the Send arrow's place, and Windows in its dialog's footer.
fn bar(ctx: &Ctx, title: SharedString) -> AnyElement {
    let p = untracked(platform);
    let cancel = ctx.clone();
    let close = ctx.clone();
    let create_in_bar = matches!(p, Platform::Ios | Platform::Android | Platform::Gnome);
    let leading = match p {
        Platform::Android => icon_button(Icon::Close, copy::CLOSE).on_press(move || cancel.cancel()).into_element(),
        Platform::Ios | Platform::Gnome => button()
            .label(cased(copy::CANCEL))
            .variant(if p == Platform::Gnome { ButtonVariant::Secondary } else { ButtonVariant::Plain })
            .control_size(if p == Platform::Gnome { Size::Small } else { Size::Regular })
            .on_press(move || cancel.cancel())
            .into_element(),
        _ => view().into_element(),
    };
    let trailing = if create_in_bar {
        create_button(ctx, p)
    } else if p == Platform::Windows {
        view().into_element()
    } else {
        button()
            .label(cased(copy::CANCEL))
            .variant(ButtonVariant::Secondary)
            .control_size(Size::Small)
            .on_press(move || close.cancel())
            .into_element()
    };
    let centered = matches!(p, Platform::Ios | Platform::Gnome);
    let height = match p {
        Platform::Android => 64.0,
        Platform::Ios => 56.0,
        Platform::Gnome => 47.0,
        _ => 48.0,
    };
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(height))
        .px(px(if p == Platform::Android { 4.0 } else { 12.0 }))
        .when(p == Platform::Gnome, |v| v.bg(tone(Role::Layer)))
        .child(view().flex_row().items_center().when(centered, |v| v.flex_1()).child(leading))
        .child(
            text(title)
                .typeset(if matches!(p, Platform::Android | Platform::Windows) {
                    TextRole::Title
                } else {
                    TextRole::Headline
                })
                .number_of_lines(1)
                .role(AccessibilityRole::Header)
                .when(centered, |t| t.text_center())
                .when(!centered, |t| t.flex_1().pl(px(4.0))),
        )
        .child(view().flex_row().items_center().justify_end().when(centered, |v| v.flex_1()).child(trailing))
        .into_element()
}

/// Windows' content dialog ends in a band of buttons: Create for a new group, then Cancel,
/// sharing the width.
fn dialog_footer(ctx: &Ctx) -> AnyElement {
    let cancel = ctx.clone();
    let state = ctx.state;
    let create = ctx.clone();
    view()
        .flex_row()
        .gap_2()
        .p_6()
        .bg(tone(Role::Layer))
        .border_t_1()
        .border_color(tone(Role::Border))
        .child(when(
            move || state.with(|c| c.start_title().is_some()),
            move || view().flex_1().child(create_button(&create, Platform::Windows)),
        ))
        .child(
            view().flex_1().child(
                button()
                    .label(cased(copy::CANCEL))
                    .variant(ButtonVariant::Secondary)
                    .on_press(move || cancel.cancel())
                    .w_full(),
            ),
        )
        .into_element()
}

/// Create, while it would make a new group and nothing is written: instant press feedback, a
/// spinner while it goes. Unavailable, it drops its fill rather than dimming the accent, which
/// reads poorly in dark.
fn create_button(ctx: &Ctx, p: Platform) -> AnyElement {
    let state = ctx.state;
    let create = ctx.clone();
    let filled = !p.is_mobile();
    when(
        move || state.with(|c| c.start_title().is_some()),
        move || {
            let create = create.clone();
            let fade = motion().entering(enter_motion(MotionDuration::Fast, 0.0, false));
            view().bind_motion(&fade).child(
                button()
                    .label(cased(copy::CREATE))
                    .variant(move || match (filled, state.with(Compose::can_send)) {
                        (false, _) => ButtonVariant::Plain,
                        (true, true) => ButtonVariant::Primary,
                        (true, false) => ButtonVariant::Secondary,
                    })
                    .control_size(if p.is_mobile() || p == Platform::Windows { Size::Regular } else { Size::Small })
                    .disabled(move || !state.with(Compose::can_send))
                    .loading(move || state.with(|c| c.sending))
                    .on_press(move || create.send())
                    .when(p == Platform::Windows, |b| b.w_full()),
            )
        },
    )
    .into_element()
}

/// A header line as Mail lays it out: the label in a fixed column (right-aligned on the
/// desktops), its text on the same baseline as the first line of what it labels, and every
/// field starting on one spine.
fn header_line(label: &'static str, content: impl IntoElement) -> View {
    let p = untracked(platform);
    let line = if p.is_mobile() { 44.0 } else { 40.0 };
    // The widest label, "Name:", fits in three and a half body ems.
    let column = (type_spec(p, TextRole::Body).size * 3.5).round();
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .px(px(header_margin()))
        .min_h(px(line))
        .child(
            view()
                .w(px(column))
                .h(px(line))
                .flex_shrink_0()
                .justify_center()
                .when(!p.is_mobile(), |v| v.items_end())
                .child(text(label).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)).number_of_lines(1)),
        )
        .child(view().flex_1().min_h(px(line)).justify_center().child(content))
}

/// From, To and a group's name, as Mail lays out its header: labels in one column, each row
/// between hairlines. The name row comes in with the second person and goes with them.
fn header(ctx: &Ctx) -> AnyElement {
    let state = ctx.state;
    let shows_from = state.with_untracked(Compose::shows_from);
    view()
        .child(shows_from.then(|| {
            view().child(header_line(copy::FROM, from_chooser(ctx))).child(divider(header_margin())).into_element()
        }))
        .child(header_line(copy::TO, to_line(ctx)))
        .child(when(move || state.with(Compose::shows_group_name), {
            let ctx = ctx.clone();
            move || {
                let fade = motion().entering(enter_motion(MotionDuration::Base, 0.0, false));
                view()
                    .bind_motion(&fade)
                    .child(divider(header_margin()))
                    .child(header_line(copy::NAME, name_field(&ctx)))
            }
        }))
        .into_element()
}

fn from_chooser(ctx: &Ctx) -> impl IntoElement {
    let state = ctx.state;
    let to = ctx.to_field;
    let items = state.with_untracked(|c| {
        c.accounts.iter().map(|a| (SharedString::from(a.id.to_string()), SharedString::from(a.title.clone()))).collect()
    });
    view().flex_row().items_center().min_h(px(40.0)).child(select(
        copy::FROM,
        items,
        move || state.with(|c| c.from.as_ref().map(|id| SharedString::from(id.to_string()))),
        move |chosen| {
            let Some(chosen) = chosen else { return };
            state.update(|c| {
                if let Some(id) = c.accounts.iter().find(|a| a.id.to_string() == chosen.as_ref()).map(|a| a.id.clone())
                {
                    c.set_from(&id);
                }
            });
            to.focus();
        },
    ))
}

fn to_line(ctx: &Ctx) -> impl IntoElement {
    let state = ctx.state;
    let recipients = computed(move || state.with(|c| c.recipients.clone()));
    let token_ctx = ctx.clone();
    let tokens = each(
        move || recipients.get(),
        Recipient::key,
        move |person, _| {
            let person = person.get_untracked();
            let key = person.key();
            let selected = {
                let key = key.clone();
                computed(move || state.with(|c| c.selected_token.as_deref() == Some(key.as_str())))
            };
            let select_ctx = token_ctx.clone();
            let remove_ctx = token_ctx.clone();
            let name = {
                let key = key.clone();
                computed(move || state.with(|c| c.recipients.iter().find(|r| r.key() == key).map(|r| r.name.clone())))
            };
            token(
                move || SharedString::from(name.get().unwrap_or_default()),
                move || selected.get(),
                move || {
                    select_ctx.edit(|c| c.selected_token = Some(key.clone()));
                    select_ctx.to_field.focus();
                },
                move || {
                    remove_ctx.edit(|c| c.remove(&person));
                    remove_ctx.to_field.focus();
                },
            )
        },
    );
    let key_ctx = ctx.clone();
    let submit_ctx = ctx.clone();
    let field = bare_input("To", "")
        .placeholder(move || {
            state.with(|c| {
                if c.recipients.is_empty() { copy::address_prompt(c.network()).to_owned() } else { String::new() }
            })
        })
        .value(move || state.with(|c| c.query.clone()))
        .on_change(move |text: &str| state.update(|c| c.set_query(text)))
        .on_submit(move |_: &str| submit_ctx.submit_to())
        .on_key_press(move |key: &str| match key {
            "Backspace" => {
                key_ctx.edit(Compose::backspace);
            }
            "ArrowDown" => {
                key_ctx.edit(|c| c.move_highlight(1));
            }
            "ArrowUp" => {
                key_ctx.edit(|c| c.move_highlight(-1));
            }
            _ => {}
        })
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .keyboard_type(KeyboardType::Email)
        .auto_focus(true)
        .flex_1()
        .min_w(px(44.0))
        .my(px(4.0))
        .element_ref(&ctx.to_field);
    let browse_ctx = ctx.clone();
    view()
        .flex_row()
        .items_start()
        .gap_1()
        .child(view().flex_1().flex_row().flex_wrap().items_center().child(tokens).child(field))
        .child(when(
            move || state.with(|c| c.searching),
            move || {
                let fade = motion().entering(enter_motion(MotionDuration::Fast, 0.0, false));
                view()
                    .bind_motion(&fade)
                    .h(px(40.0))
                    .justify_center()
                    .label(copy::SEARCHING)
                    .child(spinner(IconSize::Inline))
            },
        ))
        .child(view().h(px(40.0)).justify_center().child(
            icon_button(Icon::PersonAdd, copy::ADD_PEOPLE).control_size(Size::Small).on_press(move || {
                browse_ctx.edit(|c| {
                    c.browsing = !c.browsing;
                    c.highlighted = 0;
                });
                browse_ctx.to_field.focus();
            }),
        ))
}

fn name_field(ctx: &Ctx) -> impl IntoElement {
    let state = ctx.state;
    let message = ctx.message_field;
    bare_input(copy::GROUP_NAME, copy::GROUP_NAME)
        .value(move || state.with(|c| c.group_name.clone()))
        .on_change(move |text: &str| state.update(|c| c.group_name = text.to_owned()))
        .on_submit(move |_: &str| message.focus())
        .auto_capitalize(AutoCapitalize::Words)
        .w_full()
        .my(px(4.0))
        .element_ref(&ctx.name_field)
}

// MARK: Below the header

/// The suggestions while there are some, else a plain note when something stands in the way.
fn below(ctx: &Ctx) -> AnyElement {
    let state = ctx.state;
    let suggestions = computed(move || state.with(Compose::suggestions));
    let showing = move || suggestions.with(|s| !s.is_empty());
    let note = computed(move || state.with(Compose::note));
    let list_ctx = ctx.clone();
    let focus_ctx = ctx.clone();
    view()
        .flex_1()
        .child(when(showing, move || suggestion_list(&list_ctx, suggestions)).otherwise(move || {
            let focus_ctx = focus_ctx.clone();
            view()
                .flex_1()
                .on_press(move || {
                    if focus_ctx.read(|c| !c.recipients.is_empty()) {
                        focus_ctx.message_field.focus();
                    }
                })
                .child(when(
                    move || note.with(Option::is_some),
                    move || {
                        let fade = motion().entering(enter_motion(MotionDuration::Fast, 0.0, false));
                        text(move || note.get().unwrap_or_default())
                            .bind_motion(&fade)
                            .typeset(TextRole::Footnote)
                            .text_color(tone(Role::MutedForeground))
                            .px(px(header_margin()))
                            .py_3()
                            .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
                    },
                ))
        }))
        .into_element()
}

fn suggestion_list(ctx: &Ctx, suggestions: Memo<Vec<Recipient>>) -> AnyElement {
    let state = ctx.state;
    let p = untracked(platform);
    let desktop = !p.is_mobile();
    let fade = motion().entering(enter_motion(MotionDuration::Fast, 0.0, false));
    let several = state.with_untracked(Compose::shows_from);
    let row_ctx = ctx.clone();
    view()
        .flex_1()
        .bind_motion(&fade)
        .child(
            virtual_list(
                move || suggestions.with(Vec::len),
                move |at: Position| {
                    let person = computed(move || suggestions.with(|s| s.get(at.index()).cloned()));
                    let ctx = row_ctx.clone();
                    dynamic(move || {
                        let Some(person) = person.get() else { return view().into_element() };
                        untracked(|| suggestion_row(&ctx, person, at, desktop, several))
                    })
                },
            )
            .keys(move || suggestions.with(|s| s.iter().map(Recipient::key).collect::<Vec<_>>()))
            .estimated_item_size(Points(untracked(metrics).row + 8.0))
            .flex_1(),
        )
        .into_element()
}

fn suggestion_row(ctx: &Ctx, person: Recipient, at: Position, desktop: bool, several: bool) -> AnyElement {
    let state = ctx.state;
    let points = if desktop { 28.0 } else { 36.0 };
    let face = avatar(person.name.clone())
        .size(AvatarSize::Points(points))
        .source(AvatarSource::new(&person.account, person.avatar_url.as_deref()));
    let address = person.address.clone();
    let named = person.name != person.address;
    let account = (several && state.with_untracked(|c| c.recipients.is_empty()))
        .then(|| state.with_untracked(|c| c.accounts.iter().find(|a| a.id == person.account).map(|a| a.title.clone())))
        .flatten();
    let chosen = ctx.clone();
    let title = person.name.clone();
    let mut row = list_row(move || SharedString::from(title.clone())).leading(face).on_press(move || {
        chosen.edit(|c| c.add(person.clone()));
        haptic(Haptic::Selection);
        chosen.to_field.focus();
    });
    if named {
        row = row.subtitle(move || SharedString::from(address.clone()));
    }
    if let Some(account) = account {
        row = row.detail(account);
    }
    if desktop {
        row = row.selected(move || state.with(|c| c.highlighted) == at.index());
    }
    row.into_element()
}

// MARK: The message

/// The first message, in the conversation's composer: its capsule and its Send arrow, which
/// starts the chat (with or without a message). On the Mac, Create stands in the arrow's place
/// while a new group has nothing written. The error line above it nudges each time a send
/// fails.
fn composer(ctx: &Ctx, p: Platform) -> AnyElement {
    let state = ctx.state;
    let send = ctx.clone();
    let several = state.with_untracked(Compose::shows_from);
    let placeholder = move || {
        state.with(|c| copy::message_placeholder(several.then(|| c.from_account().map(|a| a.title.as_str())).flatten()))
    };
    let field = message_input(copy::MESSAGE)
        .placeholder(placeholder)
        .value(move || state.with(|c| c.text.clone()))
        .on_change(move |text: &str| state.update(|c| c.text = text.to_owned()))
        .on_submit(move |_: &str| send.send())
        .element_ref(&ctx.message_field);
    let create_by_field = p == Platform::MacOs;
    let arrow_ctx = ctx.clone();
    let arrow =
        when(move || !create_by_field || state.with(|c| c.start_title().is_none()), move || send_arrow(&arrow_ctx));
    let shake = ctx.shake;
    view()
        .gap_2()
        .px(px(untracked(metrics).margin.min(12.0)))
        .pt_1()
        .pb_2()
        .when(p.is_mobile(), |v| v.pb_safe_area())
        .child(when(
            move || state.with(|c| c.error.is_some()),
            move || {
                let fade = motion().entering(enter_motion(MotionDuration::Fast, 0.0, false));
                view().bind_motion(&fade).child(
                    text(move || state.with(|c| c.error.clone().unwrap_or_default()))
                        .bind_motion(&shake)
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::Destructive))
                        .px_2()
                        .accessibility_live_region(|| nsh_core::LiveRegion::Assertive),
                )
            },
        ))
        .child(
            view()
                .flex_row()
                .items_end()
                .gap_2()
                .child(capsule(p).child(field))
                .child(create_by_field.then(|| create_button(ctx, p)))
                .child(arrow),
        )
        .into_element()
}

/// The conversation composer's capsule: Liquid Glass on iOS, Material's filled pill on Android,
/// a bordered field on the Mac and Windows, Adwaita's filled entry on GNOME.
fn capsule(p: Platform) -> View {
    view()
        .flex_1()
        .flex_row()
        .items_end()
        .rounded(
            move || if p.is_apple() || p == Platform::Android { px(22.0).into() } else { corner(RadiusRole::Field)() },
        )
        .bg(tone(match p {
            Platform::Ios => Role::GlassTint,
            Platform::Android => Role::Layer,
            Platform::Windows | Platform::MacOs => Role::Background,
            Platform::Gnome => Role::Secondary,
        }))
        .when(p == Platform::Ios, |v| v.glass_effect(nsh_core::GlassEffect::Regular))
        .when(matches!(p, Platform::Windows | Platform::MacOs | Platform::Ios), |v| {
            v.border_1().border_color(tone(Role::Input))
        })
        .moves_colors(MotionDuration::Instant, Ease::Move)
}

/// The conversation's Send arrow: filled once it can go, plainly unavailable until then, and a
/// spinner while it goes.
fn send_arrow(ctx: &Ctx) -> AnyElement {
    let state = ctx.state;
    let send = ctx.clone();
    let can = move || state.with(Compose::can_send);
    button()
        .icon(Icon::ArrowUp)
        .variant(move || if can() { ButtonVariant::Primary } else { ButtonVariant::Secondary })
        .accessibility_label(copy::SEND)
        .disabled(move || !can())
        .loading(move || state.with(|c| c.sending))
        .on_press(move || send.send())
        .into_element()
}
