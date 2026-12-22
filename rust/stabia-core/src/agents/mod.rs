//! The agent engine.

mod agent;
#[cfg(test)]
mod tests;

pub use agent::{Agent, AgentEvent, AgentSink, SendOutcome, SendResult, CUT_OFF_MARKER};
