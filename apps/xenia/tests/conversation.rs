//! The conversation screen over made-up rows: what the composer, the rows and their actions ask of
//! the timeline, and what the screen shows back. Debug builds only, where the fixtures live.
#![cfg(debug_assertions)]

use std::{rc::Rc, sync::Arc, time::Duration};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use xenia_app::{
    engine::{self, AppStore, Bridge},
    screens::conversation::{
        fixtures::{self, FakeBackend},
        preview, screen,
    },
};

const SLOW: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct TestEngine(Arc<Bridge>);

impl PartialEq for TestEngine {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Rust only: a test's engine never crosses to JS.
impl JsValue for TestEngine {
    fn ts_type(_: &mut TsTypes) -> String {
        "never".to_owned()
    }

    fn from_js(_: JsIn<'_>) -> Result<Self, PropError> {
        Err(PropError("a test engine is Rust only".to_owned()))
    }

    fn to_js<'a>(&self, _: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Err(PropError("a test engine is Rust only".to_owned()))
    }
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    engine: Prop<Option<TestEngine>>,
}

fn button(label: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    view().role(AccessibilityRole::Button).label(label).on_press(press).child(text(label))
}

/// The screen over the sample rows and a page of older history, with what the backend was asked
/// shown as text after "Calls" is pressed, and a burst of updates behind "Burst".
#[component]
fn ConversationHarness(props: HarnessProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    let store = AppStore::new(engine.0);
    nsh_core::element::desktop::window().id("main").content(move || body(store)).into_element()
}

fn body(store: AppStore) -> impl IntoElement {
    let (mut ctx, backend) = preview::context(store, fixtures::sample(), vec![fixtures::history("old", 20)]);
    let prepared = ctx.timeline.prepared;
    let failed = ctx.timeline.failed;
    let calls = signal(String::from("calls:"));
    let retried = signal(0_u32);
    ctx.composer.members.set(Some(vec![xenia_core::Member {
        user_id: "@maya:example.org".into(),
        name: "Maya".into(),
        avatar_url: None,
        is_invited: false,
        is_admin: false,
        is_you: false,
    }]));
    ctx.retry = Some(Rc::new(move || {
        retried.update(|n| *n += 1);
        failed.set(None);
    }));
    let shown: Rc<FakeBackend> = backend.clone();
    let burst = backend.clone();
    let plain = backend.clone();
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .child(button("Calls", move || calls.set(format!("calls:{}", shown.calls.borrow().join("|")))))
                .child(button("Burst", move || {
                    for i in 0..30 {
                        burst.push(vec![fixtures::text_row(&format!("b{i}"), "Maya", &format!("Burst {i}"), false)]);
                    }
                }))
                .child(text(move || {
                    prepared.with(|p| {
                        format!("rows:{} last:{}", p.0.rows.len(), p.0.rows.last().map(|r| r.id.as_str()).unwrap_or(""))
                    })
                }))
                .child(button("Fail", move || {
                    failed.set(Some(engine::ActionError::Core(xenia_core::XeniaError::NotFound)))
                }))
                .child(text(move || format!("retried:{}", retried.get())))
                .child(button("Plain", move || plain.set_plain()))
                .child(text(move || calls.get())),
        )
        .child(screen(ctx, true))
}

fn start() -> Result<(Headless, tempfile::TempDir), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let engine = TestEngine(Bridge::start(engine::ephemeral_options(dir.path())));
    let root = Root::new::<ConversationHarness>(move || HarnessProps { engine: Prop::from(Some(engine.clone())) });
    let mut config = EngineConfig::new(root);
    config.viewport = Size { width: Points(1280.0), height: Points(800.0) };
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for_within("text:Running five minutes late", SLOW)?;
    Ok((app, dir))
}

/// The backend's calls, as the harness shows them.
fn calls(app: &mut Headless) -> Result<String, String> {
    app.press("label:Calls")?;
    Ok(app.screen().texts().into_iter().find(|t| t.starts_with("calls:")).unwrap_or_default().to_owned())
}

#[test]
fn return_sends_and_the_message_shows() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.type_text("label:Message", "See you at seven")?;
    app.submit("label:Message")?;
    app.wait_for_within("text:See you at seven", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("send See you at seven reply="), "{log}");
    assert!(log.contains("typing true"), "{log}");
    assert!(log.contains("typing false"), "{log}");
    // The field is empty again: its placeholder shows.
    app.wait_for("text:Message")?;
    Ok(())
}

