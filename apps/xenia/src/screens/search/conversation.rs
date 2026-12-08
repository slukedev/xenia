//! Search in Conversation (Command-F): words and filters in one conversation, back through its
//! whole history (this device's index, the server's search, and a walk through older messages).
//! On wide windows a panel beside the timeline, whose results the arrow keys walk, each one
//! scrolled to in the timeline; on phones and narrow windows a page over it.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, TimeZone};
use nsh_core::prelude::*;
use xenia_core::{
    ConversationRef, Member, MessageHit, MessageKind, MessageSearch, SearchCoverage, SearchFilters, SearchScope,
    XeniaError,
};

use super::model::Stopper;
use super::syntax::{self, KINDS, Refinements, SearchDate};
use crate::engine::{AppStore, AvatarSource, Latest, spawn_in};
use crate::screens::conversation::Ctx;
use crate::screens::lists::copy;
use crate::theme::{DateStyle, MotionDuration, dates, motion_tokens};
use crate::theme::{Platform, Role, TextRole, Typeset, enter_motion, metrics, platform, tone};
use crate::ui::{
    AvatarSize, ButtonVariant, Icon, IconSize, MenuEntry, SearchKeys, avatar, button, choice_chip, empty_state,
    icon_button, icon_points, marked_text, menu, page_header, result_row, search_field_with, spinner,
    window_title_bar_on,
};

/// A pause in typing this long starts the search.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// A search still going after this long says so.
const PROGRESS_AFTER: Duration = Duration::from_millis(400);
/// Results gathered per page.
const PAGE: usize = 30;
/// Batches in a row with nothing new before pausing a long history walk.
const ROUNDS: usize = 6;

/// One conversation's search: the words, the filters and what they found. Kept by the host, so
/// it outlives the timeline opening around a result.
#[derive(Clone, Copy)]
pub struct FindState {
    store: AppStore,
    conversation: Stored<ConversationRef>,
    pub open: Signal<bool>,
    /// Asks the field for the keyboard (Command-F again while open).
    focus: Signal<u64>,
    pub query: Signal<String>,
    pub refinements: Signal<Refinements>,
    pub members: Signal<Vec<Member>>,
    pub hits: Signal<Vec<MessageHit>>,
    pub selected: Signal<Option<String>>,
    pub searching: Signal<bool>,
    pub progress: Signal<bool>,
    pub failed: Signal<bool>,
    /// The search has nothing more to give.
    pub done: Signal<bool>,
    /// A long walk without matches stopped; it goes on when asked.
    pub paused: Signal<bool>,
    pub coverage: Signal<SearchCoverage>,
    latest: Latest,
    /// The host's owner: loads started from a passing effect run must outlive it.
    owner: Owner,
    members_loaded: Stored<bool>,
    /// A one-to-one chat (no Mentions filter), as the field last said.
    direct: Stored<bool>,
    running: Stored<Option<Arc<MessageSearch>>>,
    /// Stops the job gathering a page as soon as the words change.
    job: Stored<Arc<Stopper>>,
    waits: Stored<Vec<Spawned<()>>>,
}

/// What one gathering found.
struct Page {
    hits: Vec<MessageHit>,
    finished: bool,
    paused: bool,
    coverage: SearchCoverage,
}

impl FindState {
    pub fn new(store: AppStore, conversation: ConversationRef) -> Self {
        let state = FindState {
            store,
            conversation: stored(conversation),
            open: signal(false),
            focus: signal(0),
            query: signal(String::new()),
            refinements: signal(Refinements::default()),
            members: signal(Vec::new()),
            hits: signal(Vec::new()),
            selected: signal(None),
            searching: signal(false),
            progress: signal(false),
            failed: signal(false),
            done: signal(false),
            paused: signal(false),
            coverage: signal(SearchCoverage::default()),
            latest: Latest::new(),
            owner: Owner::current(),
            members_loaded: stored(false),
            direct: stored(false),
            running: stored(None),
            job: stored(Arc::new(Stopper::default())),
            waits: stored(Vec::new()),
        };
        let (running, job) = (state.running, state.job);
        cleanup(move || {
            if let Some(job) = job.try_with(|j| Arc::clone(j)) {
                job.stop();
            }
            if let Some(Some(search)) = running.try_with(Option::take) {
                search.cancel();
            }
        });
        state
    }

