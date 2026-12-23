use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::jobs::{builtin_tools, ToolRegistry};
use crate::llm::{LlmResponse, MockProvider, StopReason, ToolCall};
use crate::permissions::{
    Approver, EditMode, PermissionChoice, PermissionGate, PermissionPolicy, PermissionRequest,
    PermissionRulesStore, TrustState,
};

#[derive(Default)]
struct Events(Mutex<Vec<AgentEvent>>);

impl AgentSink for Events {
    fn event(&self, event: AgentEvent) {
        self.0.lock().unwrap().push(event);
    }
}

struct Script(PermissionChoice, Arc<Mutex<Vec<String>>>);

#[async_trait]
impl Approver for Script {
    async fn ask(&self, request: &PermissionRequest, _: bool) -> PermissionChoice {
        self.1.lock().unwrap().push(request.display.clone());
        self.0
    }
}

fn calls(calls: &[(&str, Value)]) -> LlmResponse {
    LlmResponse {
        tool_calls: calls
            .iter()
            .enumerate()
            .map(|(i, (name, args))| ToolCall {
                id: format!("c{i}"),
                name: name.to_string(),
                arguments: args.clone(),
            })
            .collect(),
        stop_reason: StopReason::ToolUse,
        ..Default::default()
    }
}

fn says(text: &str) -> LlmResponse {
    LlmResponse {
        text: text.into(),
        ..Default::default()
    }
}

struct Run {
    work: PathBuf,
    provider: Arc<MockProvider>,
    asked: Arc<Mutex<Vec<String>>>,
    agent: Agent,
}

fn run(choice: PermissionChoice, responses: Vec<LlmResponse>) -> Run {
    let work = std::env::temp_dir().join(format!("stabia-agent-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "hello from a").unwrap();
    let rules = Arc::new(PermissionRulesStore::in_memory());
    rules.set_trust(&work, TrustState::Trusted).unwrap();
    let policy = Arc::new(PermissionPolicy::new(&work, rules, EditMode::AlwaysAsk));
    let mut tools = ToolRegistry::new(work.clone());
    builtin_tools::register_builtins(&mut tools);
    let provider = Arc::new(MockProvider::new(responses));
    let asked = Arc::default();
    let agent = Agent::new(
        provider.clone(),
        tools,
        policy,
        Arc::new(PermissionGate::new(Script(choice, Arc::clone(&asked)))),
        Arc::new(Events::default()),
        "system",
    );
    Run { work, provider, asked, agent }
}

async fn send(run: &mut Run) -> SendResult {
    run.agent.send("go", CancellationToken::new()).await.unwrap()
}

fn tool_results(run: &Run) -> Vec<String> {
    run.agent
        .messages()
        .iter()
        .filter(|m| m.role == crate::llm::ChatRole::Tool)
        .map(|m| m.content.clone())
        .collect()
}

#[tokio::test]
async fn runs_a_tool_and_returns_the_answer() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_read", json!({"file": "a.txt"}))]), says("done")],
    );
    let result = send(&mut run).await;
    assert_eq!((result.text.as_str(), result.outcome), ("done", SendOutcome::Completed));
    assert!(tool_results(&run)[0].contains("hello from a"));
    assert!(run.asked.lock().unwrap().is_empty(), "a read in a trusted folder is silent");
    assert_eq!(run.provider.calls().len(), 2);
}

#[tokio::test]
async fn a_denied_write_does_not_happen() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_write", json!({"file": "a.txt", "content": "changed"}))]), says("ok")],
    );
    send(&mut run).await;
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), "hello from a");
    assert_eq!(run.asked.lock().unwrap().len(), 1);
    assert!(tool_results(&run)[0].contains("permission denied by the user"));
}

#[tokio::test]
async fn an_approved_write_happens_also_outside_the_folder() {
    let outside = std::env::temp_dir().join(format!("stabia-out-{}.txt", uuid::Uuid::new_v4()));
    let mut run = run(
        PermissionChoice::Once,
        vec![
            calls(&[("file_write", json!({"file": outside.display().to_string(), "content": "x"}))]),
            says("ok"),
        ],
    );
    send(&mut run).await;
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "x", "{:?}", tool_results(&run));
    std::fs::remove_file(outside).unwrap();
}

