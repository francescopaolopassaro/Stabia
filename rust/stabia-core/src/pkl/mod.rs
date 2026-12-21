// PKL Parser module — parses a strict subset of the Pkl configuration language
// and returns serde_json::Value for seamless integration with existing serde derives.
// This replaces the previous serde_yaml dependency throughout stabia-core.

mod parser;

pub use parser::parse_pkl;
