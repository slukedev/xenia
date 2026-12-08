//! Adding accounts, settings and their failure states, on a real engine with a Messenger of its
//! own: secrets in memory, files in a temporary folder. The sign-in tests that need a server use
//! the local Synapse of `scripts/dev/homeserver.sh` and are skipped when it isn't running.

use std::{sync::Arc, time::Duration};

use nsh_core::{
    element::{JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DialogAnswer, Headless, MemoryStorage};
use xenia_app::{
    engine::{self, AppStore, Bridge, EngineOptions, SecretsSource},
    platform::UnavailableSecrets,
    screens, theme,
};

const LOCAL_SYNAPSE: &str = "http://localhost:8008";
const LOCAL_PASSWORD: &str = "relay-dev-password";
const SLOW: Duration = Duration::from_secs(30);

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
struct ScreenProps {
    engine: Prop<Option<TestEngine>>,
    screen: Prop<String>,
}

/// One of the accounts agent's screens on the test's store.
#[component]
fn ScreenHarness(props: ScreenProps) -> impl IntoElement {
    let Some(engine) = props.engine.get_untracked() else { return view().into_element() };
    let _store = AppStore::new(engine.0);
    theme::install();
    let done = signal(false);
    let body = match props.screen.get_untracked().as_str() {
        "welcome" => screens::welcome_screen().into_element(),
        "settings" => screens::settings_screen().into_element(),
        _ => screens::add_account_flow(move || done.set(true)).into_element(),
    };
    view().flex_1().child(body).child(text(move || if done.get() { "flow:done" } else { "flow:open" })).into_element()
}

fn start(options: EngineOptions, screen: &str, storage: Option<Arc<MemoryStorage>>) -> Headless {
    let engine = TestEngine(Bridge::start(options));
    let screen = screen.to_owned();
    let root = Root::new::<ScreenHarness>(move || ScreenProps {
        engine: Prop::from(Some(engine.clone())),
        screen: Prop::from(screen.clone()),
    });
    let mut config = EngineConfig::new(root);
    if let Some(storage) = storage {
        config.storage = Some(storage);
    }
    Headless::start(config).expect("the engine starts")
}

fn synapse_running() -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], 8008).into(), Duration::from_millis(300)).is_ok()
}

/// Opens the Matrix form and fills it in.
fn fill_matrix(app: &mut Headless, server: &str, username: &str, password: &str) -> Result<(), String> {
    app.wait_for_within("text:Matrix", SLOW)?;
    app.press("text:Matrix")?;
    app.wait_for("label:Server")?;
    app.clear("label:Server")?;
    app.type_text("label:Server", server)?;
    app.type_text("label:Username", username)?;
    app.type_text("label:Password", password)
}

#[test]
fn welcome_has_one_action_that_leads_to_the_networks() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), "welcome", None);
    app.wait_for("text:Xenia")?;
    app.press("text:Add Account")?;
    app.wait_for("text:Matrix")?;
    assert!(app.screen().shows("XMPP"));
    Ok(())
}

#[test]
fn a_server_that_isnt_an_address_is_caught_before_the_core() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), "add", None);
    fill_matrix(&mut app, "not a server", "luke", "secret")?;
    app.wait_for("text:Enter a server like matrix.org.")?;
    assert!(app.press("role:button[Sign In]").is_err(), "Sign In waits for a valid server");
    assert!(app.screen().shows("flow:open"));
    // An edit puts the server back to Checking at once: Sign In waits for the check.
    app.clear("label:Server")?;
    app.type_text("label:Server", "matrix.example.org")?;
    app.wait_for("text:Checking…")?;
    assert!(app.press("role:button[Sign In]").is_err(), "Sign In waits for the new server's check");
    // A plain-http server that isn't this machine is refused too.
    app.clear("label:Server")?;
    app.type_text("label:Server", "http://matrix.example.org")?;
    app.wait_for("text:Enter a server like matrix.org.")?;
    Ok(())
}

#[test]
fn a_server_that_doesnt_answer_says_so() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), "add", None);
    // Nothing listens on port 9 here: the same failure as being offline.
    fill_matrix(&mut app, "http://127.0.0.1:9", "luke", "secret")?;
    app.wait_for_within("text:Xenia can’t reach the server, so check the address and your connection.", SLOW)?;
    app.press("text:Sign In")?;
    assert!(app.screen().shows("flow:open"));
    Ok(())
}

#[test]
fn a_keyring_that_doesnt_answer_is_named() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let options = EngineOptions {
        secrets: SecretsSource::Given(Arc::new(UnavailableSecrets)),
        ..engine::ephemeral_options(dir.path())
    };
    let mut app = start(options, "add", None);
    app.wait_for_within("text:XMPP", SLOW)?;
    app.press("text:XMPP")?;
    app.wait_for("label:Address")?;
    app.type_text("label:Address", "luke@localhost")?;
    app.type_text("label:Password", "secret")?;
    // Sign In waits for the server's check.
    app.wait_for_gone("text:Checking…", SLOW)?;
    app.press("text:Sign In")?;
    app.wait_for_within("text:Xenia can’t reach this device’s keyring, so unlock it and try again.", SLOW)?;
    Ok(())
}

#[test]
fn a_wrong_password_says_so_and_clears_the_field() -> Result<(), String> {
    if !synapse_running() {
        eprintln!("skipped: no local Synapse on 127.0.0.1:8008");
        return Ok(());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), "add", None);
    fill_matrix(&mut app, LOCAL_SYNAPSE, "alex", "not-the-password")?;
    app.wait_for_within("text:localhost:8008", SLOW)?;
    app.press("text:Sign In")?;
    app.wait_for_within("text:The username or password is incorrect.", SLOW)?;
    assert!(!app.screen().shows("not-the-password"), "the password never stays in the field");
    Ok(())
}