#[tokio::test]
async fn an_approved_command_goes_through_the_shell() {
    let mut run = run(
        PermissionChoice::Once,
        vec![calls(&[("shell_execute", json!({"command": "echo one && echo two"}))]), says("ok")],
    );
    send(&mut run).await;
    let output = &tool_results(&run)[0];
    assert!(output.contains("one") && output.contains("two") && !output.contains("&&"), "{output}");
}

#[tokio::test]
async fn repeating_the_same_call_ends_the_run() {
    let read = || calls(&[("file_read", json!({"file": "a.txt"}))]);
    let mut run = run(PermissionChoice::Deny, (0..6).map(|_| read()).collect());
    assert_eq!(send(&mut run).await.outcome, SendOutcome::Stuck);
}

#[tokio::test]
async fn the_turn_limit_asks_for_a_summary() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_read", json!({"file": "a.txt"}))]), says("summary")],
    );
    run.agent = run.agent.with_max_turns(1);
    let result = send(&mut run).await;
    assert_eq!((result.text.as_str(), result.outcome), ("summary", SendOutcome::Capped));
}

#[tokio::test]
async fn unknown_tools_and_cut_replies_are_handled() {
    let cut = LlmResponse {
        text: "half ".into(),
        stop_reason: StopReason::MaxTokens,
        ..Default::default()
    };
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("nope", json!({}))]), cut, says("and half")],
    );
    let result = send(&mut run).await;
    assert_eq!(result.text, "half and half");
    assert!(tool_results(&run)[0].contains("unknown tool"));
    assert!(run.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_task_list_needs_no_permission_and_compaction_keeps_a_summary() {
    let tasks = serde_json::json!({"tasks": [{"content": "read", "status": "completed"}, {"content": "fix", "status": "pending"}]});
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("todo_write", tasks)]), says("done"), says("we fixed a.txt")],
    );
    send(&mut run).await;
    assert_eq!(tool_results(&run), ["task list saved: 1 of 2 completed"]);
    assert!(run.asked.lock().unwrap().is_empty());

    run.agent.compact(CancellationToken::new()).await.unwrap();
    let kept = run.agent.messages();
    assert_eq!(kept.len(), 3);
    assert!(kept[1].content.contains("we fixed a.txt"));
}

