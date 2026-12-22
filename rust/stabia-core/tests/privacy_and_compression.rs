//! PrivacyGuard and compression as the agent uses them, with the figures they achieve.
//! `cargo test -p stabia-core --test privacy_and_compression -- --nocapture` prints them.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use stabia_core::agents::{Agent, AgentEvent, AgentSink};
use stabia_core::compressor::squeeze::{CodeMode, CompressionConfig, Squeezer};
use stabia_core::jobs::builtin_tools::register_builtins;
use stabia_core::jobs::ToolRegistry;
use stabia_core::llm::{
    ChatMessage, LlmProvider, LlmStream, LlmStreamChunk, LlmUsage, ProviderError, StopReason, ToolCall,
    ToolDefinition,
};
use stabia_core::permissions::{
    DenyAll, EditMode, PermissionGate, PermissionPolicy, PermissionRulesStore,
};
use stabia_core::privacy_guard::shield::{PrivacyConfig, Shield, Shielded};

fn shield() -> Shield {
    Shield::new(PrivacyConfig { enabled: true, ..Default::default() }).unwrap()
}

/// What must never reach a model, each in a sentence as it would be met.
const SECRETS: &[(&str, &str)] = &[
    ("Scrivi a mario.rossi+lavoro@azienda.co.uk domani", "mario.rossi+lavoro@azienda.co.uk"),
    ("Bonifico su IT60X0542811101000000123456 entro lunedì", "IT60X0542811101000000123456"),
    ("IBAN: DE89 3704 0044 0532 0130 00", "DE89 3704 0044 0532 0130 00"),
    ("carta 4111 1111 1111 1111 scadenza 12/28", "4111 1111 1111 1111"),
    ("mastercard 5500-0000-0000-0004", "5500-0000-0000-0004"),
    ("codice fiscale RSSMRA80A01H501U", "RSSMRA80A01H501U"),
    ("P.IVA 12345678903", "12345678903"),
    ("chiamami al +39 333 1234567", "+39 333 1234567"),
    ("GITHUB=ghp_abcdefghijklmnopqrstuvwxyz0123456789", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
    ("aws AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
    ("nvapi-AbCdEfGhIjKlMnOpQrStUvWx", "nvapi-AbCdEfGhIjKlMnOpQrStUvWx"),
    ("OPENAI_API_KEY=abc123def456ghi789", "abc123def456ghi789"),
    ("DB_PASSWORD: \"correcthorsebattery\"", "correcthorsebattery"),
    ("password = Sup3r!Segreta", "Sup3r!Segreta"),
    (
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0\n-----END RSA PRIVATE KEY-----",
        "MIIEpAIBAAKCAQEA0",
    ),
];

/// What looks alike and must be left as it is.
const HARMLESS: &[&str] = &[
    "versione 1.2.3, build 20260722",
    "commit 3e8fd94ab1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6",
    "id 550e8400-e29b-41d4-a716-446655440000",
    "ordine 1234 5678 9012 3456",
    "let password = read_password();",
    "let token = self.config.token;",
    "pub struct Login { password: String, token: Option<String> }",
    "modello 192.168.1.1 della serie",
    "for i in 0..1000000 { total += i; }",
    "self.info(\"ready\"); log.io.flush();",
    "@property\ndef name(self): ...",
    "import '@types/node'; // docs.example.com",
    "the secret ingredients of a good build",
];

#[test]
fn the_mask_hides_every_secret_and_gives_it_back() {
    let shield = shield();
    let mut hidden = 0;
    for (sentence, secret) in SECRETS {
        let masked = shield.mask(sentence);
        assert!(!masked.contains(secret), "left in clear: {secret}\n  -> {masked}");
        assert!(masked.contains("[PG_"), "{masked}");
        assert_eq!(shield.restore(&masked), *sentence, "not given back as it was");
        hidden += 1;
    }
    // All together, in one long text, with each value twice.
    let all: String = SECRETS.iter().map(|s| format!("{}\n{}\n", s.0, s.0)).collect();
    let masked = shield.mask(&all);
    for (_, secret) in SECRETS {
        assert!(!masked.contains(secret), "{secret}");
    }
    assert_eq!(shield.restore(&masked), all);
    assert_eq!(shield.hidden(), SECRETS.len(), "one placeholder for each value, however often it appears");
    println!("privacy: {hidden}/{} secrets hidden and restored", SECRETS.len());
}

/// One sentence per European identifier, with a number that passes its checksum.
const EUROPE: &[(&str, &str, &str)] = &[
    ("IT", "codice fiscale RSSMRA80A01H501U", "RSSMRA80A01H501U"),
    ("IT", "partita IVA 12345678903", "12345678903"),
    ("DE", "meine steuer-id ist 86095742719", "86095742719"),
    ("FR", "numéro sécurité sociale 1 84 12 75 123 456 40", "1 84 12 75 123 456 40"),
    ("HR", "OIB 69435151530", "69435151530"),
    ("ES", "DNI 12345678Z del cliente", "12345678Z"),
    ("PL", "PESEL 44051401359", "44051401359"),
    ("NL", "BSN 111222333", "111222333"),
    ("SE", "personnummer 811228-9874", "811228-9874"),
    ("FI", "henkilötunnus 131052-308T", "131052-308T"),
    ("PT", "NIF contribuinte 123456789", "123456789"),
    ("IE", "PPSN 1234567T", "1234567T"),
    ("GB", "national insurance AB123456C", "AB123456C"),
    ("CH", "numero AVS 756.9217.0769.85", "756.9217.0769.85"),
    ("EU", "IBAN ES91 2100 0418 4502 0005 1332", "ES91 2100 0418 4502 0005 1332"),
    ("EU", "nato il 12/03/1985 a Napoli", "12/03/1985"),
    ("EU", "targa AB123CD del veicolo", "AB123CD"),
    ("EU", "server con indirizzo 10.20.30.40", "10.20.30.40"),
    ("EU", "posizione GPS 40.6946, 14.4822", "40.6946, 14.4822"),
];

#[test]
fn the_identifiers_of_europe_are_recognised() {
    let mut missed = Vec::new();
    for (country, sentence, value) in EUROPE {
        let shield = shield();
        let masked = shield.mask(sentence);
        if masked.contains(value) || !masked.contains("[PG_") {
            missed.push(format!("{country}: {sentence} -> {masked}"));
        }
        assert_eq!(shield.restore(&masked), *sentence);
    }
    assert!(missed.is_empty(), "{missed:#?}");
    println!("privacy: {} European identifiers recognised", EUROPE.len());
}

/// The same digits are a telephone number or not according to what the sentence says.
#[test]
fn a_telephone_number_is_told_from_an_identifier() {
    let number = "3331234567";
    for phone in [
        "il mio numero di telefono è 3331234567",
        "chiamami al 3331234567",
        "cellulare 3331234567, anno 2024",
        "tel. 3331234567",
        "my phone is 3331234567",
        "WhatsApp: 3331234567",
        "+39 3331234567",
    ] {
        assert!(!shield().mask(phone).contains(number), "missed: {phone}");
    }
    for other in [
        "id 3331234567",
        "ordine 3331234567",
        "numero fattura 3331234567",
        "codice articolo 3331234567",
        "protocollo 3331234567 del comune",
        "invoice 3331234567",
        "tracking number 3331234567",
        "user_id = 3331234567",
        "timestamp 3331234567",
        "la somma è 3331234567",
        "3331234567",
        "hotel 3331234567",
    ] {
        assert_eq!(shield().mask(other), other, "taken for a telephone number");
    }
    // Checksums and context for the runs of eleven digits many countries share.
    for plain in ["id 86095742719", "ordine 44051401359", "il file pesa 12345678901 byte"] {
        assert_eq!(shield().mask(plain), plain);
    }
}

#[test]
fn the_mask_leaves_code_and_numbers_alone() {
    let shield = shield();
    for text in HARMLESS {
        assert_eq!(shield.mask(text), *text);
    }
    println!("privacy: {} look-alikes left untouched", HARMLESS.len());
}

/// About four characters to a token.
fn tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

fn samples() -> Vec<(&'static str, &'static str, Value, String)> {
    let build: String = (0..300)
        .map(|i| format!("   Compiling crate-{} v0.1.0    \n\n\n", i % 7))
        .chain((0..200).map(|_| "warning: unused variable\n".to_string()))
        .collect();
    let records: Vec<Value> =
        (0..200).map(|i| json!({"id": i, "name": format!("item {i}"), "active": true})).collect();
    let code: String = (0..150)
        .map(|i| format!("/// Adds {i} to the value it is given.\n/// Never fails.\nfn add_{i}(x: u64) -> u64 {{\n    // the sum\n    x + {i}\n}}\n\n"))
        .collect();
    vec![
        ("build log", "shell_execute", json!({"command": "cargo build"}), build),
        ("JSON answer", "http_get", json!({"url": "https://x"}), serde_json::to_string_pretty(&records).unwrap()),
        ("commented code", "file_read", json!({"file": "lib.rs"}), code),
    ]
}

#[test]
fn compression_saves_tokens() {
    let squeezer = Squeezer::new(CompressionConfig { enabled: true, code: CodeMode::Comments, ..Default::default() });
    let (mut before, mut after) = (0, 0);
    for (name, tool, arguments, output) in samples() {
        let short = squeezer.squeeze(tool, &arguments, output.clone());
        let saved = 100 - tokens(&short) * 100 / tokens(&output);
        println!("compression: {name:<15} {:>6} -> {:>6} tokens ({saved}% saved)", tokens(&output), tokens(&short));
        assert!(saved >= 20, "{name}: only {saved}%");
        before += tokens(&output);
        after += tokens(&short);
    }
    println!("compression: total           {before:>6} -> {after:>6} tokens ({} saved)", before - after);
    assert!(after * 2 < before, "less than half in all");
    assert!(squeezer.saved() as usize / 4 >= (before - after) * 9 / 10);
}

#[test]
fn what_matters_survives_compression() {
    let squeezer = Squeezer::new(CompressionConfig { enabled: true, max_lines: 30, ..Default::default() });
    let log = format!("start\n{}error[E0308]: mismatched types", (0..500).map(|i| format!("line {i}\n")).collect::<String>());
    let short = squeezer.squeeze("shell_execute", &Value::Null, log);
    assert!(short.starts_with("start") && short.ends_with("error[E0308]: mismatched types"), "{short}");
    assert!(short.contains("lines left out"));
    for (_, _, arguments, output) in samples() {
        assert_eq!(squeezer.squeeze("file_read", &arguments, output.clone()), output, "files stay exact");
    }
}

/// A model that reads a file and then answers; it keeps what it was sent.
struct Model {
    turns: Mutex<usize>,
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl LlmProvider for Model {
    fn provider_id(&self) -> &str {
        "model"
    }
    fn display_name(&self) -> &str {
        "model"
    }
    fn model_id(&self) -> &str {
        "model"
    }
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        _: &[ToolDefinition],
        _: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        self.seen.lock().unwrap().push(messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n"));
        let mut turns = self.turns.lock().unwrap();
        *turns += 1;
        let mut chunks = Vec::new();
        if *turns == 1 {
            chunks.push(LlmStreamChunk::ToolCall(ToolCall {
                id: "1".into(),
                name: "grep_search".into(),
                arguments: json!({"pattern": "row", "directory": "."}),
            }));
        } else {
            chunks.push(LlmStreamChunk::TextDelta("done".into()));
        }
        chunks.push(LlmStreamChunk::Done { stop_reason: StopReason::EndTurn, usage: LlmUsage::default() });
        Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))))
    }
}