    /// Opens the search, or gives its field the keyboard again.
    pub fn open_and_focus(&self) {
        self.open.set(true);
        self.focus.update(|n| *n += 1);
        self.load_members();
    }

    pub fn close(&self) {
        self.open.set(false);
    }

    fn conversation(&self) -> ConversationRef {
        self.conversation.with(|c| c.clone())
    }

    fn load_members(&self) {
        if self.members_loaded.replace(true) {
            return;
        }
        let conversation = self.conversation();
        let model = *self;
        self.owner.run(move || {
            let reply = model.store.call(move |m| async move { m.members(conversation).await });
            spawn(async move {
                if let Ok(found) = reply.await {
                    model.members.set(found);
                    // A `from:` typed before the people arrived is a filter now.
                    let typed = model.query.get_untracked();
                    if !typed.is_empty() {
                        model.set_query(typed, model.direct.with(|d| *d));
                    }
                }
            });
        });
    }

    fn has_criteria(&self) -> bool {
        self.query.with(|q| q.trim().chars().count() >= 2) || self.refinements.with(|r| !r.is_empty())
    }

    /// The words typed changed: filters finished in them become chips, then the search starts
    /// again after a pause.
    pub fn set_query(&self, text: String, is_direct: bool) {
        self.direct.replace(is_direct);
        let today = Local::now().date_naive();
        let absorbed = self.members.with_untracked(|members| {
            self.refinements.with_untracked(|r| syntax::absorb(&text, r, members, is_direct, false, today))
        });
        match absorbed {
            Some(a) => {
                self.refinements.set(a.refinements);
                self.query.set(a.query);
            }
            None if self.query.with_untracked(|q| *q == text) => return,
            None => self.query.set(text),
        }
        self.restart();
    }

    /// Return: a filter at the very end is finished too. True when it was one.
    pub fn finish_typing(&self, is_direct: bool) -> bool {
        let today = Local::now().date_naive();
        let text = self.query.get_untracked();
        let absorbed = self.members.with_untracked(|members| {
            self.refinements.with_untracked(|r| syntax::absorb(&text, r, members, is_direct, true, today))
        });
        let Some(a) = absorbed else { return false };
        self.refinements.set(a.refinements);
        self.query.set(a.query);
        self.restart();
        true
    }

    pub fn refine(&self, change: impl FnOnce(&mut Refinements)) {
        self.refinements.update(change);
        self.restart();
    }

    fn stop(&self) {
        if let Some(waits) = self.waits.try_with(std::mem::take) {
            for wait in waits {
                wait.cancel();
            }
        }
        self.latest.cancel();
        if let Some(job) = self.job.try_with(|j| Arc::clone(j)) {
            job.stop();
        }
        if let Some(Some(search)) = self.running.try_with(Option::take) {
            search.cancel();
        }
    }

    fn restart(&self) {
        self.stop();
        self.hits.set(Vec::new());
        self.selected.set(None);
        self.failed.set(false);
        self.done.set(false);
        self.paused.set(false);
        self.progress.set(false);
        self.coverage.set(SearchCoverage::default());
        if !untracked(|| self.has_criteria()) {
            self.searching.set(false);
            return;
        }
        self.searching.set(true);
        let term = self.query.with_untracked(|q| q.trim().to_owned());
        let filters = self.refinements.with_untracked(Refinements::filters);
        let model = *self;
        let wait = spawn_in(self.owner, async move {
            timer(DEBOUNCE).await;
            model.start(term, filters);
        });
        let progress = spawn_in(self.owner, async move {
            timer(PROGRESS_AFTER).await;
            if model.searching.get_untracked() {
                model.progress.set(true);
            }
        });
        self.waits.with(|w| {
            w.push(wait);
            w.push(progress);
        });
    }

    fn start(&self, term: String, filters: SearchFilters) {
        let conversation = self.conversation();
        let job = Arc::new(Stopper::default());
        self.job.replace(Arc::clone(&job));
        let reply = self.store.call(move |m| async move {
            let search = m.search_messages(term, SearchScope::Conversation { conversation }, filters).await?;
            job.hold(&search);
            let page = gather(Arc::clone(&search), Vec::new(), &job).await?;
            Ok((search, page))
        });
        let model = *self;
        self.latest.apply(reply, move |answer| match answer {
            Ok((search, page)) => {
                model.running.replace(Some(search));
                model.take(page);
            }
            Err(_) => model.fail(),
        });
    }