#[tokio::test]
async fn a_sub_agent_answers_the_one_that_asked_and_a_hook_can_refuse() {
    use super::extensions::Hooks;
    let job = serde_json::json!({"description": "look", "prompt": "look around"});
    let mut run = run(
        PermissionChoice::Once,
        vec![calls(&[("task", job)]), says("found nothing"), says("done")],
    );
    send(&mut run).await;
    assert_eq!(tool_results(&run), ["found nothing"]);

    let read = serde_json::json!({"file": "a.txt"});
    let mut run = self::run(PermissionChoice::Once, vec![calls(&[("file_read", read)]), says("done")]);
    let refuse = Hooks::parse(r#"{"PreToolUse": [{"matcher": "file_.*", "command": "echo not-today >&2; exit 2"}]}"#).unwrap();
    run.agent = run.agent.with_hooks(refuse);
    send(&mut run).await;
    assert!(tool_results(&run)[0].contains("not-today"), "{:?}", tool_results(&run));
}

struct Answers(&'static str);

#[async_trait::async_trait]
impl super::extensions::Host for Answers {
    async fn ask(&self, _: &str, options: &[String]) -> Option<String> {
        Some(if self.0.is_empty() { options[0].clone() } else { self.0.to_string() })
    }
}

#[tokio::test]
async fn questions_reach_the_user_and_an_approved_plan_leaves_plan_mode() {
    use crate::permissions::EditMode;
    let question = serde_json::json!({"question": "Which?", "options": ["a", "b"]});
    let mut run = run(PermissionChoice::Deny, vec![calls(&[("ask_user", question)]), says("done")]);
    run.agent = run.agent.with_host(std::sync::Arc::new(Answers("b")));
    send(&mut run).await;
    assert_eq!(tool_results(&run), ["The user answered: b"]);

    let plan = serde_json::json!({"plan": "do it"});
    let mut run = self::run(PermissionChoice::Deny, vec![calls(&[("exit_plan_mode", plan)]), says("done")]);
    run.agent = run.agent.with_host(std::sync::Arc::new(Answers("")));
    run.agent.policy().set_edits(EditMode::Plan);
    send(&mut run).await;
    assert_eq!(run.agent.policy().edits(), EditMode::AcceptEdits);
}

#[tokio::test]
async fn what_the_user_adds_during_a_turn_is_read_before_it_ends() {
    let mut run = run(PermissionChoice::Once, vec![says("first answer"), says("and the addition")]);
    let inbox = Inbox::default();
    inbox.lock().unwrap().push("also this".to_string());
    run.agent = run.agent.with_inbox(Arc::clone(&inbox));
    let result = send(&mut run).await;
    assert_eq!(result.text, "and the addition");
    let said: Vec<&str> = run.agent.messages().iter().map(|m| m.content.as_str()).collect();
    assert!(said.ends_with(&["first answer", "also this", "and the addition"]), "{said:?}");
    assert!(inbox.lock().unwrap().is_empty());
}

#[tokio::test]
async fn notes_are_kept_without_asking_and_never_hold_secrets_or_leave_their_folder() {
    use super::memory::Memory;
    let write = |name: &str, content: &str| {
        serde_json::json!({"action": "write", "name": name, "scope": "project", "description": "a note", "content": content})
    };
    let mut run = run(
        PermissionChoice::Deny,
        vec![
            calls(&[("memory", write("uses-tabs", "The project indents with tabs."))]),
            calls(&[("memory", write("../escape", "x"))]),
            calls(&[("memory", write("key", "OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz123456"))]),
            says("done"),
        ],
    );
    let memory = Memory::new(&run.work.join("home"), &run.work);
    run.agent = run.agent.with_memory(memory.clone());
    send(&mut run).await;
    let results = tool_results(&run);
    assert_eq!(results[0], "Saved 'uses-tabs'.");
    assert!(results[1].contains("kebab-case"), "{results:?}");
    assert!(results[2].contains("secrets"), "{results:?}");
    assert!(run.asked.lock().unwrap().is_empty());
    assert!(memory.index().contains("uses-tabs — a note"));
    assert_eq!(memory.list().len(), 1);
}

#[tokio::test]
async fn a_background_agent_answers_later_through_the_inbox() {
    use super::background::{JobState, Jobs};
    let job = serde_json::json!({"description": "look", "prompt": "look around", "type": "explore", "background": true});
    let mut run = run(PermissionChoice::Once, vec![calls(&[("task", job)]), says("working on"), says("found it")]);
    let (jobs, inbox) = (Jobs::default(), Inbox::default());
    run.agent = run.agent.with_jobs(jobs.clone()).with_inbox(Arc::clone(&inbox));
    send(&mut run).await;
    assert!(tool_results(&run)[0].contains("background as #1"));
    for _ in 0..200 {
        if jobs.running() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(matches!(jobs.list()[0].state, JobState::Finished(_)));
    // The script's answers are shared, so which of the two got which is a race: the job's answer
    // reaches the conversation either way.
    let waiting = inbox.lock().unwrap().join("\n");
    let said: String = run.agent.messages().iter().map(|m| m.content.as_str()).collect();
    assert!(waiting.contains("has ended") || said.contains("has ended"), "{waiting} / {said}");
    assert!(!jobs.stop(1), "it is already over");
}

#[tokio::test]
async fn the_files_a_turn_changed_can_be_put_back() {
    use super::checkpoints::Checkpoints;
    let write = |file: &str, content: &str| serde_json::json!({"file": file, "content": content});
    let mut run = run(
        PermissionChoice::Once,
        vec![calls(&[("file_write", write("a.txt", "changed")), ("file_write", write("new.txt", "made"))]), says("done")],
    );
    let checkpoints = Checkpoints::default();
    run.agent = run.agent.with_checkpoints(checkpoints.clone());
    send(&mut run).await;
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), "changed");
    let done = checkpoints.revert().unwrap();
    assert_eq!(done.len(), 2, "{done:?}");
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), "hello from a");
    assert!(!run.work.join("new.txt").exists());
    assert!(checkpoints.revert().is_err());
}

#[tokio::test]
async fn a_team_shares_a_board_and_a_worker_can_write_to_the_lead() {
    use super::team::Board;
    let steps = vec![
        calls(&[("team_create", serde_json::json!({"name": "port", "tasks": "read;write"}))]),
        calls(&[("team_task", serde_json::json!({"action": "claim", "id": "1"}))]),
        calls(&[("agent_send", serde_json::json!({"to": "nobody", "message": "hi"}))]),
        says("done"),
    ];
    let mut run = run(PermissionChoice::Once, steps);
    let board = Board::default();
    run.agent = run.agent.with_board(board.clone());
    send(&mut run).await;
    let results = tool_results(&run);
    assert!(results[0].contains("2 task(s)"), "{results:?}");
    assert!(results[1].contains("owner: lead"));
    assert!(results[2].contains("no running worker"));
    assert_eq!(board.view().1.len(), 2);
}

