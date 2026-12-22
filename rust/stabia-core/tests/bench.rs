//! The numbers of the README, off by default:
//! `cargo test --release -p stabia-core --test bench -- --ignored --nocapture`
//! Add `DESIREEIA_MODEL=path.gguf` for local generation speed.

use std::time::{Duration, Instant};

use serde_json::json;
use stabia_core::agents::cognition::Cognition;
use stabia_core::compressor::squeeze::{CompressionConfig, Squeezer};
use stabia_core::privacy_guard::shield::{PrivacyConfig, Shield};

/// The median of 21 runs.
fn median(mut work: impl FnMut()) -> Duration {
    let mut times: Vec<Duration> = (0..21)
        .map(|_| {
            let started = Instant::now();
            work();
            started.elapsed()
        })
        .collect();
    times.sort();
    times[10]
}

#[test]
#[ignore = "benchmark"]
fn compression() {
    let squeezer = Squeezer::new(CompressionConfig { enabled: true, ..Default::default() });
    let cargo: String = (0..300).map(|i| format!("   Compiling crate-{i} v1.0.{i}\n")).collect::<String>()
        + "error[E0308]: mismatched types\n --> src/main.rs:4:5\n";
    let tests: String = (0..400).map(|i| format!("test module::case_{i} ... ok\n")).collect::<String>()
        + "test module::broken ... FAILED\ntest result: FAILED. 400 passed; 1 failed\n";
    let log: String = (0..500).map(|i| format!("2026-01-01T10:00:{:02} INFO request served status=200 id={i}\n", i % 60)).collect();
    for (name, command, output) in [("build log", "cargo build", cargo), ("test run", "cargo test", tests), ("server log", "cat server.log", log)] {
        let arguments = json!({"command": command});
        let mut kept = 0;
        let time = median(|| kept = squeezer.squeeze("shell_execute", &arguments, output.clone()).len());
        println!("BENCH squeeze {name}: {} -> {kept} chars ({:.0}% less) in {time:?}", output.len(), 100.0 - kept as f64 * 100.0 / output.len() as f64);
    }
}

#[test]
#[ignore = "benchmark"]
fn masking_and_memory() {
    let shield = Shield::new(PrivacyConfig { enabled: true, ..Default::default() }).unwrap();
    let text: String = (0..1000)
        .map(|i| format!("row {i}: user{i}@example.com paid with IT60X0542811101000000123456, ref 1234567890\n"))
        .collect();
    let time = median(|| {
        shield.mask(&text);
    });
    println!("BENCH masking: {} KB in {time:?}", text.len() / 1024);

    let folder = std::env::temp_dir().join(format!("stabia-bench-{}", std::process::id()));
    let memory = Cognition::open(&folder);
    for i in 0..1000 {
        memory.learn(&format!("service {i} listens on port {} and logs to file number {i}", 3000 + i));
    }
    let time = median(|| {
        memory.recall("which port does service 512 use", 8);
    });
    println!("BENCH recall over 1000 memories: {time:?}");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
#[ignore = "benchmark"]
fn local_model() {
    let Ok(path) = std::env::var("DESIREEIA_MODEL") else { return };
    let started = Instant::now();
    let (mut model, config) = desireeia::LocalModel::load_auto(&path, None).expect("load");
    println!("BENCH local load: {:?} on {:?}", started.elapsed(), config.plan.backend);
    let options = desireeia::GenerateOptions { max_tokens: 200, ..Default::default() };
    for round in ["first", "second"] {
        model.reset_session().ok();
        let (mut pieces, mut first) = (0u32, None);
        let started = Instant::now();
        model
            .chat_stream(&[("user", "Explain what a compiler does, in detail.")], &options, |_| {
                first.get_or_insert_with(|| started.elapsed());
                pieces += 1;
                true
            })
            .expect("generate");
        let rate = f64::from(pieces) / (started.elapsed() - first.unwrap_or_default()).as_secs_f64();
        println!("BENCH local {round}: first token {:?}, {pieces} tokens, {rate:.0} tok/s", first.unwrap_or_default());
    }
}
