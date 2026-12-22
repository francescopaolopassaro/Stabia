use super::*;
use crossterm::event::KeyModifiers;

fn press(panel: &mut Panel, code: KeyCode) -> Outcome {
    panel.key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn typed(panel: &mut Panel, text: &str) {
    for c in text.chars() {
        press(panel, KeyCode::Char(c));
    }
    press(panel, KeyCode::Enter);
}

fn git(root: &Path, args: &[&str]) {
    repo::run(root, args).unwrap();
}

#[test]
fn a_file_is_committed_a_branch_merged_and_a_conflict_resolved() {
    let root = std::env::temp_dir().join(format!("stabia-git-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let write = |text: &str| std::fs::write(root.join("a.txt"), text).unwrap();
    let mut panel = Panel::open(&root);
    assert!(!panel.repository);
    press(&mut panel, KeyCode::Char('i'));
    for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("core.autocrlf", "false")] {
        git(&root, &["config", key, value]);
    }
    write("one\n");
    panel.refresh();
    press(&mut panel, KeyCode::Char(' '));
    press(&mut panel, KeyCode::Char('c'));
    typed(&mut panel, "first");
    assert!(panel.status.changes.is_empty(), "{:?}", panel.said);

    press(&mut panel, KeyCode::Char('3'));
    press(&mut panel, KeyCode::Char('n'));
    typed(&mut panel, "side");
    write("side\n");
    git(&root, &["commit", "-am", "side"]);
    git(&root, &["checkout", "-"]);
    write("main\n");
    git(&root, &["commit", "-am", "main"]);
    assert!(repo::run(&root, &["merge", "side"]).is_err());

    press(&mut panel, KeyCode::Char('1'));
    panel.refresh();
    assert_eq!(panel.status.doing, Some("merge"));
    press(&mut panel, KeyCode::Enter);
    press(&mut panel, KeyCode::Char('b'));
    press(&mut panel, KeyCode::Enter);
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "main\nside\n", "{:?}", panel.said);
    press(&mut panel, KeyCode::Char('C'));
    assert_eq!(panel.status.doing, None, "{:?}", panel.said);

    press(&mut panel, KeyCode::Char('2'));
    assert_eq!(panel.rows.len(), 4);
    assert!(panel.rows[0].graph.iter().any(|c| c.0 == '◎'));

    // Discarding asks first.
    press(&mut panel, KeyCode::Char('1'));
    write("changed\n");
    panel.refresh();
    press(&mut panel, KeyCode::Char('d'));
    press(&mut panel, KeyCode::Char('n'));
    assert_eq!(panel.status.changes.len(), 1);
    press(&mut panel, KeyCode::Char('d'));
    press(&mut panel, KeyCode::Char('y'));
    assert!(panel.status.changes.is_empty(), "{:?}", panel.said);

    // Git flow, from start to finish.
    press(&mut panel, KeyCode::Char('3'));
    press(&mut panel, KeyCode::Char('F'));
    press(&mut panel, KeyCode::Char('S'));
    typed(&mut panel, "feature shiny");
    assert_eq!(panel.status.branch, "feature/shiny", "{:?}", panel.said);
    write("shiny\n");
    git(&root, &["commit", "-am", "shiny"]);
    press(&mut panel, KeyCode::Char('E'));
    assert_eq!(panel.status.branch, "develop", "{:?}", panel.said);
    assert_eq!(press(&mut panel, KeyCode::Esc), Outcome::Close);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_remote_address_becomes_a_web_page() {
    assert_eq!(web_address("git@github.com:a/b.git").unwrap(), "https://github.com/a/b");
    assert_eq!(web_address("https://token@host/a/b").unwrap(), "https://host/a/b");
}
