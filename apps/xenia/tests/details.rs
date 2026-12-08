//! What a conversation opens beside or over itself: the Threads and Mentions panels, the sheet
//! of new devices that held up a send, and the verify-device notice. Over the conversation
//! fixtures and an engine with no accounts, so the core's answers are its refusals. Debug
//! builds only, where the fixtures live.
#![cfg(debug_assertions)]

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use xenia_app::{
    engine::{self, AppStore, Bridge},
    screens::conversation::{HeldSend, fixtures, hold_send, preview, screen, show_mentions, show_threads},
    screens::security,
};
use xenia_core::{EncryptionIdentity, IdentityTrust};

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

#[component]
fn DetailsHarness(props: HarnessProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    let store = AppStore::new(engine.0);
    nsh_core::element::desktop::window().id("main").content(move || body(store)).into_element()
}

fn identity(device: &str) -> EncryptionIdentity {
    EncryptionIdentity {
        owner: "maya@example.org".into(),
        device_id: device.into(),
        fingerprint: "0123456789abcdef0123456789abcdef".into(),
        trust: IdentityTrust::NeedsDecision,
        is_mine: false,
        is_active: true,
    }
}

fn body(store: AppStore) -> impl IntoElement {
    let (ctx, _backend) = preview::context(store, fixtures::sample(), vec![]);
    let sent = Rc::new(Cell::new(0_u32));
    let given = signal(0_u32);
    let (threads, mentions, held) = (ctx.clone(), ctx.clone(), ctx.clone());
    let shown_sent = sent.clone();
    let tally = signal(String::new());
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .child(button("Open Threads", move || show_threads(&threads)))
                .child(button("Open Mentions", move || show_mentions(&mentions)))
                .child(button("Hold", move || {
                    let sent = sent.clone();
                    hold_send(
                        &held,
                        HeldSend {
                            identities: vec![identity("11"), identity("22")],
                            send: Rc::new(move || {
                                sent.set(sent.get() + 1);
                                Box::pin(async { Ok(()) })
                            }),
                            give_back: Rc::new(move || given.update(|n| *n += 1)),
                        },
                    )
                }))
                .child(button("Tally", move || tally.set(format!("sent:{} given:{}", shown_sent.get(), given.get()))))
                .child(text(move || tally.get())),
        )
        .child(security::verify_device_notice(store))
        .child(screen(ctx, true))
}

fn start() -> Result<(Headless, tempfile::TempDir), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let engine = TestEngine(Bridge::start(engine::ephemeral_options(dir.path())));
    let root = Root::new::<DetailsHarness>(move || HarnessProps { engine: Prop::from(Some(engine.clone())) });
    let mut config = EngineConfig::new(root);
    config.viewport = Size { width: Points(1280.0), height: Points(800.0) };
    config.environment.os = nsh_core::platform::Os::Linux;
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for_within("text:Running five minutes late", SLOW)?;
    Ok((app, dir))
}

fn tally(app: &mut Headless) -> Result<String, String> {
    app.press("label:Tally")?;
    Ok(app.screen().texts().into_iter().find(|t| t.starts_with("sent:")).unwrap_or_default().to_owned())
}

#[test]
fn threads_open_in_a_pane_and_say_when_they_cannot_load() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Open Threads")?;
    app.wait_for_within("text:Threads", SLOW)?;
    // No Matrix account behind the fixture: the core refuses, and the pane says so.
    app.wait_for_within("text:Couldn\u{2019}t Load Threads", SLOW)?;
    app.press("text:Try Again")?;
    app.wait_for_within("text:Couldn\u{2019}t Load Threads", SLOW)?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Couldn\u{2019}t Load Threads", SLOW)?;
    Ok(())
}

#[test]
fn mentions_open_in_the_same_place() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Open Mentions")?;
    app.wait_for_within("text:Mentions", SLOW)?;
    app.wait_for_within("text:Couldn\u{2019}t Load Mentions", SLOW)?;
    // Threads replaces it: one panel at a time.
    app.press("label:Open Threads")?;
    app.wait_for_within("text:Couldn\u{2019}t Load Threads", SLOW)?;
    app.wait_for_gone("text:Couldn\u{2019}t Load Mentions", SLOW)?;
    Ok(())
}

#[test]
fn a_held_send_shows_the_new_devices_and_cancel_gives_the_message_back() -> Result<(), String> {
    let (mut app, _dir) = start()?;
    app.press("label:Hold")?;
    app.wait_for_within("text:2 New Devices", SLOW)?;
    app.wait_for("text:Your message sends once you\u{2019}ve decided.")?;
    app.press("text:Cancel")?;
    app.wait_for_gone("text:2 New Devices", SLOW)?;
    let t = tally(&mut app)?;
    assert_eq!(t, "sent:0 given:1", "{t}");
    Ok(())
}

#[test]
fn no_notice_without_an_account_to_verify() -> Result<(), String> {
    let (app, _dir) = start()?;
    let texts = app.screen().texts();
    assert!(!texts.iter().any(|t| t.starts_with("Verify This")), "{texts:?}");
    Ok(())
}
