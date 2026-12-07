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
    let (ctx, backend) = preview::context(store, fixtures::sample(), vec![fixtures::history("old", 20)]);
    let prepared = ctx.timeline.prepared;
    let calls = signal(String::from("calls:"));
    let shown: Rc<FakeBackend> = backend.clone();
    let burst = backend.clone();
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
    app.wait_for_within("text:rows:33 last:m9", SLOW)?;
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