    /// The next page: at the end of the results, or Search Older Messages after a pause.
    pub fn more(&self) {
        if self.searching.get_untracked() || self.done.get_untracked() || self.failed.get_untracked() {
            return;
        }
        let Some(search) = self.running.with(|r| r.clone()) else { return };
        let known: Vec<String> = self.hits.with_untracked(|h| h.iter().map(|h| h.event_id.clone()).collect());
        self.searching.set(true);
        self.paused.set(false);
        let job = self.job.with(|j| Arc::clone(j));
        let reply = self.store.call(move |_| async move { gather(search, known, &job).await });
        let model = *self;
        self.latest.apply(reply, move |answer| match answer {
            Ok(page) => model.take(page),
            Err(_) => model.fail(),
        });
    }

    fn take(&self, page: Page) {
        self.hits.update(|h| h.extend(page.hits));
        self.done.set(page.finished);
        self.paused.set(page.paused);
        self.coverage.set(page.coverage);
        self.searching.set(false);
        self.progress.set(false);
    }

    fn fail(&self) {
        self.failed.set(true);
        self.searching.set(false);
        self.progress.set(false);
    }

    /// The next or previous result, as Mail's arrows move; the first or last with none.
    pub fn step(&self, by: isize) -> Option<String> {
        let ids: Vec<String> = self.hits.with_untracked(|h| h.iter().map(|h| h.event_id.clone()).collect());
        if ids.is_empty() {
            return None;
        }
        let at = self.selected.with_untracked(|s| s.as_ref().and_then(|id| ids.iter().position(|i| i == id)));
        let next = match at {
            Some(i) => (i as isize + by).clamp(0, ids.len() as isize - 1) as usize,
            None if by < 0 => ids.len() - 1,
            None => 0,
        };
        let id = ids[next].clone();
        self.selected.set(Some(id.clone()));
        if next + 3 >= ids.len() {
            self.more();
        }
        Some(id)
    }
}

/// Asks `search` for batches until a page is full, it ends, or a long stretch finds nothing.
async fn gather(search: Arc<MessageSearch>, known: Vec<String>, job: &Stopper) -> Result<Page, XeniaError> {
    let mut hits: Vec<MessageHit> = Vec::new();
    let mut empty = 0;
    let mut finished = false;
    while hits.len() < PAGE && empty < ROUNDS && !job.is_stopped() {
        match Arc::clone(&search).next_batch().await? {
            None => {
                finished = true;
                break;
            }
            Some(batch) => {
                let fresh: Vec<MessageHit> = batch
                    .into_iter()
                    .filter(|h| !known.contains(&h.event_id) && !hits.iter().any(|o| o.event_id == h.event_id))
                    .collect();
                if fresh.is_empty() {
                    empty += 1;
                } else {
                    empty = 0;
                    hits.extend(fresh);
                }
            }
        }
    }
    let coverage = Arc::clone(&search).coverage().await;
    Ok(Page { hits, finished, paused: !finished && empty >= ROUNDS, coverage })
}

/// The search for `ctx`'s conversation where its host offers it: beside the timeline on wide
/// windows (`wide`), over it elsewhere.
pub fn panel(ctx: &Ctx, wide: impl Fn() -> bool + Clone + 'static) -> impl IntoElement {
    let Some(find) = ctx.find else { return view().into_element() };
    let ctx = ctx.clone();
    when(
        move || find.open.get(),
        move || {
            let p = untracked(platform);
            let beside = untracked(&wide);
            let m = untracked(motion_tokens);
            let arrive =
                motion().entering(enter_motion(MotionDuration::Slow, if beside { 0.0 } else { m.distance(2) }, false));
            let content = contents(&ctx, find, beside);
            if beside {
                let surface = if p == Platform::MacOs { Role::Sidebar } else { Role::Layer };
                view()
                    .bind_motion(&arrive)
                    .w(px(if p == Platform::MacOs { 300.0 } else { 340.0 }))
                    .h_full()
                    .bg(tone(surface))
                    .test_id("find-in-conversation")
                    .child(window_title_bar_on(
                        surface,
                        || "Search".into(),
                        Vec::new(),
                        vec![icon_button(Icon::Close, "Done").on_press(move || find.close()).into_element()],
                    ))
                    .child(content)
                    .into_element()
            } else {
                let done = button().label("Done").variant(ButtonVariant::Plain).on_press(move || find.close());
                view()
                    .absolute()
                    .inset_0()
                    .bind_motion(&arrive)
                    .bg(tone(Role::Background))
                    .pt_safe_area()
                    .test_id("find-in-conversation")
                    .child(page_header(|| "Search".into(), Vec::new(), vec![done.into_element()], false))
                    .child(content)
                    .into_element()
            }
        },
    )
    .into_element()
}

