//! The engine with a real model, off by default:
//! `DESIREEIA_MODEL=path.gguf cargo test --release -p stabia-core --test desireeia_model -- --ignored --nocapture`

use desireeia::{GenerateOptions, LocalModel};

#[test]
#[ignore = "needs a model file"]
fn the_engine_answers_short_and_long_prompts() {
    let path = std::env::var("DESIREEIA_MODEL").expect("set DESIREEIA_MODEL");
    let started = std::time::Instant::now();
    let (mut model, config) = LocalModel::load_auto(&path, None).expect("load");
    println!("loaded in {:?}, context {}, plan {:?}", started.elapsed(), model.context_size(), config.plan);
    for filler in [0, 200, 600, 1500, 3000] {
        model.reset_session().ok();
        let text = format!("{}Reply with one word: what colour is the sky?", "The sky is above us. ".repeat(filler / 5));
        let prompt = model.apply_chat_template(&[("user", text.as_str())], true).expect("template");
        let tokens = model.tokenize(&prompt, true).expect("tokenize").len();
        let options = GenerateOptions { max_tokens: 24, ..Default::default() };
        let started = std::time::Instant::now();
        let mut pieces = 0;
        let mut answer = String::new();
        let result = model.chat_stream(&[("user", text.as_str())], &options, |piece| {
            pieces += 1;
            answer.push_str(piece);
            true
        });
        println!("prompt {tokens} tokens: {pieces} pieces in {:?}: {:?} {:?}", started.elapsed(), answer, result.err());
    }
}
