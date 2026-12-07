# Architecture

```
src/
  lib.rs           the native module and the root: App, root(store)
  main.rs          the desktop binary (cargo run); phones start through nsh run/package
  shell.rs         the root's content until screens land
  engine/          the bridge to xenia-core and the store the screens read
  platform/        secret store, storage paths and client config per platform
  ui/, theme       the design system (see DESIGN.md)
tests/app.rs       the app headless on a real Messenger, secrets in memory, files in a temp folder
```

## Threads

- **UI thread.** Owns every signal. Components and bindings run here and never wait on the core.
- **Engine thread** (`xenia-engine`). One `Messenger` for the app's life, on a single-threaded tokio runtime. It
  opens the secret store, makes the folders and builds the Messenger there, so a slow keyring never blocks a frame.
  Every command is a job sent over an unbounded channel and spawned there, so commands never wait on each other.
- **Core threads.** `xenia-core` runs network and storage on its own runtime and calls `MessengerListener` from it.

The listener (`engine::bridge`) only queues events: under one lock it updates a snapshot (accounts, organize
settings, the list mirror, encryption) and sends the event to the UI's channel in order. List shapes are merged into
`Lists` and the `Directory` off the UI thread; an unchanged list keeps its `Arc`, so readers see it as equal. A
store that subscribes late gets the snapshot first, then the events after it.

On the UI thread, `AppStore` awaits that channel in an NSH `spawn`, takes every event that is ready, merges
consecutive list events, and applies them in one `batch`.

## The store

`AppStore` is `Copy`: closures and list rows capture it like a signal. The root makes one per surface and provides it
as context; read it with `engine::app_store()`. Each read method reads a signal, so a binding that calls it reruns
when that value changes.

### Reading

| Method | Returns |
| --- | --- |
| `status()` | `EngineStatus`: `Starting`, `Ready`, `Failed(StartError)` |
| `phase()` | `Phase`: `Launching`, `Welcome` (no accounts), `Ready`, `Failed(StartError)` |
| `accounts()` | `Shared<Vec<AccountInfo>>`, in the user's order |
| `account(&AccountId)` | `Option<AccountInfo>` |
| `signed_in_accounts()` | `Vec<AccountInfo>` |
| `has_several_accounts()` | `bool` |
| `accounts_in(&ListSource)` | `Vec<AccountInfo>` shown in that list |
| `organize()` | `OrganizeSettings` (mode, categories), with changes shown before the core confirms |
| `lists()` | `Shared<Lists>`: `revision`, `is_loaded`, `query`, `together`, `accounts`, `categories` |
| `list(&ListSource)` | `ListView { list: Shared<ConversationList>, is_loaded }` |
| `lists_loaded()` | `bool`, false until the core's first lists for the current query |
| `query()` | `ListQuery` as chosen, at once; `lists().query` is the one the lists answer |
| `directory()` | `Shared<Directory>`: every conversation by `ConversationRef`, `newest_first()` |
| `conversation(&ConversationRef)` | `Option<ConversationSummary>` |
| `list_changes()` | `Shared<DirectoryChanges>`: `changed`, `now_read`, `removed` since the last lists |
| `pending(&ConversationRef)` | `Option<PendingChange>`: an action shown before the core confirms it |
| `shown(&ConversationSummary)` | `ShownConversation`: unread, unread kind, pinned, muted with pending changes applied |
| `encryption(&AccountId)` | `Option<EncryptionStatus>` |
| `connection_notice(&ListSource)` | `Option<(ConnectionState, Option<AccountInfo>)>`; `None` when all is well. Connecting stays quiet for 2 s |
| `verification()` | `Option<VerificationRequest { account_id, peer }>` |
| `incoming()` | `Shared<Vec<Numbered<IncomingMessage>>>`, the newest 64, each with a `seq` |
| `error()` | `Option<Numbered<ActionError>>`, the error to show now |
| `open_conversation()` | `Option<ConversationRef>` |

`ListSource` is `Together`, `Category(String)` or `Account(AccountId)`. `Shared<T>` wraps an `Arc<T>`, derefs to
`T` and compares by pointer, so a signal holding it only notifies on a real change.

### Acting

Every action returns at once. Actions on conversations and account appearance show the result first, then revert
and call `present` if the core refuses. A change the lists never confirm settles after 5 s.

