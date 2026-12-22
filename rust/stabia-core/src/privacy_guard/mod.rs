// Stabia — Privacy Guard module re-exports.

pub mod rules_document;
pub mod validator_registry;
pub mod ml_tier;
pub mod privacy_session;
pub mod rule_loader;

// Re-export key types for convenience
pub use rules_document::RulesDocument;
pub use ml_tier::{MlSpan, IMlEntityDetector, MlLabelCategories};
pub use privacy_session::{PrivacySession, PlaceholderEntry, SessionSummaryItem, RestoreResult, IReadOnlySession};
pub use rule_loader::rules;
pub mod detector;
pub mod shield;
