//! Polls, drawn as Messages draws one: a card rather than a bubble, the question on top and each
//! choice a row pressed to vote. Once results show, a bar fills behind each choice and the faces
//! of who chose it sit at its end. Also New Poll, from the composer's menu, and End Poll.

use nsh_core::prelude::*;
use xenia_core::{MessageContent, PollAnswer};

use super::Ctx;
use super::prep::MessageItem;
use crate::engine::AvatarSource;
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, cased, corner, platform, tone,
};
use crate::ui::{
    AvatarSize, ButtonVariant, Icon, avatar, button, control_row, dialog_action, dialog_card, group, icon_button,
    icon_points, sheet, switch, text_field,
};

/// The most answers a poll may have.
pub const MAX_ANSWERS: usize = 20;

/// The whole new selection after pressing `answer`, in the poll's order: in a one-answer poll
/// the pressed answer replaces my vote (pressing it again takes the vote back); in a
/// several-answer poll it is added or removed. `None` when the press changes nothing (the limit
/// is reached).
pub fn selection(answer: &str, answers: &[PollAnswer], max_selections: u32) -> Option<Vec<String>> {
    let mine = |id: &str| answers.iter().any(|a| a.is_mine && a.id == id);
    if max_selections <= 1 {
        return Some(if mine(answer) { Vec::new() } else { vec![answer.to_owned()] });
    }
    if mine(answer) {
        return Some(answers.iter().filter(|a| a.is_mine && a.id != answer).map(|a| a.id.clone()).collect());
    }
    if answers.iter().filter(|a| a.is_mine).count() as u32 >= max_selections {
        return None;
    }
    Some(answers.iter().filter(|a| a.is_mine || a.id == answer).map(|a| a.id.clone()).collect())
}

fn votes(n: u32) -> String {
    if n == 1 { "1 vote".into() } else { format!("{n} votes") }
}

/// The line under the question.
pub fn subtitle(is_disclosed: bool, max_selections: u32, voter_count: u32, is_ended: bool) -> String {
    if is_ended {
        format!("Final Results \u{b7} {}", votes(voter_count))
    } else if !is_disclosed {
        "Poll \u{b7} Results when it ends".into()
    } else if max_selections > 1 {
        format!("Poll \u{b7} Choose up to {max_selections} \u{b7} {}", votes(voter_count))
    } else {
        format!("Poll \u{b7} {}", votes(voter_count))
    }
}

/// The poll card for a poll message.
pub fn card(ctx: &Ctx, item: &MessageItem) -> AnyElement {
    let MessageContent::Poll { question, answers, is_disclosed, max_selections, voter_count, is_ended, .. } =
        &item.message.content
    else {
        return view().into_element();
    };
    let p = untracked(platform);
    let width = if p == Platform::MacOs {
        320.0
    } else if p.is_mobile() {
        296.0_f32.min(untracked(window).width.0 * 0.78)
    } else {
        320.0
    };
    let shows_results = *is_disclosed || *is_ended;
    let multiple = *max_selections > 1;
    let can_vote = !*is_ended && item.message.event_id.is_some() && ctx.can(|c| c.polls);
    let rows = answers.iter().map(|answer| {
        let share = if *voter_count == 0 { 0.0 } else { (answer.votes as f32 / *voter_count as f32).min(1.0) };
        let press = can_vote.then(|| {
            let (backend, row_id, all, max, host) =
                (ctx.backend.clone(), item.message.id.clone(), answers.clone(), *max_selections, ctx.clone());
            let id = answer.id.clone();
            move || {
                if let Some(ids) = selection(&id, &all, max) {
                    if untracked(platform).is_mobile() {
                        haptic(Haptic::Selection);
                    }
                    let reply = backend.vote(row_id.clone(), ids);
                    host.spawn(async move {
                        if reply.await.is_err() {
                            crate::ui::show_toast("Couldn\u{2019}t vote.", Some(Icon::WarningCircle), None);
                        }
                    });
                }
            }
        });
        choice_row(ctx, answer, shows_results, share, *is_ended, multiple, press)
    });
    view()
        .w(px(width))
        .gap_3()
        .p(px(14.0))
        .rounded(corner(RadiusRole::Bubble))
        .bg(tone(Role::BubbleIn))
        .text_color(tone(Role::BubbleInForeground))
        .child(
            view()
                .gap(px(2.0))
                .child(text(question.clone()).typeset_weight(TextRole::Headline, FontWeight::SEMIBOLD))
                .child(
                    text(subtitle(*is_disclosed, *max_selections, *voter_count, *is_ended))
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground)),
                ),
        )
        .child(view().gap(px(6.0)).children(rows))
        .into_element()
}

