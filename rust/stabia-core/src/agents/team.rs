//! The team's shared task board, after Kodinn CLI's `team_task`: one list of work the lead seeds
//! and the workers take from.

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    InProgress,
    Done,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub id: usize,
    pub subject: String,
    pub description: String,
    pub status: Status,
    pub owner: String,
    pub blocked_by: Vec<usize>,
}

#[derive(Debug, Default)]
struct State {
    name: String,
    tasks: Vec<Task>,
}

#[derive(Debug, Clone, Default)]
pub struct Board(Arc<Mutex<State>>);

fn ids(text: &str) -> Vec<usize> {
    text.split([';', ',', ' ', '\n']).filter_map(|s| s.trim().trim_start_matches('#').parse().ok()).collect()
}

/// Whether `from` waits, directly or not, on `target`.
fn waits_on(tasks: &[Task], from: usize, target: usize, depth: usize) -> bool {
    depth < tasks.len()
        && tasks.iter().find(|t| t.id == from).is_some_and(|t| {
            t.blocked_by.iter().any(|&b| b == target || waits_on(tasks, b, target, depth + 1))
        })
}

fn describe(tasks: &[Task], task: &Task) -> String {
    let mark = match task.status {
        Status::Done => "[done]",
        Status::InProgress => "[in progress]",
        Status::Open => "[open]",
    };
    let mut line = format!("#{} {mark} {}", task.id, task.subject);
    if !task.owner.is_empty() {
        line.push_str(&format!(" — owner: {}", task.owner));
    }
    let waiting: Vec<String> = task
        .blocked_by
        .iter()
        .filter(|&&b| tasks.iter().any(|t| t.id == b && t.status != Status::Done))
        .map(|b| format!("#{b}"))
        .collect();
    if !waiting.is_empty() {
        line.push_str(&format!(" — waits on {}", waiting.join(", ")));
    }
    line
}

