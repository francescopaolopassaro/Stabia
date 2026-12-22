//! The agent engine.

mod agent;
pub mod background;
pub mod cron;
pub mod shells;
pub mod bots;
pub mod team;
pub mod checkpoints;
pub mod cognition;
pub mod copies;
mod review;
pub mod colleagues;
pub mod extensions;
pub mod hooks;
pub mod instructions;
pub mod market;
pub mod types;
pub mod memory;
pub mod plugins;
#[cfg(test)]
mod tests;

pub use agent::{Advisor, Agent, AgentEvent, AgentSink, Inbox, ModelByName, SendOutcome, SendResult, CUT_OFF_MARKER};
