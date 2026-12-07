//! What can go wrong, as values the UI words itself (the core's rule: words stay native).

use xenia_core::XeniaError;

use crate::platform::{PathsError, SecretsError};

/// Where the engine stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EngineStatus {
    /// Opening the secret store and the saved accounts.
    #[default]
    Starting,
    /// The saved accounts are open (each may still be restoring).
    Ready,
    /// The app can't run: nothing was opened, and nothing will be saved.
    Failed(StartError),
}

/// Why the engine couldn't start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    /// The platform's secret store isn't there or doesn't answer. Xenia never keeps sessions
    /// anywhere else.
    #[error(transparent)]
    Secrets(#[from] SecretsError),
    /// The app's folders can't be made.
    #[error(transparent)]
    Storage(#[from] PathsError),
    /// The engine's thread stopped.
    #[error("the engine stopped")]
    Stopped,
}

/// Why an action didn't happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    /// The core's answer: what the server or network said.
    #[error(transparent)]
    Core(#[from] XeniaError),
    /// The engine isn't running.
    #[error(transparent)]
    Unavailable(StartError),
    /// The account was still opening after a long wait.
    #[error("the account isn't ready")]
    AccountNotReady,
}
