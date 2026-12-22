//! Finds the personal data in a text. A port of the matching of `Caveman.PrivacyGuard` (the
//! library Kodinn uses), with its rules for the EU countries and a few others embedded as PKL.
//!
//! What keeps a number from being mistaken: a checksum vetoes; a shape that anything could have
//! (a run of digits) counts only near a word that says what it is; and a word such as "invoice"
//! or "id" nearer on its left takes it back.
//!
//! Added for a coding agent, where code must not be read as personal data: developer secrets,
//! bare domains only with a scheme or `www.`, handles only in a sentence about contacts, and no
//! "secret" that is plainly an expression or a type.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

/// Characters each side in which a word says what a value is.
const CONTEXT: usize = 25;
/// And in which one says it is something else.
const NEGATIVE: usize = 40;
/// Shorter keywords must stand alone: "tel" is not in "hotel".
const WHOLE_WORD_BELOW: usize = 6;

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    global_negative_keywords: Vec<String>,
    countries: Vec<Country>,
}

#[derive(Deserialize)]
struct Country {
    rules: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    category: String,
    pattern: String,
    #[serde(default)]
    validator_name: String,
    #[serde(default)]
    requires_context: bool,
    #[serde(default)]
    context_keywords: Vec<String>,
    #[serde(default)]
    negative_keywords: Vec<String>,
}

/// Words that label a number as something that is not personal data.
const NEGATIVE_WORDS: &[&str] = &[
    "codice articolo", "articolo", "fattura", "ordine", "protocollo", "anno", "pratica", "lotto", "matricola",
    "seriale", "bolla", "ddt", "preventivo", "rif", "riferimento", "cod", "invoice", "order", "article", "sku",
    "serial", "ticket", "tracking", "reference", "ref", "part number", "item", "batch", "lot", "version", "build",
    "year", "facture", "commande", "référence", "numéro de série", "rechnung", "bestellung", "artikel",
    "artikelnummer", "seriennummer", "referenz", "auftrag", "los", "factura", "pedido", "artículo", "referencia",
    "número de serie", "lote", "fatura", "encomenda", "artigo", "número de série", "factuur", "bestelling",
    "artikelnr", "faktura", "zamówienie", "artykuł", "id", "uuid", "guid", "pzo", "timestamp", "epoch", "codice",
    // What a developer's logs and code number.
    "pid", "ppid", "commit", "request", "row", "isbn", "offset", "seed", "hash",
];

/// Secrets a developer's files hold, which the library's rules do not name.
const DEVELOPER: &[(&str, &str)] = &[
    ("Private Key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----"),
    (
        "API Key",
        r"\b(?:sk-[A-Za-z0-9_\-]{16,}|nvapi-[A-Za-z0-9_\-]{16,}|gh[pousr]_[A-Za-z0-9]{30,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_\-]{35}|xox[abp]-[A-Za-z0-9\-]{10,})",
    ),
    ("Password/Secret", r#"(?i)(?:password|passwd|pwd|secret|token|api[_-]?key)\b["']?\s*[:=]\s*["']?(?P<value>[^\s"',;]{6,})"#),
    ("Password/Secret", r"(?i)\bbearer\s+(?P<value>[A-Za-z0-9._~+/\-]{16,})"),
];

pub(crate) struct Rule {
    pub category: String,
    pattern: Regex,
    validator: String,
    requires_context: bool,
    context: Vec<String>,
    negative: Vec<String>,
}

impl Rule {
    pub(crate) fn custom(category: &str, pattern: &str) -> Result<Self, String> {
        Ok(Self {
            category: category.to_string(),
            pattern: Regex::new(pattern).map_err(|e| format!("rule '{category}': {e}"))?,
            validator: String::new(),
            requires_context: false,
            context: Vec::new(),
            negative: Vec::new(),
        })
    }
}

struct Library {
    rules: Vec<Rule>,
    negative: Vec<String>,
}

static LIBRARY: LazyLock<Library> = LazyLock::new(|| {
    let document: Document = crate::pkl::parse_pkl(include_str!("../../assets/privacy-rules.pkl"))
        .and_then(|value| Ok(serde_json::from_value(value)?))
        .expect("the embedded rules are valid");
    let lower = |words: Vec<String>| words.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>();
    let mut rules: Vec<Rule> = DEVELOPER.iter().map(|(c, p)| Rule::custom(c, p).expect("a valid expression")).collect();
    rules.extend(document.countries.into_iter().flat_map(|c| c.rules).map(|e| Rule {
        // The library matches without regard to case.
        pattern: Regex::new(&format!("(?i){}", e.pattern)).expect("the embedded expressions are valid"),
        context: lower(e.context_keywords),
        negative: lower(e.negative_keywords),
        category: e.category,
        validator: e.validator_name,
        requires_context: e.requires_context,
    }));
    let mut negative = lower(document.global_negative_keywords);
    negative.extend(NEGATIVE_WORDS.iter().map(|w| w.to_string()));
    Library { rules, negative }
});

/// Every category there is a rule for.
pub fn categories() -> Vec<&'static str> {
    let mut seen = Vec::new();
    for rule in &LIBRARY.rules {
        if !seen.contains(&rule.category.as_str()) {
            seen.push(rule.category.as_str());
        }
    }
    seen
}