#[tokio::test]
async fn a_deleted_file_comes_back_too() {
    use super::checkpoints::Checkpoints;
    let mut run = run(PermissionChoice::Once, vec![calls(&[("delete_file", serde_json::json!({"path": "a.txt"}))]), says("done")]);
    let checkpoints = Checkpoints::default();
    run.agent = run.agent.with_checkpoints(checkpoints.clone());
    send(&mut run).await;
    assert!(!run.work.join("a.txt").exists(), "{:?}", tool_results(&run));
    checkpoints.revert().unwrap();
    assert!(run.work.join("a.txt").exists());
}

/// A real browser, when one is installed: `cargo test -- --ignored browser`.
#[tokio::test]
#[ignore = "starts a real browser"]
async fn a_browser_reads_and_drives_a_page() {
    drive_a_page("chrome").await;
}

#[tokio::test]
#[ignore = "starts a real Firefox"]
async fn a_firefox_reads_and_drives_a_page() {
    drive_a_page("firefox").await;
}

async fn drive_a_page(which: &str) {
    use crate::browser::{BrowserTool, Guardrail};
    struct Yes;
    #[async_trait::async_trait]
    impl Guardrail for Yes {
        async fn url(&self, _: &str) -> bool {
            true
        }
        async fn act(&self, _: &str) -> bool {
            true
        }
    }
    let browser = BrowserTool::default();
    let work = std::env::temp_dir().join(format!("stabia-browser-test-{which}-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    let page = "data:text/html,<title>T</title><input placeholder=Name><button onclick=\"console.log('hi '+document.querySelector('input').value)\">Go</button>";
    let call = |action: &str, args: &str| serde_json::json!({"action": action, "args": args});
    let mut said = Vec::new();
    assert!(browser.call(&call(which, ""), &work, &work, &Yes).await.0);
    for (action, args) in [
        ("open", page), ("read", ""), ("fill", "ref_1 Ada"), ("click", "ref_2"), ("console", ""), ("screenshot", ""),
        ("press", "Tab"), ("resize", "400 500"), ("eval", "innerWidth"), ("tabs", ""),
    ] {
        let (ok, text) = browser.call(&call(action, args), &work, &work, &Yes).await;
        assert!(ok, "{action}: {text}");
        said.push(text);
    }
    browser.close().await;
    assert!(said[0].contains("title: T"), "{}", said[0]);
    assert!(said[1].contains("ref_1 textbox") && said[1].contains("ref_2 button"), "{}", said[1]);
    assert!(said[4].contains("hi Ada"), "{}", said[4]);
    assert_eq!(said[8], "400", "{}", said[8]);
    assert!(said[9].contains("1. T"), "{}", said[9]);
    let _ = std::fs::remove_dir_all(work);
}

#[tokio::test]
async fn auto_mode_asks_nothing_even_in_a_folder_not_trusted() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_write", json!({"file": "a.txt", "content": "changed"}))]), says("done")],
    );
    run.agent.policy().rules().set_trust(&run.work, TrustState::Unknown).unwrap();
    run.agent.policy().set_edits(EditMode::Auto);
    send(&mut run).await;
    assert!(run.asked.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), "changed");
}

#[tokio::test]
async fn a_long_task_is_compacted_between_steps_and_goes_on() {
    let mut full = calls(&[("file_read", json!({"file": "a.txt"}))]);
    full.usage.input_tokens = 900;
    let mut run = run(PermissionChoice::Deny, vec![full, says("SUMMARY"), says("finished")]);
    run.agent = run.agent.with_context_window(1000);
    let result = send(&mut run).await;
    assert_eq!(result.text, "finished");
    let last = run.provider.calls().pop().unwrap().0;
    let seen: String = last.iter().map(|m| m.content.clone()).collect();
    assert!(seen.contains("SUMMARY") && seen.contains("Files read: a.txt"), "{seen}");
    assert!(!seen.contains("hello from a"), "the old result is gone");
}

/// A provider that refuses what is longer than `most` characters, and counts no tokens.
struct Narrow {
    most: usize,
    inner: MockProvider,
}