fn choice_row(
    ctx: &Ctx,
    answer: &PollAnswer,
    shows_results: bool,
    share: f32,
    is_ended: bool,
    multiple: bool,
    press: Option<impl Fn() + 'static>,
) -> AnyElement {
    // A round mark for one answer, a square one for several, as Messages draws them.
    let mark = view()
        .w(px(20.0))
        .h(px(20.0))
        .items_center()
        .justify_center()
        .when(multiple, |v| v.rounded(px(5.0)))
        .when(!multiple, |v| v.rounded_full());
    let glyph = if answer.is_mine {
        mark.bg(tone(Role::Primary)).text_color(tone(Role::PrimaryForeground)).child(icon_points(
            Icon::Check,
            13.0,
            true,
        ))
    } else {
        mark.border(px(1.5)).border_color(tone(Role::MutedForeground))
    }
    .into_element();
    let value = if !shows_results {
        String::new()
    } else if answer.voters.is_empty() {
        votes(answer.votes)
    } else {
        let names: Vec<&str> = answer.voters.iter().map(|v| v.name.as_str()).collect();
        format!("{}: {}", votes(answer.votes), names.join(", "))
    };
    let account = ctx.conversation.account_id.clone();
    let faces = answer.voters.iter().take(3).enumerate().map(|(i, v)| {
        view().when(i > 0, |v| v.ml(px(-6.0))).rounded_full().border(px(1.5)).border_color(tone(Role::BubbleIn)).child(
            avatar(v.name.clone())
                .size(AvatarSize::Points(16.0))
                .color(crate::theme::person_index(&v.user_id))
                .source(AvatarSource::new(&account, v.avatar_url.as_deref())),
        )
    });
    let voters = view()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(3.0))
        .w(px(56.0))
        .opacity(if shows_results { 1.0 } else { 0.0 })
        .accessibility_elements_hidden(true)
        .child(view().flex_row().children(faces))
        .child(
            text(answer.votes.to_string())
                .typeset(TextRole::Footnote)
                .tabular_nums()
                .text_color(tone(Role::MutedForeground)),
        );
    let fill = view()
        .absolute()
        .inset_0()
        .rounded(px(10.0))
        .bg(tone(Role::Primary))
        .opacity(if answer.is_mine { 0.34 } else { 0.22 })
        .origin_left()
        .scale_x(if shows_results { share } else { 0.0 })
        .moves_all(MotionDuration::Slow, Ease::Move)
        .accessibility_elements_hidden(true);
    let row = view()
        .relative()
        .flex_row()
        .items_center()
        .gap_2()
        .px(px(10.0))
        .py(px(6.0))
        .min_h(px(44.0))
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(tone(Role::Background))
        .child(fill)
        .child(view().opacity(if is_ended && !answer.is_mine { 0.0 } else { 1.0 }).child(glyph))
        .child(
            text(answer.text.clone())
                .typeset_weight(
                    TextRole::Body,
                    if answer.is_winner { FontWeight::SEMIBOLD } else { FontWeight::NORMAL },
                )
                .flex_1(),
        )
        .child(voters)
        .accessible(true)
        .label(answer.text.clone())
        .when(!value.is_empty(), |v| {
            v.accessibility_value(Some(nsh_core::AccessibilityValue {
                text: Some(value.as_str().into()),
                ..Default::default()
            }))
        })
        .accessibility_state(nsh_core::AccessibilityState { selected: answer.is_mine, ..Default::default() });
    match press {
        Some(press) => row
            .role(AccessibilityRole::Button)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.scale(0.97))
            .on_press(press)
            .into_element(),
        None => row.into_element(),
    }
}

/// "End This Poll?" before ending one.
pub fn end_dialog(ctx: &Ctx) -> impl IntoElement {
    let ending = ctx.ending_poll;
    let backend = ctx.backend.clone();
    let host = ctx.clone();
    when(
        move || ending.with(Option::is_some),
        move || {
            let backend = backend.clone();
            let host = host.clone();
            dialog_card(
                cased("End This Poll?"),
                text("Everyone will see the results, and no one can vote after that.").typeset(TextRole::Body),
                vec![
                    dialog_action("Cancel", ButtonVariant::Secondary, move || ending.set(None)),
                    dialog_action("End Poll", ButtonVariant::Destructive, move || {
                        if let Some(id) = ending.get() {
                            let reply = backend.end_poll(id);
                            host.spawn(async move {
                                if reply.await.is_err() {
                                    crate::ui::show_toast(
                                        "Couldn\u{2019}t end the poll.",
                                        Some(Icon::WarningCircle),
                                        None,
                                    );
                                }
                            });
                        }
                        ending.set(None);
                    }),
                ],
                move || ending.set(None),
            )
        },
    )
}