static IBAN_LENGTHS: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
    "AD24 AE23 AL28 AT20 AZ28 BA20 BE16 BG22 BH22 BI27 BR29 BY28 CH21 CR22 CY28 CZ24 DE22 DJ27 DK18 DO28 EE20 EG29 \
     ES24 FI18 FK18 FO18 FR27 GB22 GE22 GI23 GL18 GR27 GT28 HN28 HR21 HU28 IE22 IL23 IQ23 IS26 IT27 JO30 KW30 KZ20 \
     LB28 LC32 LI21 LT20 LU20 LV21 LY25 MC27 MD24 ME22 MK19 MN20 MR27 MT31 MU30 NI28 NL18 NO15 OM23 PK24 PL28 PS29 \
     PT25 QA29 RO24 RS22 RU33 SA24 SC31 SD18 SE24 SI19 SK24 SM27 SO23 ST25 SV28 TL23 TN24 TR26 UA29 VA22 VG24 XK20 YE30"
        .split_whitespace()
        .filter_map(|c| Some((&c[..2], c[2..].parse().ok()?)))
        .collect()
});

/// Where a printed IBAN ("IT60 X054 2811 ...") ends, by the length its country gives it.
fn grouped_ibans(text: &str) -> Vec<(usize, usize)> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Z]{2}\d{2}[ .\-]").expect("valid"));
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    for head in HEAD.find_iter(text) {
        let Some(&length) = IBAN_LENGTHS.get(&head.as_str()[..2]) else {
            continue;
        };
        let (mut at, mut taken) = (head.start() + 4, 4);
        while taken < length {
            if bytes.get(at).is_some_and(|b| matches!(b, b' ' | b'.' | b'-')) {
                at += 1;
            }
            if !bytes.get(at).is_some_and(u8::is_ascii_alphanumeric) {
                break;
            }
            at += 1;
            taken += 1;
        }
        if taken == length && !bytes.get(at).is_some_and(u8::is_ascii_alphanumeric) {
            found.push((head.start(), at));
        }
    }
    found
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Where `keyword` stands in `window`: the ends of each occurrence, in bytes.
fn occurrences<'a>(window: &'a str, keyword: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    window.match_indices(keyword).filter_map(move |(at, found)| {
        let end = at + found.len();
        let alone = keyword.chars().count() >= WHOLE_WORD_BELOW
            || (!window[..at].chars().next_back().is_some_and(word_char)
                && !window[end..].chars().next().is_some_and(word_char));
        alone.then_some((at, end))
    })
}