#[async_trait]
impl crate::llm::LlmProvider for Narrow {
    fn provider_id(&self) -> &str {
        "narrow"
    }
    fn display_name(&self) -> &str {
        "Narrow"
    }
    fn model_id(&self) -> &str {
        "narrow"
    }
    async fn chat_stream(
        &self,
        messages: &[crate::llm::ChatMessage],
        tools: &[crate::llm::ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<crate::llm::LlmStream, crate::llm::ProviderError> {
        if messages.iter().map(|m| m.content.len()).sum::<usize>() > self.most {
            return Err(crate::llm::ProviderError::ContextExceeded("too long".into()));
        }
        self.inner.chat_stream(messages, tools, cancel).await
    }
}

#[tokio::test]
async fn it_compacts_even_when_the_provider_counts_no_tokens() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_read", json!({"file": "big.txt"}))]), says("SUMMARY"), says("finished")],
    );
    std::fs::write(run.work.join("big.txt"), "words and more words\n".repeat(400)).unwrap();
    run.agent = run.agent.with_context_window(2000);
    assert_eq!(send(&mut run).await.text, "finished");
    assert!(run.agent.messages().iter().any(|m| m.content.contains("SUMMARY")));
}

#[tokio::test]
async fn a_conversation_too_long_even_to_summarise_is_cut_and_goes_on() {
    let mut run = run(PermissionChoice::Deny, vec![]);
    let narrow = Arc::new(Narrow { most: 6000, inner: MockProvider::new([says("SUMMARY"), says("finished")]) });
    run.agent.swap_provider(narrow);
    // Refused as it is, and again with the request to summarise it: only its end can be sent.
    run.agent = run.agent.with_context_window(3000);
    run.agent.set_auto_compact(Some(5.0));
    let result = run.agent.send("x".repeat(7000), CancellationToken::new()).await.unwrap();
    assert_eq!(result.text, "finished");
}

#[tokio::test]
async fn a_large_system_prompt_does_not_compact_at_every_step() {
    let read = || calls(&[("file_read", json!({"file": "a.txt"}))]);
    let mut run = run(PermissionChoice::Deny, vec![read(), says("SUMMARY"), read(), read(), says("finished")]);
    // Already over the threshold with nothing said.
    run.agent = run.agent.with_context_window(1);
    run.agent = run.agent.with_context_window(400);
    let mut first = calls(&[("file_read", json!({"file": "a.txt"}))]);
    first.usage.input_tokens = 390;
    let provider = Arc::new(MockProvider::new([first, says("SUMMARY"), read(), says("finished")]));
    run.agent.swap_provider(provider.clone());
    assert_eq!(send(&mut run).await.text, "finished");
    assert_eq!(provider.calls().len(), 4, "one summary only");
}

#[tokio::test]
async fn the_agent_takes_back_its_own_changes_with_revert() {
    let mut run = run(
        PermissionChoice::Once,
        vec![
            calls(&[("file_write", json!({"file": "a.txt", "content": "changed"}))]),
            calls(&[("revert", json!({"action": "restore", "index": 1}))]),
            says("done"),
        ],
    );
    let before = std::fs::read_to_string(run.work.join("a.txt")).unwrap();
    run.agent = run.agent.with_checkpoints(crate::agents::checkpoints::Checkpoints::default());
    send(&mut run).await;
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), before, "{:?}", tool_results(&run));
}

#[tokio::test]
async fn a_small_window_shows_less_used_tools_by_name_until_asked() {
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("tool_search", json!({"query": "select:sleep"}))]), says("done")],
    );
    run.agent = run.agent.with_context_window(20_000);
    send(&mut run).await;
    let offered = run.provider.calls();
    let parameters = |call: usize, name: &str| offered[call].1.iter().find(|t| t.name == name).map(|t| t.parameters.to_string());
    assert!(!parameters(0, "sleep").unwrap().contains("seconds"));
    assert!(parameters(1, "sleep").unwrap().contains("seconds"), "{:?} {}", tool_results(&run), offered.len());
    assert!(parameters(0, "file_read").unwrap().contains("file"));
}

