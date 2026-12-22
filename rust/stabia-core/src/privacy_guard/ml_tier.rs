// Optional ML confirmation tier. Core tier stays zero-ML and default. A learned detector can be
// plugged in via IMlEntityDetector as an opt-in confirmation signal: a value matching a requires_context rule
// but lacking a context keyword nearby is confirmed by an overlapping ML span prediction. A failed checksum
// vetoes regardless of what the model says — the tier can only recover recall, never introduce false positives.

use std::collections::HashMap;
use std::collections::HashSet;
use once_cell::sync::Lazy;

/// One entity found by an ML detector, with character offsets into the analysed text.
#[derive(Debug, Clone, PartialEq)]
pub struct MlSpan {
    pub start: usize,
    pub end: usize,
    pub value: String,
    pub label: String,
    pub confidence: f64,
}

/// A learned PII detector that can confirm bare values the context gate would otherwise reject.
pub trait IMlEntityDetector {
    /// Returns the entities found in `text`. Must not panic; return an empty Vec when unavailable.
    fn detect(&self, text: &str) -> Vec<MlSpan>;
}

/// Which analyzer categories each ML entity label is allowed to confirm.
pub static ML_LABEL_CATEGORIES: Lazy<MlLabelCategories> = Lazy::new(MlLabelCategories::new);

pub struct MlLabelCategories {
    table: HashMap<String, HashSet<String>>,
}

impl MlLabelCategories {
    pub fn new() -> Self {
        let personal_ids = vec![
            "Email", "Phone E.164", "Italian Tax Code (CF)", "Spanish Tax/ID Number (NIF/NIE)", "Polish PESEL",
            "Dutch BSN", "French Social Security (NIR)", "Swedish Personal ID", "Danish CPR Number", "Finnish Personal ID (Hetu)",
            "Irish PPSN", "Belgian National Registry", "Czech Birth Number", "Romanian Personal Code (CNP)", "Bulgarian EGN",
            "Croatian OIB", "Slovenian EMSO", "Lithuanian Personal Code", "Latvian Personal Code", "Estonian Personal ID",
            "German Tax ID (Steuer-Id)", "Hungarian Tax ID", "Portuguese Tax Number (NIF)", "Greek Tax Number (AFM)",
            "Cypriot ID Number", "Maltese ID Number", "Luxembourg National ID", "Slovak Birth Number",
        ];

        let mut table = HashMap::new();

        // phone number
        let mut phone_set = HashSet::new();
        phone_set.insert("Phone E.164".to_string());
        table.insert("phone number".to_string(), phone_set);

        // email address
        let mut email_set = HashSet::new();
        email_set.insert("Email".to_string());
        table.insert("email address".to_string(), email_set);

        // credit card number
        let mut cc_set = HashSet::new();
        cc_set.insert("Credit Card".to_string());
        table.insert("credit card number".to_string(), cc_set);

        // iban number / bank account number
        let mut iban_set = HashSet::new();
        iban_set.insert("IBAN".to_string());
        table.insert("iban number".to_string(), iban_set.clone());
        table.insert("bank account number".to_string(), iban_set.clone());
        table.insert("bank account number (iban)".to_string(), iban_set);

        // national identification number
        let mut nid_hset = HashSet::new();
        for s in &personal_ids {
            if *s != "Email" && *s != "Phone E.164" {
                nid_hset.insert(s.to_string());
            }
        }
        for extra in ["Maltese ID Number", "German ID Card", "UK National Insurance Number (NINO)", "Swiss AHV/AVS Number", "Chinese Resident ID Number"] {
            nid_hset.insert(extra.to_string());
        }
        table.insert("national identification number".to_string(), nid_hset);

        // tax identification number
        let mut tax_set = HashSet::new();
        for s in ["Italian Tax Code (CF)", "German Tax ID (Steuer-Id)", "Hungarian Tax ID", "Portuguese Tax Number (NIF)",
                  "Greek Tax Number (AFM)", "Polish VAT (NIP)", "Italian VAT Number", "Spanish Tax/ID Number (NIF/NIE)",
                  "Czech Business ID", "Russian Taxpayer ID (INN)", "Ukrainian Taxpayer Number (RNOKPP)"] {
            tax_set.insert(s.to_string());
        }
        table.insert("tax identification number".to_string(), tax_set);

        // social security number
        let mut ss_set = HashSet::new();
        ss_set.insert("French Social Security (NIR)".to_string());
        ss_set.insert("Austrian Social Insurance".to_string());
        ss_set.insert("Greek Social Security (AMKA)".to_string());
        table.insert("social security number".to_string(), ss_set);

        // gps coordinates
        let mut gps_set = HashSet::new();
        gps_set.insert("GPS Coordinates".to_string());
        table.insert("gps coordinates".to_string(), gps_set);

        // passport number
        table.insert("passport number".to_string(), HashSet::new());

        // driver license number
        table.insert("driver license number".to_string(), HashSet::new());

        // vehicle license plate
        let mut plate_set = HashSet::new();
        plate_set.insert("EU Vehicle License Plate".to_string());
        table.insert("vehicle license plate".to_string(), plate_set);

        // employee badge id
        let mut badge_set = HashSet::new();
        badge_set.insert("Employee / Badge ID".to_string());
        table.insert("employee badge id".to_string(), badge_set);

        // business identification number
        let mut biz_set = HashSet::new();
        biz_set.insert("French Business ID (SIREN/SIRET)".to_string());
        biz_set.insert("Austrian VAT (UID)".to_string());
        table.insert("business identification number".to_string(), biz_set);

        // credential or secret
        let mut cred_set = HashSet::new();
        cred_set.insert("Password/Secret".to_string());
        cred_set.insert("JWT/Token".to_string());
        table.insert("credential or secret".to_string(), cred_set);

        // social media handle
        let mut sm_set = HashSet::new();
        sm_set.insert("Social / Messenger Handle".to_string());
        table.insert("social media handle".to_string(), sm_set);

        // legal case number
        let mut lc_set = HashSet::new();
        lc_set.insert("Legal Case / File Number".to_string());
        table.insert("legal case number".to_string(), lc_set);

        // booking reference
        let mut br_set = HashSet::new();
        br_set.insert("PNR / Booking Code".to_string());
        table.insert("booking reference".to_string(), br_set);

        // minor age indicator
        let mut minor_set = HashSet::new();
        minor_set.insert("Minor Data (<16)".to_string());
        table.insert("minor age indicator".to_string(), minor_set);

        MlLabelCategories { table }
    }

