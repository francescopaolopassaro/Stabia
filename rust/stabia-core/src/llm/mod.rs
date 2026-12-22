// LLM abstraction layer — trait and types that work on any platform.
// This module defines the HAL for all cloud and local model providers.

pub mod catalog;
pub mod context_window;
pub mod images;
pub mod probe;
pub mod failover;
pub(crate) mod http;
pub mod models;
pub mod guard;
pub mod providers;
pub mod thinking;
pub mod traits;

pub use catalog::{create_provider, presets, ProviderConfig, ProviderKind, ProviderPreset};
pub use context_window::ContextWindow;
pub use failover::FailoverRouter;
pub use models::*;
pub use providers::{
    AnthropicProvider, DesireeIaProvider, FreeRouterProvider, MockProvider, OllamaProvider,
    OpenAiCompatibleProvider,
};
pub use traits::{LlmProvider, LlmStream, ProviderError, UsageStats};