#[tokio::test]
async fn in_auto_mode_a_reviewer_can_refuse_and_never_asks() {
    let write = |content: &str| calls(&[("file_write", json!({"file": "a.txt", "content": content}))]);
    let mut run = run(PermissionChoice::Deny, vec![write("bad"), write("good"), says("done")]);
    run.agent.policy().set_edits(EditMode::Auto);
    let reviewer = Arc::new(MockProvider::new(vec![says("DENY"), says("DENY: not asked for"), says("ALLOW")]));
    run.agent = run.agent.with_reviewer(Some(reviewer));
    send(&mut run).await;
    let results = tool_results(&run);
    assert!(results[0].contains("refused by the reviewer model: not asked for"), "{results:?}");
    assert_eq!(std::fs::read_to_string(run.work.join("a.txt")).unwrap(), "good");
    assert!(run.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hooks_add_context_rewrite_calls_and_send_the_agent_back() {
    use super::hooks::Hooks;
    let mut run = run(
        PermissionChoice::Deny,
        vec![calls(&[("file_read", json!({"file": "missing.txt"}))]), says("first"), says("second")],
    );
    // The call is rewritten to a.txt and allowed; the first end of turn is refused.
    let file = r#"{
        "UserPromptSubmit": [{"command": "echo remember-the-milk"}],
        "PreToolUse": [{"matcher": "Read", "command": "echo '{\"hookSpecificOutput\":{\"updatedInput\":{\"file_path\":\"a.txt\"}}}'"}],
        "Stop": [{"command": "test -f once || { touch once; echo not-done >&2; exit 2; }"}]
    }"#;
    run.agent = run.agent.with_hooks(Hooks::parse(file).unwrap());
    let result = send(&mut run).await;
    assert_eq!(result.text, "second");
    assert!(tool_results(&run)[0].contains("hello from a"), "{:?}", tool_results(&run));
    let said: Vec<&str> = run.agent.messages().iter().map(|m| m.content.as_str()).collect();
    assert!(said.iter().any(|m| m.contains("remember-the-milk")) && said.iter().any(|m| m.contains("not-done")), "{said:?}");

    let mut run = self::run(PermissionChoice::Once, vec![says("never")]);
    run.agent = run.agent.with_hooks(Hooks::parse(r#"{"UserPromptSubmit": [{"command": "exit 2"}]}"#).unwrap());
    assert_eq!(send(&mut run).await.outcome, SendOutcome::Silent);
    assert!(run.provider.calls().is_empty(), "a refused prompt is not sent");
}

#[tokio::test]
async fn an_isolated_sub_agent_writes_in_a_worktree_of_its_own() {
    let job = json!({"description": "edit", "prompt": "write b.txt", "isolation": "worktree"});
    let mut run = run(
        PermissionChoice::Once,
        vec![
            calls(&[("task", job)]),
            calls(&[("file_write", json!({"file": "b.txt", "content": "new"}))]),
            says("written"),
            says("done"),
        ],
    );
    let git = |words: &[&str]| std::process::Command::new("git").args(words).current_dir(&run.work).output().unwrap();
    git(&["init"]);
    git(&["add", "a.txt"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-m", "a"]);
    send(&mut run).await;
    assert!(!run.work.join("b.txt").exists(), "the project's own files are untouched");
    let answer = &tool_results(&run)[0];
    let name = answer.split("worktrees/").nth(1).and_then(|r| r.split(',').next()).expect("where the work is");
    assert_eq!(std::fs::read_to_string(run.work.join(".stabia/worktrees").join(name).join("b.txt")).unwrap(), "new");
}

#[tokio::test]
async fn a_workflow_hands_results_on_and_sends_back_what_fails_its_check() {
    let plan = serde_json::json!({"steps": [
        {"id": "write", "prompt": "write the notes", "needs": ["look"], "verify": "mentions the port"},
        {"id": "look", "prompt": "find the port"}
    ]});
    let mut run = run(
        PermissionChoice::Once,
        vec![
            calls(&[("workflow", plan)]),
            says("port 8080"),
            says("notes without it"),
            says("FAIL: the port is missing"),
            says("notes: port 8080"),
            says("PASS"),
            says("done"),
        ],
    );
    send(&mut run).await;
    let report = &tool_results(&run)[0];
    assert!(report.starts_with("2 of 2 steps succeeded."), "{report}");
    assert!(report.contains("## look\nport 8080") && report.contains("## write\nnotes: port 8080"), "{report}");

    let circle = serde_json::json!({"steps": [{"id": "a", "prompt": "x", "needs": ["b"]}, {"id": "b", "prompt": "y", "needs": ["a"]}]});
    let mut run = self::run(PermissionChoice::Once, vec![calls(&[("workflow", circle)]), says("done")]);
    send(&mut run).await;
    assert!(tool_results(&run)[0].contains("circle"));
}