    /// True when an ML entity `label` (e.g. "national identification number") may confirm `category`.
    pub fn allows(&self, label: Option<&str>, category: &str) -> bool {
        let key: String = (label.unwrap_or("").trim()).to_lowercase()
            .split('.')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        self.table.get(&key).map(|hs| hs.contains(category)).unwrap_or(false)
    }
}

impl Default for MlLabelCategories {
    fn default() -> Self {
        Self::new()
    }
}

impl From<&MlSpan> for serde_json::Value {
    fn from(span: &MlSpan) -> Self {
        serde_json::json!({
            "start": span.start,
            "end": span.end,
            "value": span.value,
            "label": span.label,
            "confidence": span.confidence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ml_label_categories_email() {
        assert!(ML_LABEL_CATEGORIES.allows(Some("email address"), "Email"));
    }

    #[test]
    fn test_ml_label_categories_phone() {
        assert!(ML_LABEL_CATEGORIES.allows(Some("phone number"), "Phone E.164"));
    }

    #[test]
    fn test_ml_label_categories_unknown() {
        assert!(!ML_LABEL_CATEGORIES.allows(Some("UnknownLabel"), "email address"));
    }

    #[test]
    fn test_ml_span_to_json() {
        let span = MlSpan {
            start: 0,
            end: 5,
            value: "hello".into(),
            label: "test".into(),
            confidence: 0.95,
        };
        let json: serde_json::Value = (&span).into();
        assert_eq!(json["start"], 0);
        assert_eq!(json["value"], "hello");
        assert_eq!(json["confidence"], 0.95);
    }
}
