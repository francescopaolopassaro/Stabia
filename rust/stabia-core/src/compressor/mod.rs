// Stabia Compressor — Deterministic NLP prompt compression pipeline.
// Port of Caveman: code comment stripping, structured content minification,
// context file aggregation. Energy/CO2 savings estimates included.

mod compression_result;
mod code_compressor;
mod structured_compressor;
mod context_compressor;
mod comment_stripper;

pub use compression_result::{CompressionResult, approx_tokens};
pub use code_compressor::{CodeCompressor, CodeCompressionLevel};
pub use structured_compressor::StructuredCompressor;
pub use context_compressor::{ContextCompressor, ContextFilePatterns};
pub use comment_stripper::{CommentStripper, Dialect, StripResult};
pub mod squeeze;