/// The `reach` characters before and after a value, lowercase.
fn around(text: &str, start: usize, end: usize, reach: usize) -> (String, String) {
    let from = text[..start].char_indices().rev().nth(reach - 1).map_or(0, |(i, _)| i);
    let to = text[end..].char_indices().nth(reach).map_or(text.len(), |(i, _)| end + i);
    (text[from..start].to_lowercase(), text[end..to].to_lowercase())
}

/// How far the nearest of these words is, on the left and on the right.
fn nearest<'a>(left: &str, right: &str, words: impl Iterator<Item = &'a String>) -> (usize, usize) {
    let mut best = (usize::MAX, usize::MAX);
    for word in words.filter(|w| !w.is_empty()) {
        for (_, end) in occurrences(left, word) {
            best.0 = best.0.min(left.len() - end);
        }
        for (at, _) in occurrences(right, word) {
            best.1 = best.1.min(at);
        }
    }
    best
}

fn has_context(rule: &Rule, text: &str, start: usize, end: usize) -> bool {
    let (left, right) = around(text, start, end, CONTEXT);
    let found = nearest(&left, &right, rule.context.iter());
    found.0 != usize::MAX || found.1 != usize::MAX
}

/// A word on the left decides first, so that a later ", anno 2024" cannot undo "telefono 338…".
fn something_else(rule: &Rule, text: &str, start: usize, end: usize) -> bool {
    let (left, right) = around(text, start, end, NEGATIVE);
    let against = nearest(&left, &right, LIBRARY.negative.iter().chain(&rule.negative));
    let for_ = nearest(&left, &right, rule.context.iter());
    if against.0 != usize::MAX || for_.0 != usize::MAX {
        return against.0 < for_.0;
    }
    // On the right, a word for it counts only as near as the context reaches.
    let near = for_.1.min(if for_.1 <= CONTEXT { for_.1 } else { usize::MAX });
    against.1 < near
}

/// `read_password()`, `self.token`, `Option<String>`: code, not a secret. Quoted text is data.
fn is_code(text: &str, start: usize, end: usize) -> bool {
    if text[..start].ends_with(['"', '\'']) {
        return false;
    }
    let value = text[start..end].trim_end_matches([';', ',', ')', '}']);
    let identifier: String = value.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '&').collect();
    let after = value[identifier.len()..].chars().next().or_else(|| text[end..].chars().next());
    let named = !identifier.is_empty() && !identifier.starts_with(|c: char| c.is_ascii_digit());
    if named && matches!(after, Some('(' | '<' | '[')) {
        return true;
    }
    let letters = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphabetic() || c == '_');
    let path = value.contains(['.', ':']) && value.split(['.', ':']).filter(|p| !p.is_empty()).all(letters);
    let word = ["string", "str", "none", "null", "true", "false", "undefined", "boolean", "number", "password",
        "passwd", "secret", "token", "apikey", "api_key", "value", "input"];
    // Without "=" or ":" before it, a plain word is prose: "the secret ingredients".
    let prose = letters(value) && !text[..start].trim_end().ends_with(['=', ':']);
    path || prose || word.contains(&value.to_ascii_lowercase().as_str())
}

/// Digits run together, with at most two letters. A number written in its printed form (grouped by
/// spaces, or with a "+") shows what it is and is left to the rules.
fn is_bare_number(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_digit())
        && value.chars().all(|c| c.is_alphanumeric() || "-./".contains(c))
        && value.chars().filter(|c| c.is_alphabetic()).count() <= 2
}

/// A label just before the number says it is something else, and no keyword of the rule is nearer.
fn labelled_as_something_else(rule: &Rule, text: &str, start: usize, end: usize) -> bool {
    let (left, right) = around(text, start, end, NEGATIVE);
    // "CN-ID: 1101..." or "codice 1234567T" name exactly what a national number is: they do not count here.
    let global = LIBRARY.negative.iter().filter(|w| !matches!(w.as_str(), "id" | "codice" | "cod"));
    let against = nearest(&left, &right, global.chain(&rule.negative));
    against.0 < nearest(&left, &right, rule.context.iter()).0
}