| Method | Effect |
| --- | --- |
| `add_account(AccountCredentials, Option<AccountAppearance>) -> Reply<AccountInfo>` | Signs in; await the reply for the sign-in error |
| `appearance_for_new() -> AccountAppearance` | The next unused avatar color |
| `sign_in_again(AccountId, AccountCredentials) -> Reply<AccountInfo>` | For an account in `SignedOut` |
| `remove_account(AccountId) -> Reply<()>` | Signs out and forgets the account |
| `update_account(AccountId, AccountAppearance)` | Name and color, optimistic |
| `reorder_accounts(Vec<AccountId>)` | Optimistic |
| `set_organize_mode(OrganizeMode)`, `set_account_category(AccountId, Option<String>)` | Optimistic |
| `change_organize(OrganizeSettings, work)` | Any other category change: shows `OrganizeSettings`, then runs `work` |
| `set_list_filter(ListFilter)`, `set_list_kind(Option<Scope>)`, `set_list_text(impl Into<String>)` | The query; only the newest reaches the core |
| `set_unread`, `set_pinned`, `set_archived` `(ConversationRef, bool)` | Optimistic |
| `set_notification_mode(ConversationRef, NotificationMode)`, `leave(ConversationRef)` | Optimistic |
| `mark_all_read(Vec<AccountId>, Option<Scope>)` | Optimistic for the conversations shown |
| `take_verification() -> Option<VerificationRequest>` | Takes the request to show it once |
| `set_open_conversation(Option<ConversationRef>)` | Tells the core which conversation is on screen, for notifications |
| `set_active(bool)`, `set_rooms_notify_for_all(bool)` | Notification context |
| `set_send_read_receipts(bool)`, `set_show_membership_changes(bool)` | Settings |
| `pause()`, `resume()`, `network_changed()` | Called by `follow_lifecycle`; screens don't need them |
| `present(ActionError)`, `dismiss_error()` | The error banner |

### Anything else the core offers

For reads the store doesn't keep (members, profiles, search, a timeline page), send work to the engine:

```rust
let reply: Reply<Vec<Person>> = store.call(move |m| async move { m.search_people(account, query).await });
```

- `request(work) -> Reply<T>` runs `work(Arc<Messenger>)` and answers with its value.
- `call(work)` is the same for calls that return `Result<T, XeniaError>`.
- `call_for(account, work)` first waits until that account has restored. It answers `NotSignedIn`,
  `UnknownAccount` or `AccountNotReady` (after 120 s) instead of running on the wrong account.

`Reply<T>` is a future of `Result<T, ActionError>`; await it inside `spawn` on the UI thread. When a newer request
replaces an older one (search as you type, the profile on screen), use `Latest`:

```rust
let latest = Latest::new();
latest.apply(reply, move |answer| match answer {
    Ok(people) => results.set(people),
    Err(error) => store.present(error),
});
```

`apply` cancels the wait for the older reply and applies an answer only if no newer request began. `begin()`,
`is_current(Ticket)` and `cancel()` are there for work that isn't a single reply.

### Errors

- `StartError`: `Secrets(SecretsError)`, `Storage(PathsError)` or `Stopped`. The app shows it and does nothing
  else.
- `ActionError`: `Core(XeniaError)`, `Unavailable(StartError)` or `AccountNotReady`.

## Platform

- **Secrets** (`platform::secrets`). The `keyring-core` stores: Keychain on macOS, the data protection keychain on
  iOS, Credential Manager on Windows, Secret Service on Linux and the BSDs, Android Keystore. Service
  `dev.xenia.session`. At start the store writes, reads and deletes a probe. If that fails the app stops with
  `SecretsError::Unavailable` and writes nothing. There is no file fallback. Windows limits a credential to 2560 bytes,
  so values longer than 2048 are split across entries.
- **Paths** (`platform::paths`). Data under NSH's `data_dir()` (`<app support>/dev.xenia.app`; Android
  `files/nsh/dev.xenia.app`) in `stores/`. Cache in the platform cache folder: `~/.cache/dev.xenia.app`,
  `~/Library/Caches/dev.xenia.app`, `%LOCALAPPDATA%\dev.xenia.app`, Android `cache/nsh/dev.xenia.app`. Folders
  are made private (0700) on Unix.
- **Lifecycle** (`engine::follow_lifecycle`). iOS and Android stop syncing in the background and resume on return.
  The desktops keep syncing for notifications. A new network or a wake from sleep tells the core to reconnect.

## Tests

`tests/app.rs` starts the app with `engine::ephemeral_options(dir)`: `MemorySecrets` and a temp folder, no network.
Use `Bridge::start(options)` and `AppStore::new(bridge)` in a harness component. `platform::UnavailableSecrets`
shows the keyring failure.
