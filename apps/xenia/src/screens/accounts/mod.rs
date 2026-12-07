//! Accounts: the first-run welcome, adding Matrix and XMPP accounts, making an XMPP account,
//! invitations and contact codes, and signing in again.

pub mod copy;
mod create;
mod flow;
mod invite;
pub(crate) mod nav;
mod sign_in;

pub use create::{link_host, valid_link};
pub use flow::{
    AccountRoute, FlowActions, account_page, add_account_flow, add_account_flow_at, sign_in_again_flow, welcome_screen,
};
pub use invite::contact_code;
pub use sign_in::{
    ServerLine, display_server, matrix_username, network_tile, valid_server, valid_xmpp_address, xmpp_domain,
};
