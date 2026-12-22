//! The engine with a real model, off by default:
//! `DESIREEIA_MODEL=path.gguf cargo test --release -p stabia-core --test desireeia_model -- --ignored --nocapture`

use desireeia::{auto_configure, Backend, GenerateOptions, LocalModel};

#[test]
#[ignore = "needs a model file"]
fn the_engine_answers() {
    let path = std::env::var("DESIREEIA_MODEL").expect("set DESIREEIA_MODEL");
    let auto = auto_configure(&path, None).expect("configure");
    let mut said_something = false;
    for (name, backend, compress) in [("auto", auto.plan.backend, true), ("auto, no kv compression", auto.plan.backend, false), ("cpu", Backend::Cpu, false)] {
        let mut plan = auto.plan.clone();
        plan.backend = backend;
        plan.kv_compression = compress;
        let started = std::time::Instant::now();
        let mut model = match LocalModel::load(&path, &plan) {
            Ok(m) => m,
            Err(e) => {
                println!("{name}: not loaded: {e}");
                continue;
            }
        };
        let loaded = started.elapsed();
        let options = GenerateOptions { max_tokens: 24, ..Default::default() };
        let (mut pieces, mut answer) = (0, String::new());
        let started = std::time::Instant::now();
        let result = model.chat_stream(&[("user", "What colour is the sky? One word.")], &options, |piece| {
            pieces += 1;
            answer.push_str(piece);
            true
        });
        println!("{name}: loaded in {loaded:?}, {pieces} pieces in {:?}: {answer:?} {:?}", started.elapsed(), result.err());
        said_something |= pieces > 0;
    }
    assert!(said_something, "the engine produced nothing with this model");
}