#[test]
fn signing_in_then_removing_the_account_asks_first() -> Result<(), String> {
    if !synapse_running() {
        eprintln!("skipped: no local Synapse on 127.0.0.1:8008");
        return Ok(());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let options = engine::ephemeral_options(dir.path());
    let mut app = start(options.clone(), "add", None);
    fill_matrix(&mut app, LOCAL_SYNAPSE, "alex", LOCAL_PASSWORD)?;
    // Sign In waits for the server's check.
    app.wait_for_within("text:localhost:8008", SLOW)?;
    app.press("text:Sign In")?;
    app.wait_for_within("text:flow:done", SLOW)?;
    drop(app);

    // The same folders and keyring: the account is there, in Settings > Accounts.
    let mut settings = start(options, "settings", None);
    settings.wait_for_within("text:@alex:localhost", SLOW)?;
    settings.press("text:@alex:localhost")?;
    settings.wait_for_within("text:Remove Account…", SLOW)?;

    // Cancel keeps it.
    settings.answer_dialogs_myself();
    settings.press("text:Remove Account…")?;
    let asked = settings.pending_dialog().map(|d| d.title.clone().unwrap_or_default());
    assert!(asked.is_some_and(|t| t.starts_with("Remove")), "a confirmation is shown first");
    settings.answer_dialog(DialogAnswer::Press("Cancel".into()))?;
    settings.wait(Duration::from_millis(300))?;
    assert!(settings.screen().shows("Remove Account…"));

    // Remove removes it.
    settings.press("text:Remove Account…")?;
    settings.answer_dialog(DialogAnswer::Press("Remove".into()))?;
    settings.wait_for_gone("text:Remove Account…", SLOW)?;
    Ok(())
}

#[test]
fn a_privacy_choice_is_kept_for_the_next_launch() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let storage = MemoryStorage::new([]);
    let mut app = start(engine::ephemeral_options(dir.path()), "settings", Some(storage.clone()));
    app.wait_for_within("text:Privacy", SLOW)?;
    app.press("text:Privacy")?;
    app.wait_for("text:People see when you’ve read their messages.")?;
    app.press("role:switch[Read Receipts]")?;
    app.wait_for("text:/^People don’t see when you’ve read/")?;
    assert_eq!(storage.entries().get("xenia.read-receipts").map(String::as_str), Some("0"));
    drop(app);

    let again = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(again.path()), "settings", Some(storage));
    app.wait_for_within("text:Privacy", SLOW)?;
    app.press("text:Privacy")?;
    app.wait_for("text:/^People don’t see when you’ve read/")?;
    Ok(())
}

#[test]
fn appearance_and_contrast_are_kept() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let storage = MemoryStorage::new([]);
    let mut app = start(engine::ephemeral_options(dir.path()), "settings", Some(storage.clone()));
    app.wait_for_within("text:Appearance", SLOW)?;
    app.press("text:Appearance")?;
    app.wait_for_within("text:Dark", SLOW)?;
    app.press("text:Dark")?;
    app.press("role:switch[Increase Contrast]")?;
    let entries = storage.entries();
    assert_eq!(entries.get("xenia.appearance").map(String::as_str), Some("dark"));
    assert_eq!(entries.get("xenia.increase-contrast").map(String::as_str), Some("1"));
    Ok(())
}

#[test]
fn conversation_and_privacy_choices_are_kept() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let storage = MemoryStorage::new([]);
    let mut app = start(engine::ephemeral_options(dir.path()), "settings", Some(storage.clone()));
    app.wait_for_within("text:Conversations", SLOW)?;
    app.press("text:Conversations")?;
    app.wait_for_within("role:switch[Color-Code People]", SLOW)?;
    app.press("role:switch[Color-Code People]")?;
    app.wait_for("text:Each person’s name gets its own color.")?;
    assert_eq!(storage.entries().get("xenia.color-code-people").map(String::as_str), Some("1"));
    // One color for every bubble: the palette shows.
    app.press("role:switch[Match Account Color]")?;
    app.wait_for("label:Indigo")?;
    app.press("label:Indigo")?;
    assert_eq!(storage.entries().get("xenia.bubble-color").map(String::as_str), Some("5"));
    assert_eq!(storage.entries().get("xenia.bubbles-match-account").map(String::as_str), Some("0"));
    drop(app);

    let again = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(again.path()), "settings", Some(storage.clone()));
    app.wait_for_within("text:Privacy", SLOW)?;
    app.press("text:Privacy")?;
    app.wait_for("role:switch[Share Typing Status]")?;
    app.press("role:switch[Share Typing Status]")?;
    assert_eq!(storage.entries().get("xenia.typing-status").map(String::as_str), Some("0"));
    // Encrypted previews are a choice only while previews are on.
    app.wait_for("role:switch[Previews in Encrypted Conversations]")?;
    app.press("role:switch[Show Link Previews]")?;
    app.wait_for_gone("role:switch[Previews in Encrypted Conversations]", SLOW)?;
    assert_eq!(storage.entries().get("xenia.link-previews").map(String::as_str), Some("0"));
    Ok(())
}

#[test]
fn storage_says_what_photos_and_files_take() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut app = start(engine::ephemeral_options(dir.path()), "settings", None);
    // The row says the size before the page opens.
    app.wait_for_within("text:None", SLOW)?;
    app.press("text:Storage")?;
    app.wait_for_within("text:Photos and Files", SLOW)?;
    app.wait_for_within("text:None", SLOW)?;
    assert!(!app.screen().enabled("label:Clear Photos and Files")?, "nothing to clear");
    Ok(())
}
