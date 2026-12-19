/// Session management — represents a single agent conversation thread.
/// Equivalent to the C# Session / SessionManager classes from KodinnCli.Core.Sessions.
mod session;
mod session_manager;

pub use session::Session;
pub use session_manager::SessionManager;
