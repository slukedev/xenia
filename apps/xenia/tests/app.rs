//! The app on a real engine with a Messenger of its own: secrets in memory, files in a temporary
//! folder, no network.

use std::{sync::Arc, time::Duration};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use xenia_app::{
    engine::{self, AppStore, Bridge, EngineOptions, Latest, SecretsSource},
    platform::UnavailableSecrets,
};
use xenia_core::{AccountId, ListFilter, XeniaError};

/// An engine for one test, compared by identity.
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

/// The app's own root on the test's engine.
#[component]
fn AppHarness(props: HarnessProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    xenia_app::root(AppStore::new(engine.0)).into_element()
}

/// The store's API, driven by buttons, with what it holds as text.
#[component]
fn StoreHarness(props: HarnessProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    let store = AppStore::new(engine.0);
    let latest = Latest::new();
    let answer = signal(SharedString::from("answer:none"));
    let button = |label: &'static str, press: Box<dyn Fn()>| {
        view().role(AccessibilityRole::Button).label(label).on_press(press).child(text(label))
    };
    view()
        .flex_1()
        .child(text(move || format!("chosen:{:?}", store.query().filter)))
        .child(text(move || format!("listed:{:?}", store.lists().query.filter)))
        .child(text(move || format!("loaded:{}", store.lists_loaded())))
        .child(text(answer))
        .child(text(move || match store.error() {
            Some(error) => format!("error:{:?}", error.value),
            None => "error:none".to_owned(),
        }))
        .child(button("Unread", Box::new(move || store.set_list_filter(ListFilter::Unread))))
        .child(button("Pinned", Box::new(move || store.set_list_filter(ListFilter::Pinned))))
        .child(button(
            "Race",
            Box::new(move || {
                let slow = store.request(|_| async {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    "slow"
                });
                latest.apply(slow, move |a| answer.set(format!("answer:{}", a.unwrap_or("failed")).into()));
                let fast = store.request(|m| async move {
                    let _ = m.accounts();
                    "fast"
                });
                latest.apply(fast, move |a| answer.set(format!("answer:{}", a.unwrap_or("failed")).into()));
            }),
        ))
        .child(button(
            "Pin elsewhere",
            Box::new(move || {
                let unknown = xenia_core::ConversationRef {
                    account_id: serde_json::from_str::<AccountId>("\"missing-account\"").expect("an id"),
                    id: "!room:example.org".into(),
                };
                store.set_pinned(unknown, true);
            }),
        ))
        .into_element()
}

fn start<C: Component<Props = HarnessProps>>(options: EngineOptions) -> Headless {
    let engine = TestEngine(Bridge::start(options));
    let root = Root::new::<C>(move || HarnessProps { engine: Prop::from(Some(engine.clone())) });
    Headless::start(EngineConfig::new(root)).expect("the engine starts")
}

#[test]
fn a_new_device_starts_with_no_accounts() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start::<AppHarness>(engine::ephemeral_options(dir.path()));
    app.wait_for_within("text:No accounts", Duration::from_secs(20))?;
    assert!(app.screen().shows("Add an account to start"));
    assert!(dir.path().join("stores").is_dir(), "the stores' folder is made");
    Ok(())
}

#[test]
fn a_secret_store_that_does_not_answer_stops_the_app() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let options = EngineOptions {
        secrets: SecretsSource::Given(Arc::new(UnavailableSecrets)),
        ..engine::ephemeral_options(dir.path())
    };
    let mut app = start::<AppHarness>(options);
    app.wait_for_within("text:Keyring unavailable", Duration::from_secs(20))?;
    assert!(!dir.path().join("stores").exists(), "nothing is written without a secret store");
    Ok(())
}

#[test]
fn a_filter_shows_at_once_and_the_cores_lists_follow() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start::<StoreHarness>(engine::ephemeral_options(dir.path()));
    app.wait_for_within("text:loaded:true", Duration::from_secs(20))?;
    app.press("Unread")?;
    app.press("Pinned")?;
    app.wait_for("text:chosen:Pinned")?;
    app.wait_for_within("text:listed:Pinned", Duration::from_secs(10))?;
    // The newest choice stays: the lists for Unread, if worked out, never take its place.
    app.wait(Duration::from_millis(300))?;
    assert!(app.screen().shows("chosen:Pinned"));
    assert!(app.screen().shows("listed:Pinned"));
    Ok(())
}

#[test]
fn a_stale_answer_never_replaces_a_newer_one() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start::<StoreHarness>(engine::ephemeral_options(dir.path()));
    app.wait_for("text:answer:none")?;
    app.press("Race")?;
    app.wait_for_within("text:answer:fast", Duration::from_secs(10))?;
    app.wait(Duration::from_millis(600))?;
    assert!(app.screen().shows("answer:fast"), "{:?}", app.screen().texts());
    Ok(())
}

#[test]
fn an_action_on_an_account_that_isnt_here_reports_why() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start::<StoreHarness>(engine::ephemeral_options(dir.path()));
    app.wait_for("text:error:none")?;
    app.press("Pin elsewhere")?;
    let expected = format!("text:error:{:?}", engine::ActionError::Core(XeniaError::UnknownAccount));
    app.wait_for_within(&expected, Duration::from_secs(20))?;
    Ok(())
}