#[test]
fn an_empty_field_sends_nothing() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.type_text("label:Message", "   ")?;
    app.submit("label:Message")?;
    let log = calls(&mut app)?;
    assert!(!log.contains("send "), "{log}");
    Ok(())
}

#[test]
fn a_reply_quotes_its_message() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:Morning. Did anyone book the table?")?;
    app.press("text:Reply")?;
    app.wait_for("text:Replying to Jonas")?;
    app.type_text("label:Message", "Not yet")?;
    app.submit("label:Message")?;
    app.wait_for_within("text:Not yet", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("send Not yet reply=$event-m1"), "{log}");
    app.wait_for_gone("text:Replying to Jonas", SLOW)?;
    Ok(())
}

#[test]
fn escape_cancels_a_reply() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:Morning. Did anyone book the table?")?;
    app.press("text:Reply")?;
    app.wait_for("text:Replying to Jonas")?;
    app.type_text("label:Message", "x")?;
    app.press_key("Escape")?;
    app.wait_for_gone("text:Replying to Jonas", SLOW)?;
    Ok(())
}

#[test]
fn up_edits_my_last_message_and_return_saves_it() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.type_text("label:Message", "draft")?;
    app.press_key("Backspace")?;
    for _ in 0..4 {
        app.press_key("Backspace")?;
    }
    app.press_key("ArrowUp")?;
    app.wait_for("text:Editing Message")?;
    app.wait_for("text:Running five minutes late")?;
    app.type_text("label:Message", ", sorry")?;
    app.submit("label:Message")?;
    app.wait_for_within("text:Running five minutes late, sorry", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("edit m9 Running five minutes late, sorry"), "{log}");
    app.wait_for("text:Edited")?;
    Ok(())
}

#[test]
fn escape_cancels_an_edit_and_brings_back_the_draft() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:I booked it for seven")?;
    app.press("text:Edit")?;
    app.wait_for("text:Editing Message")?;
    app.press_key("Escape")?;
    app.wait_for_gone("text:Editing Message", SLOW)?;
    let log = calls(&mut app)?;
    assert!(!log.contains("edit "), "{log}");
    Ok(())
}

#[test]
fn a_reaction_pill_toggles_mine() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:\u{1f44d} 1, Jonas")?;
    app.wait_for_within("label:\u{1f44d} 2, Jonas", SLOW)?;
    app.press("label:\u{2764}\u{fe0f} 2, You, Jonas")?;
    app.wait_for_within("label:\u{2764}\u{fe0f} 1, You, Jonas", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("react m4 \u{1f44d}"), "{log}");
    assert!(log.contains("react m4 \u{2764}\u{fe0f}"), "{log}");
    Ok(())
}

#[test]
fn delete_asks_first() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:I booked it for seven")?;
    app.press("text:Delete\u{2026}")?;
    app.wait_for("text:Delete This Message?")?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("text:I booked it for seven", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("delete m7"), "{log}");
    Ok(())
}

#[test]
fn scrolling_up_loads_older_history() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    // The sample fits the window, so the page above it loads at once, and no more is asked
    // for once the start is reached.
    app.wait_for_within("text:rows:36 last:m9", SLOW)?;
    app.wait_for("text:Earlier message 19")?;
    let _ = app.scroll("label:Messages", Points(-3000.0));
    let log = calls(&mut app)?;
    assert_eq!(log.matches("load_older").count(), 1, "{log}");
    Ok(())
}

#[test]
fn a_burst_of_updates_ends_on_the_newest() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Burst")?;
    app.wait_for_within("text:/^rows:\\d+ last:b29$/", SLOW)?;
    app.wait_for_within("text:Burst 29", SLOW)?;
    // Nothing older lands after the newest: the last row stays the newest.
    app.press("label:Calls")?;
    assert_eq!(app.screen().matches("text:/last:b29$/"), Ok(true));
    Ok(())
}

#[test]
fn a_failed_message_can_be_tried_again() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.wait_for("text:Not Delivered")?;
    app.right_click("text:Running five minutes late")?;
    app.press("text:Try Again")?;
    app.wait_for_gone("text:Not Delivered", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("retry m9"), "{log}");
    Ok(())
}