fn add(state: &mut State, subject: &str, description: &str, blocked_by: Vec<usize>) -> Result<usize, String> {
    if subject.trim().is_empty() {
        return Err("a task needs a subject".into());
    }
    if let Some(unknown) = blocked_by.iter().find(|&&b| !state.tasks.iter().any(|t| t.id == b)) {
        return Err(format!("there is no task #{unknown} to wait on"));
    }
    let id = state.tasks.last().map_or(1, |t| t.id + 1);
    state.tasks.push(Task {
        id,
        subject: subject.trim().into(),
        description: description.into(),
        status: Status::Open,
        owner: String::new(),
        blocked_by,
    });
    Ok(id)
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The team's purpose and its tasks.
    pub fn view(&self) -> (String, Vec<Task>) {
        let state = self.lock();
        (state.name.clone(), state.tasks.clone())
    }

    pub fn lines(&self) -> Vec<String> {
        let state = self.lock();
        state.tasks.iter().map(|t| describe(&state.tasks, t)).collect()
    }

    pub fn clear(&self) {
        *self.lock() = State::default();
    }

    /// `team_create`: a fresh board, seeded with `tasks="first;second"`.
    pub(crate) fn create(&self, args: &Value) -> Result<String, String> {
        let name = args["name"].as_str().unwrap_or_default().trim();
        if name.is_empty() {
            return Err("a team needs a name".into());
        }
        let mut state = self.lock();
        *state = State { name: name.into(), tasks: Vec::new() };
        for subject in args["tasks"].as_str().unwrap_or_default().split([';', '\n']) {
            let _ = add(&mut state, subject, "", Vec::new());
        }
        Ok(format!(
            "Team \"{name}\" started with {} task(s) on the board. Spawn workers with the task tool, each with a name \
             and background true; tell each in its prompt to take open tasks with team_task. You hear from each when \
             it ends; agent_send to=\"*\" speaks to all of them.",
            state.tasks.len()
        ))
    }

    /// `team_delete`: ends the team, naming what was left open.
    pub(crate) fn delete(&self) -> String {
        let mut state = self.lock();
        let open: Vec<String> =
            state.tasks.iter().filter(|t| t.status != Status::Done).map(|t| describe(&state.tasks, t)).collect();
        *state = State::default();
        if open.is_empty() {
            "Team ended; every task was completed.".into()
        } else {
            format!("Team ended with {} task(s) not completed:\n{}", open.len(), open.join("\n"))
        }
    }

    /// `team_task`, on behalf of `me`.
    pub(crate) fn task(&self, me: &str, args: &Value) -> Result<String, String> {
        let text = |key: &str| args[key].as_str().unwrap_or_default().trim().to_string();
        let mut state = self.lock();
        let action = if text("action").is_empty() { "list".to_string() } else { text("action") };
        if action == "create" {
            let id = add(&mut state, &text("subject"), &text("description"), ids(&text("blocked_by")))?;
            let added = describe(&state.tasks, &state.tasks[state.tasks.len() - 1]);
            debug_assert_eq!(state.tasks.last().map(|t| t.id), Some(id));
            return Ok(format!("Added {added}"));
        }
        if action == "list" {
            let lines: Vec<String> = state.tasks.iter().map(|t| describe(&state.tasks, t)).collect();
            return Ok(if lines.is_empty() { "The board is empty.".into() } else { lines.join("\n") });
        }
        let wanted = ids(&args["id"].to_string().replace('"', "")).first().copied();
        let at = wanted
            .and_then(|id| state.tasks.iter().position(|t| t.id == id))
            .ok_or("no task with that id — team_task list shows them")?;
        let id = state.tasks[at].id;
        match action.as_str() {
            "get" => Ok(format!("{}\n{}", describe(&state.tasks, &state.tasks[at]), state.tasks[at].description)),
            "claim" => {
                let task = &state.tasks[at];
                let owner = if text("owner").is_empty() { me.to_string() } else { text("owner") };
                if task.status == Status::Done {
                    return Err("that task is already completed".into());
                }
                if !task.owner.is_empty() && task.owner != owner {
                    return Err(format!("already taken by {} — pick another open task", task.owner));
                }
                if task.blocked_by.iter().any(|&b| state.tasks.iter().any(|t| t.id == b && t.status != Status::Done)) {
                    return Err("that task waits on others that are not completed yet".into());
                }
                state.tasks[at].owner = owner;
                state.tasks[at].status = Status::InProgress;
                Ok(format!("Yours now: {}\n{}", describe(&state.tasks, &state.tasks[at]), state.tasks[at].description))
            }
            "update" => {
                let more = ids(&text("blocked_by"));
                for &b in &more {
                    if b == id || waits_on(&state.tasks, b, id, 0) {
                        return Err(format!("waiting on #{b} would make a cycle"));
                    }
                    if !state.tasks.iter().any(|t| t.id == b) {
                        return Err(format!("there is no task #{b} to wait on"));
                    }
                }
                let task = &mut state.tasks[at];
                task.blocked_by.extend(more);
                match text("status").as_str() {
                    "pending" | "open" => task.status = Status::Open,
                    "in_progress" | "in progress" => task.status = Status::InProgress,
                    "completed" | "done" => task.status = Status::Done,
                    _ => {}
                }
                // An empty owner frees the task; no owner at all leaves it.
                if let Some(owner) = args["owner"].as_str() {
                    task.owner = owner.trim().into();
                }
                if !text("subject").is_empty() {
                    task.subject = text("subject");
                }
                if !text("description").is_empty() {
                    task.description = text("description");
                }
                Ok(format!("Updated {}", describe(&state.tasks, &state.tasks[at])))
            }
            _ => Err("action is create, list, get, claim or update".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_task_is_taken_once_and_only_when_it_is_free() {
        let board = Board::default();
        board.create(&json!({"name": "port", "tasks": "read;write"})).unwrap();
        board.task("lead", &json!({"action": "update", "id": "2", "blocked_by": "1"})).unwrap();
        assert!(board.task("a", &json!({"action": "claim", "id": 2})).unwrap_err().contains("waits"));
        assert!(board.task("lead", &json!({"action": "update", "id": "1", "blocked_by": "2"})).unwrap_err().contains("cycle"));
        board.task("a", &json!({"action": "claim", "id": "#1"})).unwrap();
        assert!(board.task("b", &json!({"action": "claim", "id": "1"})).unwrap_err().contains("taken by a"));
        board.task("a", &json!({"action": "update", "id": "1", "status": "completed"})).unwrap();
        board.task("b", &json!({"action": "claim", "id": "2"})).unwrap();
        assert!(board.delete().contains("1 task(s) not completed"));
        assert_eq!(board.lines().len(), 0);
    }
}
