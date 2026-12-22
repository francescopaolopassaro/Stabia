use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};

use super::*;

/// A project folder with a sibling holding what must stay out of reach.
fn fixture(edits: EditMode, trusted: bool) -> (PathBuf, PermissionPolicy) {
    let base = std::env::temp_dir().join(format!("stabia-gate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(base.join("work/src")).unwrap();
    std::fs::write(base.join("work/src/a.txt"), "a").unwrap();
    std::fs::write(base.join("secret.txt"), "s").unwrap();
    let rules = Arc::new(PermissionRulesStore::in_memory());
    let policy = PermissionPolicy::new(base.join("work"), rules, edits);
    if trusted {
        policy.rules().set_trust(policy.root(), TrustState::Trusted).unwrap();
    }
    (base, policy)
}

fn silent(policy: &PermissionPolicy, tool: &str, mut args: Value) -> bool {
    policy
        .requests_for(tool, &mut args)
        .iter()
        .all(|r| policy.is_silently_allowed(r))
}

fn shell(command: &str) -> Value {
    json!({ "command": command })
}

#[test]
fn an_untrusted_folder_asks_for_everything() {
    let (_, p) = fixture(EditMode::AcceptEdits, false);
    assert!(!silent(&p, "file_read", json!({"file": "src/a.txt"})));
    assert!(!silent(&p, "shell_execute", shell("ls")));
}

#[test]
fn a_trusted_folder_reads_silently_but_writes_only_in_accept_edits() {
    let (_, p) = fixture(EditMode::AlwaysAsk, true);
    assert!(silent(&p, "file_read", json!({"file": "src/a.txt"})));
    assert!(silent(&p, "shell_execute", shell("cat src/a.txt | grep a")));
    assert!(!silent(&p, "file_write", json!({"file": "src/a.txt"})));
    p.set_edits(EditMode::AcceptEdits);
    assert!(silent(&p, "file_write", json!({"file": "src/new.txt"})));
    assert!(!silent(&p, "file_write", json!({"file": ".git/hooks/pre-commit"})));
}

#[test]
fn leaving_the_folder_asks() {
    let (base, p) = fixture(EditMode::AcceptEdits, true);
    let secret = base.join("secret.txt").display().to_string().replace('\\', "/");
    assert!(!silent(&p, "file_read", json!({"file": "../secret.txt"})));
    assert!(!silent(&p, "file_write", json!({"file": secret.clone()})));
    assert!(!silent(&p, "rename_file", json!({"source": "src/a.txt", "destination": "../x"})));
    assert!(!silent(&p, "glob_search", json!({"pattern": "../*"})));
    for command in [
        "cat ../secret.txt".to_string(),
        format!("cat '{secret}'"),
        "cd .. && cat secret.txt".to_string(),
        "cat $HOME/x".to_string(),
        "ls > ../out".to_string(),
    ] {
        assert!(!silent(&p, "shell_execute", shell(&command)), "{command}");
    }
    assert!(!silent(&p, "shell_execute", json!({"command": "ls", "working_directory": ".."})));
    assert!(!silent(&p, "shell_execute", json!({"command": "ls", "environment": {"PATH": "x"}})));
}

#[test]
fn the_tool_receives_the_path_that_was_judged() {
    let (_, p) = fixture(EditMode::AlwaysAsk, true);
    let mut args = json!({"file": "src/../src/a.txt"});
    let requests = p.requests_for("file_read", &mut args);
    assert_eq!(args["file"].as_str(), Some(requests[0].display.as_str()));
    assert!(std::path::Path::new(&requests[0].display).is_absolute());
}

#[test]
fn a_rule_covers_its_command_and_nothing_chained_to_it() {
    let (_, p) = fixture(EditMode::AlwaysAsk, true);
    p.rules().add(p.root(), PermissionKind::Shell, "git commit*").unwrap();
    assert!(silent(&p, "shell_execute", shell("git commit -m x")));
    for command in ["git commit -m x && rm -rf .", "git commit -m `id`", "git commit -F ../secret.txt", "git push"] {
        assert!(!silent(&p, "shell_execute", shell(command)), "{command}");
    }
}

struct Answer(PermissionChoice);

#[async_trait::async_trait]
impl Approver for Answer {
    async fn ask(&self, _: &PermissionRequest, _: bool) -> PermissionChoice {
        self.0
    }
}

async fn check(gate: &PermissionGate, p: &PermissionPolicy, tool: &str, mut args: Value) -> bool {
    let requests = p.requests_for(tool, &mut args);
    gate.check(p, &requests[0]).await == PermissionOutcome::Allowed
}

#[tokio::test]
async fn plan_mode_refuses_without_asking() {
    let (_, p) = fixture(EditMode::Plan, true);
    let gate = PermissionGate::new(Answer(PermissionChoice::Once));
    assert!(!check(&gate, &p, "file_write", json!({"file": "src/a.txt"})).await);
    assert!(!check(&gate, &p, "shell_execute", shell("rm a")).await);
    assert!(!check(&gate, &p, "http_get", json!({"url": "https://example.com"})).await);
    assert!(check(&gate, &p, "file_write", json!({"file": "plan.md"})).await);
    assert!(check(&gate, &p, "shell_execute", shell("ls")).await);
}

#[tokio::test]
async fn always_is_remembered() {
    let (_, p) = fixture(EditMode::AlwaysAsk, false);
    let url = json!({"url": "https://example.com/a"});
    assert!(!check(&PermissionGate::new(DenyAll), &p, "http_get", url.clone()).await);
    assert!(check(&PermissionGate::new(Answer(PermissionChoice::Always)), &p, "http_get", url.clone()).await);
    assert!(check(&PermissionGate::new(DenyAll), &p, "http_get", url).await);
}

#[test]
fn the_store_survives_a_restart_in_kodinn_cli_layout() {
    let dir = std::env::temp_dir().join(format!("stabia-store-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("permissions.json");
    let store = PermissionRulesStore::open(&file);
    store.add(&dir, PermissionKind::Shell, "ls*").unwrap();
    store.set_trust(&dir, TrustState::Trusted).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"Rules\"") && text.contains("\"Kind\": \"Shell\""));
    let again = PermissionRulesStore::open(&file);
    assert!(again.matches(&dir, PermissionKind::Shell, "ls -la"));
    assert_eq!(again.trust(&dir), TrustState::Trusted);
}