/// The part of a match to hide, or nothing when it is not what the rule is for.
fn confirm(rule: &Rule, text: &str, mut start: usize, end: usize) -> Option<(usize, usize)> {
    if rule.category == "Password/Secret" {
        // The label stays: only the secret is hidden.
        static LABEL: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"(?i)^(?:password|passwd|pwd|secret|token|api_?key|bearer)[\s:="']+"#).expect("valid"));
        start += LABEL.find(&text[start..end]).map_or(0, |m| m.end());
        if start >= end || is_code(text, start, end) {
            return None;
        }
    }
    let value = &text[start..end];
    if !rule.validator.is_empty() {
        // The checksums count bytes: digits of other scripts are not what they check.
        if !value.is_ascii() {
            return None;
        }
        if let Some(valid) = super::validator_registry::ValidatorRegistry::try_get(&rule.validator) {
            if !valid(value) {
                return None;
            }
        }
    }
    if rule.category == "URL" {
        let lower = value.to_ascii_lowercase();
        // "self.info" and "user@host" are not addresses of anyone.
        if !(lower.contains("://") || lower.starts_with("www.")) || text[..start].ends_with('@') {
            return None;
        }
    }
    if rule.category == "Social / Messenger Handle" && value.starts_with('@') && !has_context(rule, text, start, end) {
        return None;
    }
    if is_bare_number(value) {
        static UNIT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\s?(?:%|(?:ns|µs|ms|sec|bytes?|[KMGT]i?B|cycles|steps|tokens|rows|px|[kMG]Hz)\b)").expect("valid")
        });
        // "4532015112830366 ns" is a measure, whatever its check digit says.
        if UNIT.is_match(&text[end..]) {
            return None;
        }
        // "ticket 1234567T": a checksum passing by chance does not outweigh what the text calls it.
        if !rule.requires_context && labelled_as_something_else(rule, text, start, end) {
            return None;
        }
    }
    if rule.requires_context {
        // A number written with its "+" is a telephone number by its form.
        let international = rule.category == "Phone E.164" && value.starts_with('+');
        if !international && (something_else(rule, text, start, end) || !has_context(rule, text, start, end)) {
            return None;
        }
    }
    Some((start, end))
}

/// The stretches of `text` to hide, in order and without overlaps, each with its category.
pub(crate) fn find<'a>(text: &str, rules: impl Iterator<Item = &'a Rule>) -> Vec<(usize, usize, &'a str)> {
    let mut found: Vec<(usize, usize, &str)> = Vec::new();
    for rule in rules {
        let mut matches: Vec<(usize, usize)> = rule
            .pattern
            .captures_iter(text)
            .filter_map(|c| c.name("value").or_else(|| c.get(0)).map(|m| (m.start(), m.end())))
            .collect();
        if rule.category == "IBAN" {
            // The printed form wins over what the compact expression caught of it.
            let grouped = grouped_ibans(text);
            matches.retain(|m| !grouped.iter().any(|g| m.0 < g.1 && g.0 < m.1));
            matches.extend(grouped);
        }
        found.extend(
            matches
                .into_iter()
                .filter_map(|(start, end)| confirm(rule, text, start, end))
                .map(|(start, end)| (start, end, rule.category.as_str())),
        );
    }
    // Stable: of two that start together, the earlier rule names it.
    found.sort_by_key(|f| f.0);
    let mut merged: Vec<(usize, usize, &str)> = Vec::new();
    for next in found {
        match merged.last_mut() {
            Some(last) if next.0 < last.1 => last.1 = last.1.max(next.1),
            _ => merged.push(next),
        }
    }
    merged
}

pub(crate) fn library() -> &'static [Rule] {
    &LIBRARY.rules
}
