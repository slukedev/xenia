//! New Message's words, as the SwiftUI app's `ComposeCopy` has them.

use xenia_core::Network;

pub const NEW_MESSAGE: &str = "New Message";
pub const NEW_GROUP: &str = "New Group";
pub const TO: &str = "To:";
pub const FROM: &str = "From:";
pub const NAME: &str = "Name:";
pub const GROUP_NAME: &str = "Group Name";
pub const ADD_PEOPLE: &str = "Add People";
pub const MESSAGE: &str = "Message";
pub const SEND: &str = "Send";
pub const CREATE: &str = "Create";
pub const OPEN: &str = "Open";
pub const CANCEL: &str = "Cancel";
pub const CLOSE: &str = "Close";
pub const NO_ACCOUNTS: &str = "No Accounts";
pub const NO_ACCOUNTS_BODY: &str = "Add an account to start a conversation.";
pub const SEARCHING: &str = "Searching";
pub const NO_GROUP_SERVICE: &str = "Your server doesn\u{2019}t host groups. Ask its administrator to turn them on.";

pub fn remove(name: &str) -> String {
    format!("Remove {name}")
}

/// The To field's placeholder before anyone is in it.
pub fn address_prompt(network: Network) -> &'static str {
    match network {
        Network::Matrix => "name or @name:server",
        Network::Xmpp => "name@example.org",
    }
}

/// Typed text that isn't anyone yet.
pub fn full_address(network: Network) -> &'static str {
    match network {
        Network::Matrix => "Type their full address, like @maya:matrix.org.",
        Network::Xmpp => "Type their full address, like maya@example.org.",
    }
}

/// Someone from another account typed in while the To line already has people.
pub fn same_account(account: &str) -> String {
    format!("Only people on {account} can be added.")
}

/// The message field's placeholder, naming the account when there are several.
pub fn message_placeholder(account: Option<&str>) -> String {
    match account {
        Some(account) => format!("Message \u{b7} {account}"),
        None => MESSAGE.to_owned(),
    }
}
