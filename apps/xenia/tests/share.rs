//! Sharing into Xenia: a file the system opens Xenia with shows Send To over the app. Its own
//! test binary, since the debug hook it uses (`XENIA_SHARE`) is read from the process's
//! environment.

use std::{sync::Arc, time::Duration};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use xenia_app::engine::{self, AppStore, Bridge};

#[derive(Clone)]
struct TestEngine(Arc<Bridge>);

impl PartialEq for TestEngine {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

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

#[component]
fn AppHarness(props: HarnessProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    xenia_app::root(AppStore::new(engine.0)).into_element()
}

#[test]
fn a_shared_file_opens_send_to_and_cancel_closes_it() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let photo = dir.path().join("Beach.jpg");
    std::fs::write(&photo, b"not really a photo").map_err(|e| e.to_string())?;
    // SAFETY: this binary has one test, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var("XENIA_SHARE", &photo) };
    let data = tempfile::tempdir().map_err(|e| e.to_string())?;
    let engine = TestEngine(Bridge::start(engine::ephemeral_options(data.path())));
    let root = Root::new::<AppHarness>(move || HarnessProps { engine: Prop::from(Some(engine.clone())) });
    let mut app = Headless::start(EngineConfig::new(root)).map_err(|e| e.to_string())?;
    app.wait_for_within("text:Send To", Duration::from_secs(20))?;
    app.wait_for("text:Beach.jpg")?;
    // No account signed in: nothing to send to, and Send waits.
    app.wait_for_within("text:Sign In to Xenia", Duration::from_secs(20))?;
    assert!(!app.screen().enabled("role:button[Send]")?);
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Send To", Duration::from_secs(5))?;
    Ok(())
}
