//! Signs the app's folders and secret store in to accounts on a local test server, through the
//! core's own sign-in, so `scripts/demo.sh` can launch the app already signed in. Debug builds
//! only, and only for servers on this machine.
//!
//!   XENIA_DEMO_PASSWORD=... cargo run -p xenia-app --example demo_sign_in -- \
//!       matrix:luke@localhost:8008 xmpp:luke@localhost
//!
//! Uses the same folders and secret store as the app (`$XDG_DATA_HOME`, `$XDG_CACHE_HOME`, the
//! Secret Service on the session bus), so run it with the environment the app will get. Accounts
//! already signed in are left as they are.

use std::{process::ExitCode, sync::Arc, time::Duration};

use xenia_app::platform::{self, StoragePaths};
use xenia_core::{
    AccountAppearance, AccountCredentials, AccountId, AccountInfo, AccountState, EncryptionStatus, IncomingMessage,
    ListChange, Messenger, MessengerListener, Network, SecretStore, VerificationPeer,
};

/// What `matrix:user@server` or `xmpp:user@domain` asks for.
struct Wanted {
    network: Network,
    user: String,
    server: String,
}

impl Wanted {
    fn parse(spec: &str) -> Result<Self, String> {
        let (network, rest) = spec.split_once(':').ok_or_else(|| format!("{spec}: expected network:user@server"))?;
        let network = match network {
            "matrix" => Network::Matrix,
            "xmpp" => Network::Xmpp,
            other => return Err(format!("{other}: the network is matrix or xmpp")),
        };
        let (user, server) = rest.split_once('@').ok_or_else(|| format!("{spec}: expected network:user@server"))?;
        if user.is_empty() || !is_loopback(server) {
            return Err(format!("{spec}: only accounts on this machine (localhost, 127.0.0.1, [::1])"));
        }
        Ok(Self { network, user: user.to_owned(), server: server.to_owned() })
    }

    /// The address the core reports for the account once signed in.
    fn address(&self) -> String {
        match self.network {
            Network::Matrix => format!("@{}:{}", self.user, host(&self.server)),
            Network::Xmpp => format!("{}@{}", self.user, host(&self.server)),
        }
    }

    fn credentials(&self, password: String) -> AccountCredentials {
        match self.network {
            Network::Matrix => {
                AccountCredentials::Matrix { server: self.server.clone(), username: self.user.clone(), password }
            }
            Network::Xmpp => AccountCredentials::Xmpp { address: self.address(), password },
        }
    }
}

/// The host of `server` ("localhost:8008", "http://127.0.0.1:8008", "[::1]"), without port.
fn host(server: &str) -> &str {
    let rest = server.split_once("://").map_or(server, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next().unwrap_or_default();
    }
    authority.split(':').next().unwrap_or_default()
}

fn is_loopback(server: &str) -> bool {
    let scheme_ok = server.split_once("://").is_none_or(|(scheme, _)| matches!(scheme, "http" | "https"));
    scheme_ok && matches!(host(server), "localhost" | "127.0.0.1" | "::1")
}

/// The app's UI isn't here: the core's reports go nowhere.
struct Quiet;

impl MessengerListener for Quiet {
    fn on_accounts_changed(&self, _: Vec<AccountInfo>) {}
    fn on_lists_changed(&self, _: ListChange) {}
    fn on_incoming_message(&self, _: IncomingMessage) {}
    fn on_encryption_changed(&self, _: AccountId, _: EncryptionStatus) {}
    fn on_verification_request(&self, _: AccountId, _: VerificationPeer) {}
}

fn main() -> ExitCode {
    if !cfg!(debug_assertions) {
        eprintln!("demo_sign_in runs in debug builds only");
        return ExitCode::FAILURE;
    }
    let wanted: Result<Vec<Wanted>, String> = std::env::args().skip(1).map(|a| Wanted::parse(&a)).collect();
    let wanted = match wanted {
        Ok(wanted) if !wanted.is_empty() => wanted,
        Ok(_) => {
            eprintln!("usage: demo_sign_in matrix:user@localhost:8008 [xmpp:user@localhost ...]");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let Ok(password) = std::env::var("XENIA_DEMO_PASSWORD") else {
        eprintln!("set XENIA_DEMO_PASSWORD to the test accounts' password");
        return ExitCode::FAILURE;
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_time().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("no runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(sign_in(wanted, password))
}

async fn sign_in(wanted: Vec<Wanted>, password: String) -> ExitCode {
    let secrets: Arc<dyn SecretStore> = match platform::secrets::system_store() {
        Ok(store) => store,
        Err(e) => {
            eprintln!("secret store: {e}");
            return ExitCode::FAILURE;
        }
    };
    let paths = match StoragePaths::for_app(None).and_then(|p| p.create().map(|()| p)) {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("folders: {e}");
            return ExitCode::FAILURE;
        }
    };
    let messenger = Messenger::new(platform::client_config(&paths), secrets, Arc::new(Quiet));
    Arc::clone(&messenger).start().await;
    for _ in 0..120 {
        if !messenger.accounts().iter().any(|a| a.state == AccountState::Restoring) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let mut failed = false;
    for (index, account) in wanted.iter().enumerate() {
        let address = account.address();
        let signed_in = messenger.accounts().iter().any(|a| {
            a.network == account.network && a.address.as_deref() == Some(&address) && a.state == AccountState::SignedIn
        });
        if signed_in {
            println!("{address}: already signed in");
            continue;
        }
        let appearance = AccountAppearance { name: String::new(), color: index as u32, symbol: String::new() };
        match Arc::clone(&messenger).add_account(account.credentials(password.clone()), appearance).await {
            Ok(info) => println!("{}: signed in", info.address.unwrap_or(address)),
            Err(e) => {
                eprintln!("{address}: {e}");
                failed = true;
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machine() {
        assert!(Wanted::parse("matrix:luke@localhost:8008").is_ok());
        assert!(Wanted::parse("matrix:luke@http://127.0.0.1:8008").is_ok());
        assert!(Wanted::parse("matrix:luke@[::1]:8008").is_ok());
        assert!(Wanted::parse("xmpp:luke@localhost").is_ok());
        assert!(Wanted::parse("matrix:luke@matrix.org").is_err());
        assert!(Wanted::parse("matrix:luke@localhost.example.org").is_err());
        assert!(Wanted::parse("matrix:luke@ftp://localhost").is_err());
        assert!(Wanted::parse("xmpp:luke@127.0.0.2").is_err());
        assert!(Wanted::parse("irc:luke@localhost").is_err());
    }

    #[test]
    fn addresses() {
        assert_eq!(Wanted::parse("matrix:luke@localhost:8008").map(|w| w.address()).as_deref(), Ok("@luke:localhost"));
        assert_eq!(Wanted::parse("xmpp:luke@localhost").map(|w| w.address()).as_deref(), Ok("luke@localhost"));
    }
}
