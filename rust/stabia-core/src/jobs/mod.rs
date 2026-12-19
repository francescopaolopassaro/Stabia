/// Tool execution and job registry — the system that runs commands, reads/writes files, searches codebase.
/// Equivalent to the C# Jobs / ToolRegistry from KodinnCli.Core.Jobs.

mod tool;
mod tool_registry;
mod exec_context;

pub use tool::*;
pub use tool_registry::ToolRegistry;
pub use exec_context::ExecContext;

/// Alias for compatibility with code that references `JobContext`.
pub use ExecContext as JobContext;
