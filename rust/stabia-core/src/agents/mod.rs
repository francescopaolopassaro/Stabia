/// Agent engine — the core loop that coordinates LLM calls, tool execution, and turn management.
/// Equivalent to the C# Agent / AgentHost classes from KodinnCli.Core.Agents.

mod agent;
mod agent_host;

pub use agent::Agent;
pub use agent_host::AgentHost;