#[test]
fn pressing_a_choice_votes_for_it() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.wait_for("text:Where should we eat after?")?;
    app.wait_for("text:Poll \u{b7} 3 votes")?;
    app.press("label:Noodle Bar")?;
    app.wait_for_within("text:Poll \u{b7} 4 votes", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("vote p1 answer-1"), "{log}");
    Ok(())
}

#[test]
fn a_new_poll_is_sent_from_the_attach_menu_and_can_be_ended() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Attach")?;
    app.press("text:Poll")?;
    app.wait_for("text:New Poll")?;
    app.type_text("label:Question", "Lunch?")?;
    app.type_text("label:Answer >> nth=0", "Soup")?;
    app.type_text("label:Answer >> nth=1", "Salad")?;
    app.press("role:button[Send]")?;
    app.wait_for_within("text:Lunch?", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("poll Lunch? [Soup,Salad] max=1 disclosed=true"), "{log}");
    app.right_click("text:Lunch?")?;
    app.press("text:End Poll\u{2026}")?;
    app.wait_for("text:End This Poll?")?;
    app.press("role:button[End Poll]")?;
    app.wait_for_within("text:/^Final Results/", SLOW)?;
    let log = calls(&mut app)?;
    assert!(log.contains("end_poll local"), "{log}");
    Ok(())
}

#[test]
fn a_message_is_reported_once_with_its_reason() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:Morning. Did anyone book the table?")?;
    app.press("text:Report\u{2026}")?;
    app.wait_for("text:Report Message")?;
    app.wait_for("text:/won\u{2019}t be told/")?;
    app.type_text("label:Reason (Optional)", "Spam")?;
    app.press("label:Block Jonas")?;
    app.press("role:button[Report]")?;
    app.wait_for_gone("text:Report Message", SLOW)?;
    let log = calls(&mut app)?;
    assert_eq!(log.matches("report m1 Spam").count(), 1, "{log}");
    assert!(log.contains("block "), "{log}");
    Ok(())
}

#[test]
fn my_own_messages_cannot_be_reported() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:I booked it for seven")?;
    app.wait_for("text:Copy")?;
    assert_eq!(app.screen().matches("text:Report\u{2026}"), Ok(false));
    Ok(())
}

#[test]
fn a_link_shows_its_card_from_the_server() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    // Encrypted conversations ask the server for no cards unless the setting says so.
    let log = calls(&mut app)?;
    assert!(!log.contains("link_preview"), "{log}");
    app.press("label:Plain")?;
    app.wait_for_within("text:Harbor Caf\u{e9}, a table by the water", SLOW)?;
    app.wait_for("text:harbor.example")?;
    let log = calls(&mut app)?;
    assert_eq!(log.matches("link_preview https://harbor.example/cafe").count(), 1, "{log}");
    Ok(())
}

#[test]
fn more_reactions_opens_the_emoji_picker() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.right_click("text:Morning. Did anyone book the table?")?;
    app.press_key("Escape")?;
    // Double click: the Tapback strip and the actions lifted over the conversation.
    app.press("text:Morning. Did anyone book the table?")?;
    app.press("text:Morning. Did anyone book the table?")?;
    app.wait_for("label:More Reactions")?;
    app.press("label:More Reactions")?;
    app.wait_for("label:Emoji")?;
    Ok(())
}

#[test]
fn tab_takes_the_first_suggested_person() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.type_text("label:Message", "Hi @ma")?;
    app.wait_for_within("label:Mentions", SLOW)?;
    app.press_key("Tab")?;
    app.wait_for_gone("label:Mentions", SLOW)?;
    app.submit("label:Message")?;
    app.wait_for_within("text:/last:local/", SLOW)?;
    let log = calls(&mut app)?;
    // The mention is sent as the person's name, linked to them.
    assert!(log.contains("send Hi Maya "), "{log}");
    Ok(())
}

#[test]
fn a_conversation_that_could_not_open_can_be_tried_again() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Fail")?;
    app.wait_for("text:Couldn\u{2019}t Open the Conversation")?;
    app.press("role:button[Try Again]")?;
    app.wait_for("text:retried:1")?;
    app.wait_for_gone("text:Couldn\u{2019}t Open the Conversation", SLOW)?;
    Ok(())
}

#[test]
fn a_voice_message_plays_in_its_bubble() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.wait_for("text:0:14")?;
    app.press("label:Play")?;
    app.wait_for("label:Pause")?;
    app.press("label:Pause")?;
    app.wait_for("label:Play")?;
    Ok(())
}