fn contents(ctx: &Ctx, find: FindState, beside: bool) -> impl IntoElement {
    let store = ctx.store;
    let conversation = ctx.conversation.clone();
    let is_direct = untracked(|| store.conversation(&conversation)).is_some_and(|c| c.is_dm);
    let field = element_ref();
    // Opened, or asked again: the field takes the keyboard.
    effect(move || {
        find.focus.get();
        untracked(|| field.focus());
    });
    let show = {
        let ctx = ctx.clone();
        Rc::new(move |id: String| {
            if !beside {
                find.close();
            }
            ctx.jump_to_event(&id);
        })
    };
    let walk = show.clone();
    let keys = SearchKeys {
        field: Some(field),
        on_key: Some(Rc::new(move |key: &str| match key {
            "ArrowDown" => {
                if let Some(id) = find.step(1) {
                    walk(id);
                }
            }
            "ArrowUp" => {
                if let Some(id) = find.step(-1) {
                    walk(id);
                }
            }
            "Escape" => find.close(),
            _ => {}
        })),
        on_submit: Some({
            let open = show.clone();
            Rc::new(move || {
                if find.finish_typing(is_direct) {
                    return;
                }
                match find.selected.get_untracked() {
                    Some(id) => open(id),
                    None => {
                        if let Some(id) = find.step(1) {
                            open(id);
                        }
                    }
                }
            })
        }),
    };
    let margin = if beside { 10.0 } else { untracked(metrics).margin };
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(
            view()
                .px(px(margin))
                .pb_2()
                .gap_2()
                .child(search_field_with(
                    "Search Messages",
                    move || find.query.get(),
                    move |q| find.set_query(q, is_direct),
                    keys,
                ))
                .child(scroll().horizontal().scrollbar(false).child(chips(find, is_direct))),
        )
        .child(results(ctx, find, show))
}