struct Nothing;

impl AgentSink for Nothing {
    fn event(&self, _: AgentEvent) {}
}

#[tokio::test]
async fn the_model_receives_tool_output_masked_and_shortened() {
    let folder = std::env::temp_dir().join(format!("stabia-guard-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let rows: String = (0..200).map(|i| format!("row {i} owner anna.verdi@azienda.it\n")).collect();
    std::fs::write(folder.join("data.txt"), rows).unwrap();

    let model = Arc::new(Model { turns: Mutex::new(0), seen: Mutex::new(Vec::new()) });
    let provider = Arc::new(Shielded::new(model.clone(), Arc::new(shield())));
    let squeezer = Arc::new(Squeezer::new(CompressionConfig { enabled: true, max_lines: 20, ..Default::default() }));
    let rules = Arc::new(PermissionRulesStore::in_memory());
    let policy = Arc::new(PermissionPolicy::new(folder.clone(), rules, EditMode::AlwaysAsk).with_trust_override());
    let mut tools = ToolRegistry::new(folder.clone());
    register_builtins(&mut tools);
    let mut agent = Agent::new(provider, tools, policy, Arc::new(PermissionGate::new(DenyAll)), Arc::new(Nothing), "s")
        .with_squeezer(squeezer.clone());
    agent.send("cerca le righe di anna.verdi@azienda.it", Default::default()).await.unwrap();

    let seen = model.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|s| !s.contains("anna.verdi")), "an address reached the model");
    assert!(seen[1].contains("[PG_1]") && seen[1].contains("lines left out"), "{}", seen[1]);
    // Here the history is whole and in clear: only what leaves is changed.
    assert!(agent.messages()[1].content.contains("anna.verdi@azienda.it"));
    assert!(squeezer.saved() > 2000, "{}", squeezer.saved());
    println!("agent: {} characters saved, address never sent", squeezer.saved());
    drop(seen);
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn no_text_makes_the_checks_fail() {
    let shield = shield();
    let pieces = ["", "0", "12345678", "99999999Z", "A", "IT", "-", " ", "/", ".", "é", "١٢٣", "756"];
    for a in pieces {
        for b in pieces {
            for length in [1usize, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 18] {
                let value = format!("{a}{}{b}", "9".repeat(length));
                let text = format!("cf nif nir pesel bsn iban id {value} fine");
                assert_eq!(shield.restore(&shield.mask(&text)), text);
            }
        }
    }
}
