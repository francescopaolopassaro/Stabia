//! Concrete model providers.

mod anthropic;
mod desireeia;
mod free_router;
mod mock;
mod ollama;
mod openai;
pub(crate) mod tool_text;

pub use anthropic::AnthropicProvider;
pub use desireeia::{unload as unload_local_models, DesireeIaProvider};
pub use free_router::FreeRouterProvider;
pub use mock::MockProvider;
pub use ollama::OllamaProvider;
pub use openai::{OpenAiCompatibleProvider, OpenAiOptions};