/// From, Mentions, Type and Date, as capsules under the field; a chosen one fills with the accent
/// and names its choice.
fn chips(find: FindState, is_direct: bool) -> impl IntoElement {
    let from = {
        let entries = move || {
            let mut list = vec![MenuEntry::Check {
                label: "Anyone".into(),
                checked: Rc::new(move || find.refinements.with(|r| r.sender.is_none())),
                toggle: Rc::new(move || find.refine(|r| r.sender = None)),
            }];
            let mut people: Vec<Member> =
                find.members.with_untracked(|m| m.iter().filter(|m| !m.is_invited).cloned().collect());
            people.sort_by(|a, b| {
                b.is_you.cmp(&a.is_you).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            if !people.is_empty() {
                list.push(MenuEntry::Separator);
            }
            for person in people {
                let id = person.user_id.clone();
                let label = if person.is_you { "You".to_owned() } else { person.name.clone() };
                list.push(MenuEntry::Check {
                    label: label.into(),
                    checked: Rc::new(move || {
                        find.refinements.with(|r| r.sender.as_ref().is_some_and(|s| s.user_id == id))
                    }),
                    toggle: Rc::new(move || {
                        let chosen = person.clone();
                        find.refine(|r| r.sender = Some(chosen));
                    }),
                });
            }
            list
        };
        dynamic(move || {
            find.members.with(|_| ());
            untracked(|| {
                menu(
                    choice_chip(
                        Icon::Person,
                        move || -> SharedString {
                            find.refinements.with(|r| match &r.sender {
                                Some(m) if m.is_you => "From You".into(),
                                Some(m) => format!("From {}", m.name).into(),
                                None => "From".into(),
                            })
                        },
                        move || find.refinements.with(|r| r.sender.is_some()),
                        None,
                    ),
                    entries(),
                )
                .into_element()
            })
        })
    };
    let mentions = (!is_direct).then(|| {
        choice_chip(
            Icon::At,
            || "Mentions".into(),
            move || find.refinements.with(|r| r.mentions_me),
            Some(Rc::new(move || find.refine(|r| r.mentions_me = !r.mentions_me))),
        )
    });
    let kinds = menu(
        choice_chip(
            Icon::Grid,
            move || -> SharedString { find.refinements.with(|r| syntax::kinds_title(&r.kinds)).into() },
            move || find.refinements.with(|r| !r.kinds.is_empty()),
            None,
        ),
        KINDS
            .into_iter()
            .map(|kind| MenuEntry::Check {
                label: syntax::kind_title(kind).into(),
                checked: Rc::new(move || find.refinements.with(|r| r.kinds.contains(&kind))),
                toggle: Rc::new(move || find.refine(|r| r.toggle_kind(kind))),
            })
            .collect(),
    );
    let dates = menu(
        choice_chip(
            Icon::Clock,
            move || -> SharedString {
                find.refinements.with(|r| {
                    if r.date == SearchDate::AnyTime {
                        "Date".into()
                    } else {
                        r.date.title(untracked(DateStyle::current)).into()
                    }
                })
            },
            move || find.refinements.with(|r| r.date != SearchDate::AnyTime),
            None,
        ),
        SearchDate::PRESETS
            .into_iter()
            .map(|date| MenuEntry::Check {
                label: date.title(untracked(DateStyle::current)).into(),
                checked: Rc::new(move || find.refinements.with(|r| r.date == date)),
                toggle: Rc::new(move || find.refine(|r| r.date = date)),
            })
            .collect(),
    );
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .role(AccessibilityRole::Toolbar)
        .label("Filters")
        .child(from)
        .child(mentions)
        .child(kinds)
        .child(dates)
        .child(when(
            move || find.refinements.with(|r| !r.is_empty()),
            move || {
                icon_button(Icon::CloseCircle, "Clear Filters")
                    .control_size(crate::ui::Size::Small)
                    .on_press(move || find.refine(|r| *r = Refinements::default()))
            },
        ))
}

fn results(ctx: &Ctx, find: FindState, show: Rc<dyn Fn(String)>) -> impl IntoElement {
    let name = {
        let store = ctx.store;
        let conversation = ctx.conversation.clone();
        untracked(|| store.conversation(&conversation)).map(|c| c.name)
    };
    let encrypted = ctx.timeline.prepared.with_untracked(|p| p.0.encryption.is_encrypted());
    let rows = virtual_list(
        move || find.hits.with(Vec::len),
        move |at: Position| {
            let hit = computed(move || find.hits.with(|h| h.get(at.index()).cloned()));
            let show = show.clone();
            dynamic(move || {
                let hit = hit.get();
                let show = show.clone();
                untracked(move || hit.map(|hit| hit_row(hit, find, show)))
            })
        },
    )
    .keys(move || find.hits.with(|h| h.iter().map(|h| h.event_id.clone()).collect::<Vec<_>>()))
    .estimated_item_size(Points(64.0))
    .on_load_more(move || find.more())
    .footer(status(find, encrypted))
    .flex_1()
    .label("Results");
    view().flex_1().min_h(px(0.0)).child(rows).child(placeholder(find, name))
}

fn hit_row(hit: MessageHit, find: FindState, show: Rc<dyn Fn(String)>) -> AnyElement {
    let who = if hit.is_own { "You".to_owned() } else { hit.sender_name.clone() };
    let time = dates::list_time(hit.timestamp_ms, untracked(DateStyle::current));
    let words: String = hit.snippet.iter().map(|m| m.text.as_str()).collect();
    let label = format!("{who}, {words}, {time}");
    let runs: Vec<(String, bool)> = hit.snippet.iter().map(|m| (m.text.clone(), m.is_match)).collect();
    let runs = if runs.is_empty() { vec![(copy::body_preview(&hit.body, None), false)] } else { runs };
    let id = hit.event_id.clone();
    let chosen = hit.event_id.clone();
    let content = view()
        .flex_row()
        .items_start()
        .gap_3()
        .flex_1()
        .min_w(px(0.0))
        .child(
            avatar(hit.sender_name.clone())
                .size(AvatarSize::Points(32.0))
                .source(AvatarSource::new(&hit.account_id, hit.sender_avatar_url.as_deref())),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text(who)
                                .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                                .number_of_lines(1)
                                .flex_1(),
                        )
                        .child(
                            text(time)
                                .typeset(TextRole::Caption)
                                .tabular_nums()
                                .text_color(tone(Role::MutedForeground)),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_start()
                        .gap_1()
                        .child(copy::body_icon(&hit.body).map(|glyph| {
                            view()
                                .pt(px(2.0))
                                .text_color(tone(Role::MutedForeground))
                                .child(icon_points(glyph, 12.0, false))
                        }))
                        .child(view().flex_1().min_w(px(0.0)).child(marked_text(runs, TextRole::Subhead, 3))),
                ),
        );
    result_row(
        label,
        move || find.selected.with(|s| s.as_deref() == Some(id.as_str())),
        move || {
            find.selected.set(Some(chosen.clone()));
            show(chosen.clone());
        },
        content,
    )
    .into_element()
}

/// Under the results: how far back the search has looked, and the way on after a pause.
fn status(find: FindState, encrypted: bool) -> impl IntoElement {
    dynamic(move || {
        let (searching, progress, done, paused, failed) =
            (find.searching.get(), find.progress.get(), find.done.get(), find.paused.get(), find.failed.get());
        let coverage = find.coverage.get();
        let any = find.hits.with(|h| !h.is_empty());
        untracked(move || {
            if !any && !paused {
                return None;
            }
            let reached = coverage
                .searched_back_to_ms
                .and_then(|ms| Local.timestamp_millis_opt(ms).single())
                .map(|t| dates::full_date(t.date_naive(), untracked(DateStyle::current)));
            let line = if searching {
                match &reached {
                    Some(day) => format!("Searching messages from {day}"),
                    None => "Searching".into(),
                }
            } else if failed {
                "Search stopped. Check your connection.".into()
            } else if done {
                if coverage.history_failed {
                    "Older messages couldn\u{2019}t be read. Check your connection.".into()
                } else if (coverage.walks_history && coverage.reached_start)
                    || (!coverage.walks_history && coverage.includes_server)
                {
                    "Searched every message".into()
                } else if encrypted {
                    "Searched messages on this device".into()
                } else {
                    "No more results".into()
                }
            } else if let Some(day) = &reached {
                format!("Searched back to {day}")
            } else {
                String::new()
            };
            Some(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .text_color(tone(Role::MutedForeground))
                    .child((searching && progress).then(|| spinner(IconSize::Inline)))
                    .child(text(line).typeset(TextRole::Footnote).flex_1())
                    .child(paused.then(|| {
                        button()
                            .label("Search Older Messages")
                            .variant(ButtonVariant::Secondary)
                            .control_size(crate::ui::Size::Small)
                            .on_press(move || find.more())
                    })),
            )
        })
    })
}

/// Before anything's typed, the common filters a press away; then nothing found, or search
/// failing.
fn placeholder(find: FindState, name: Option<String>) -> impl IntoElement {
    dynamic(move || {
        let criteria = find.has_criteria();
        let empty = find.hits.with(Vec::is_empty) && !find.searching.get() && !find.paused.get();
        let failed = find.failed.get() || find.coverage.with(|c| c.history_failed);
        let name = name.clone();
        untracked(move || {
            let shown = if !criteria {
                let quick = |kind: MessageKind| {
                    button()
                        .label(syntax::kind_title(kind))
                        .icon(syntax::kind_icon(kind))
                        .variant(ButtonVariant::Secondary)
                        .control_size(crate::ui::Size::Small)
                        .on_press(move || find.refine(|r| r.kinds = vec![kind]))
                        .into_element()
                };
                let actions = view()
                    .flex_row()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(quick(MessageKind::Photo))
                    .child(quick(MessageKind::Link))
                    .child(quick(MessageKind::File))
                    .into_element();
                let title = name.map_or_else(|| "Search Messages".to_owned(), |n| format!("Search {n}"));
                empty_state(Icon::Search, title, None, Some(actions)).into_element()
            } else if !empty {
                return None;
            } else if failed {
                empty_state(
                    Icon::WarningCircle,
                    "Search Isn\u{2019}t Available",
                    Some("Check your connection and try again.".into()),
                    None,
                )
                .into_element()
            } else {
                empty_state(Icon::Search, "No Results", None, None).into_element()
            };
            Some(view().absolute().inset_0().justify_center().child(shown).into_element())
        })
    })
}
