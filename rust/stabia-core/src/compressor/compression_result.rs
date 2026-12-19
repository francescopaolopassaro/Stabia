// CompressionResult — Outcome of a compression operation: text, token counts,
// efficiency and sustainability estimates. Port of Caveman entities.

/// Approximate whitespace-based tokenization: split on whitespace, count runs.
pub fn approx_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.split_whitespace().count()
}

/// Result of a compression operation.
#[derive(Debug, Clone)]
pub struct CompressionResult {
    /// The compressed text (or the original input on error / level None).
    pub compressed_text: String,
    /// Approximate token count of the original input (whitespace-based).
    pub original_tokens: usize,
    /// Approximate token count of the compressed text.
    pub compressed_tokens: usize,
    /// GPT-tokenizer token count of the original input, when a tokenizer was supplied.
    pub gpt_original_tokens: usize,
    /// GPT-tokenizer token count of the compressed text, when a tokenizer was supplied.
    pub gpt_compressed_tokens: usize,
    /// Non-null when the operation failed or produced a warning.
    pub error_message: Option<String>,
}

impl CompressionResult {
    /// Create a new result with the given texts. Token counts are inferred lazily.
    pub fn new(compressed_text: String, original_text: &str) -> Self {
        Self {
            compressed_text,
            original_tokens: 0,     // computed on demand
            compressed_tokens: 0,   // computed on demand
            gpt_original_tokens: 0,
            gpt_compressed_tokens: 0,
            error_message: None,
        }
    }

    /// Create an error result.
    pub fn error(original_text: &str, error_message: impl Into<String>) -> Self {
        Self {
            compressed_text: original_text.to_string(),
            original_tokens: 0,
            compressed_tokens: 0,
            gpt_original_tokens: 0,
            gpt_compressed_tokens: 0,
            error_message: Some(error_message.into()),
        }
    }

    /// Tokens saved (never negative).
    pub fn saved_tokens(&self) -> usize {
        self.original_tokens()
            .saturating_sub(self.compressed_tokens())
    }

    /// Percentage of tokens removed, 0–100.
    pub fn efficiency_percentage(&self) -> f64 {
        let orig = self.original_tokens();
        if orig == 0 {
            return 0.0;
        }
        (self.saved_tokens() as f64) / (orig as f64) * 100.0
    }

    /// Estimated energy saved, in mWh (~0.005 mWh per saved token).
    pub fn estimated_energy_saved_mwh(&self) -> f64 {
        self.saved_tokens() as f64 * 0.005
    }

    /// Estimated CO2 avoided, in milligrams (~0.4 mg per mWh).
    pub fn estimated_co2_saved_mg(&self) -> f64 {
        self.estimated_energy_saved_mwh() * 0.4
    }

    /// GPT-tokenizer tokens saved (never negative).
    pub fn gpt_saved_tokens(&self) -> usize {
        self.gpt_original_tokens
            .saturating_sub(self.gpt_compressed_tokens)
    }

    /// True when an error message is set.
    pub fn has_error(&self) -> bool {
        self.error_message.is_some()
    }

    /// Compute original and compressed token counts lazily.
    pub fn compute_tokens(&mut self) -> &Self {
        self.original_tokens = approx_tokens(
            if self.has_error() { &self.compressed_text } else { &self.compressed_text },
        );
        self.compressed_tokens = approx_tokens(&self.compressed_text);
        self
    }

    /// Returns whether this result represents no-op compression
    /// (compressed length >= original length and no changes made).
    pub fn is_noop(&self, original_text: &str) -> bool {
        self.compressed_text.len() >= original_text.len() && !self.has_error()
    }
}

impl Default for CompressionResult {
    fn default() -> Self {
        Self {
            compressed_text: String::new(),
            original_tokens: 0,
            compressed_tokens: 0,
            gpt_original_tokens: 0,
            gpt_compressed_tokens: 0,
            error_message: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_approx_tokens_basic() {
        assert_eq!(approx_tokens("hello world"), 2);
        assert_eq!(approx_tokens(""), 0);
        assert_eq!(approx_tokens("  spaces  "), 1);
    }

    #[test]
    fn test_compression_result_tokens() {
        let mut r = CompressionResult::new("reduced".to_string(), "this is the original longer text");
        r.compute_tokens();
        assert!(r.saved_tokens() > 0);
        assert!(r.efficiency_percentage() > 0.0);
    }

    #[test]
    fn test_error_result() {
        let r = CompressionResult::error("original", "something broke");
        assert!(r.has_error());
        assert_eq!(r.compressed_text, "original");
    }
}