/// What New Poll holds while it is typed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Draft {
    pub question: String,
    /// Each answer with a key that stays as others are added or removed.
    pub answers: Vec<(u32, String)>,
    pub next_key: u32,
    pub multiple: bool,
    pub shows_results: bool,
}

impl Draft {
    pub fn new() -> Self {
        Self {
            answers: vec![(0, String::new()), (1, String::new())],
            next_key: 2,
            shows_results: true,
            ..Self::default()
        }
    }

    pub fn filled(&self) -> Vec<String> {
        self.answers.iter().map(|(_, a)| a.trim().to_owned()).filter(|a| !a.is_empty()).collect()
    }

    pub fn can_send(&self) -> bool {
        !self.question.trim().is_empty() && self.filled().len() >= 2
    }

    pub fn add(&mut self) {
        if self.answers.len() < MAX_ANSWERS {
            self.answers.push((self.next_key, String::new()));
            self.next_key += 1;
        }
    }

    pub fn remove(&mut self, key: u32) {
        if self.answers.len() > 2 {
            self.answers.retain(|(k, _)| *k != key);
        }
    }
}

/// New Poll: a question, its answers, whether several may be chosen and whether results show
/// while voting.
pub fn new_poll_sheet(ctx: &Ctx) -> impl IntoElement {
    let open = ctx.creating_poll;
    let draft = signal(Draft::new());
    let sending = signal(false);
    let error = signal(None::<String>);
    effect(move || {
        if open.get() {
            untracked(|| {
                draft.set(Draft::new());
                sending.set(false);
                error.set(None);
            });
        }
    });
    let backend = ctx.backend.clone();
    let host = ctx.clone();
    sheet(open, "New Poll", move || {
        let backend = backend.clone();
        let host = host.clone();
        let send = move || {
            let d = untracked(|| draft.get());
            if !d.can_send() || untracked(|| sending.get()) {
                return;
            }
            sending.set(true);
            error.set(None);
            let answers = d.filled();
            let max = if d.multiple { answers.len() as u32 } else { 1 };
            let reply = backend.create_poll(d.question.trim().to_owned(), answers, max, d.shows_results);
            host.spawn(async move {
                match reply.await {
                    Ok(()) => open.set(false),
                    Err(e) => {
                        sending.set(false);
                        error.set(Some(crate::screens::accounts::copy::error(&e)));
                    }
                }
            });
        };
        let question = text_field(cased("Question")).placeholder(cased("Ask a Question")).bind(
            move || draft.with(|d| d.question.clone()),
            move |q| draft.update(|d| d.question = q),
            |_| {},
        );
        // Only adding or removing an answer rebuilds the rows: typing must keep the field.
        let keyed = computed(move || draft.with(|d| d.answers.iter().map(|(k, _)| *k).collect::<Vec<u32>>()));
        let answers = dynamic(move || {
            let keys = keyed.get();
            let removable = keys.len() > 2;
            let rows = keys.into_iter().map(move |key| {
                let field = text_field(cased("Answer")).bind(
                    move || {
                        draft.with(|d| {
                            d.answers.iter().find(|(k, _)| *k == key).map(|a| a.1.clone()).unwrap_or_default()
                        })
                    },
                    move |a| {
                        draft.update(|d| {
                            if let Some(slot) = d.answers.iter_mut().find(|(k, _)| *k == key) {
                                slot.1 = a;
                            }
                        })
                    },
                    move |_| {
                        draft.update(|d| {
                            if d.answers.last().is_some_and(|(k, a)| *k == key && !a.trim().is_empty()) {
                                d.add();
                            }
                        })
                    },
                );
                view()
                    .flex_row()
                    .items_end()
                    .gap_2()
                    .child(view().flex_1().child(field))
                    .child(removable.then(|| {
                        icon_button(Icon::CloseCircle, "Remove Answer")
                            .on_press(move || draft.update(|d| d.remove(key)))
                    }))
                    .into_element()
            });
            view().gap_2().children(rows.collect::<Vec<_>>()).into_element()
        });
        let add = when(
            move || draft.with(|d| d.answers.len() < MAX_ANSWERS),
            move || {
                button()
                    .label("Add Answer")
                    .icon(Icon::Plus)
                    .variant(ButtonVariant::Plain)
                    .on_press(move || draft.update(Draft::add))
                    .into_element()
            },
        );
        let footer: crate::ui::Footer = std::rc::Rc::new(move || -> SharedString {
            if draft.with(|d| d.shows_results) {
                SharedString::default()
            } else {
                "Votes stay hidden until you end the poll.".into()
            }
        });
        let options = group(
            None,
            Some(footer),
            vec![
                control_row(
                    cased("Allow Multiple Answers"),
                    switch(
                        move || draft.with(|d| d.multiple),
                        "Allow Multiple Answers",
                        move |on| draft.update(|d| d.multiple = on),
                    ),
                ),
                control_row(
                    cased("Show Results While Voting"),
                    switch(
                        move || draft.with(|d| d.shows_results),
                        "Show Results While Voting",
                        move |on| draft.update(|d| d.shows_results = on),
                    ),
                ),
            ],
        );
        let tall = (untracked(window).height.0 * 0.55).max(240.0);
        view()
            .gap_4()
            .child(
                scroll().max_h(px(tall)).child(
                    view()
                        .gap_4()
                        .child(question)
                        .child(
                            view()
                                .gap_2()
                                .child(
                                    text("Answers")
                                        .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                                        .text_color(tone(Role::MutedForeground))
                                        .role(AccessibilityRole::Header),
                                )
                                .child(answers)
                                .child(add),
                        )
                        .child(options),
                ),
            )
            .child(when(
                move || error.with(Option::is_some),
                move || {
                    view()
                        .gap(px(2.0))
                        .text_color(tone(Role::Destructive))
                        .accessibility_live_region(|| nsh_core::LiveRegion::Polite)
                        .child(
                            text("Couldn\u{2019}t Send the Poll")
                                .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD),
                        )
                        .child(text(move || error.get().unwrap_or_default()).typeset(TextRole::Footnote))
                        .into_element()
                },
            ))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(button().label("Cancel").variant(ButtonVariant::Secondary).on_press(move || open.set(false)))
                    .child(
                        button()
                            .label("Send")
                            .variant(ButtonVariant::Primary)
                            .disabled(move || !draft.with(Draft::can_send) || sending.get())
                            .on_press(send),
                    ),
            )
            .into_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers(mine: &[&str]) -> Vec<PollAnswer> {
        ["a", "b", "c"]
            .iter()
            .map(|id| PollAnswer {
                id: (*id).into(),
                text: id.to_uppercase(),
                votes: 0,
                is_mine: mine.contains(id),
                voters: Vec::new(),
                is_winner: false,
            })
            .collect()
    }

    #[test]
    fn one_answer_polls_replace_or_take_back_the_vote() {
        assert_eq!(selection("b", &answers(&["a"]), 1), Some(vec!["b".into()]));
        assert_eq!(selection("a", &answers(&["a"]), 1), Some(vec![]));
    }

    #[test]
    fn several_answer_polls_add_and_remove_within_the_limit() {
        assert_eq!(selection("c", &answers(&["a"]), 2), Some(vec!["a".into(), "c".into()]));
        assert_eq!(selection("a", &answers(&["a", "c"]), 2), Some(vec!["c".into()]));
        assert_eq!(selection("b", &answers(&["a", "c"]), 2), None);
    }

    #[test]
    fn subtitles_say_what_the_poll_shows() {
        assert_eq!(subtitle(true, 1, 3, true), "Final Results \u{b7} 3 votes");
        assert_eq!(subtitle(false, 1, 3, false), "Poll \u{b7} Results when it ends");
        assert_eq!(subtitle(true, 2, 1, false), "Poll \u{b7} Choose up to 2 \u{b7} 1 vote");
        assert_eq!(subtitle(true, 1, 0, false), "Poll \u{b7} 0 votes");
    }

    #[test]
    fn a_draft_needs_a_question_and_two_answers() {
        let mut d = Draft::new();
        assert!(!d.can_send());
        d.question = "Lunch?".into();
        d.answers[0].1 = "Soup".into();
        assert!(!d.can_send());
        d.answers[1].1 = " Salad ".into();
        assert!(d.can_send());
        assert_eq!(d.filled(), vec!["Soup".to_owned(), "Salad".to_owned()]);
        for _ in 0..30 {
            d.add();
        }
        assert_eq!(d.answers.len(), MAX_ANSWERS);
        d.remove(0);
        assert_eq!(d.answers.len(), MAX_ANSWERS - 1);
    }
}
