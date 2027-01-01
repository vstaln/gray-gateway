use std::path::Path;
use std::sync::{Arc, Mutex};

use super::brain::{Brain, Running};
use super::standing::{self, Chat};
use super::turn::{ChildRunner, TurnOutcome, TurnRequest, TurnRunner};
use super::{event, general};

/// Takes a chat's inbox like `gray -p --session` does, and fails in the chats
/// it is told to.
struct Fake {
    home: std::path::PathBuf,
    fails: &'static [&'static str],
    seen: Mutex<Vec<Chat>>,
}

#[async_trait::async_trait]
impl TurnRunner for Fake {
    async fn run(&self, req: TurnRequest) -> TurnOutcome {
        let id = req.session_id.unwrap();
        for path in general::waiting(&self.home, &id).files {
            std::fs::remove_file(path).unwrap();
        }
        let fails = self.fails.contains(&id.as_str());
        self.seen.lock().unwrap().push(req.chat);
        TurnOutcome {
            session_id: Some(id),
            text: "all green".into(),
            error: fails.then(|| "no such model".to_string()),
        }
    }
}

fn fake(home: &Path, fails: &'static [&'static str]) -> Arc<Fake> {
    Arc::new(Fake {
        home: home.to_path_buf(),
        fails,
        seen: Mutex::new(Vec::new()),
    })
}

fn chat(home: &Path, id: &str, set: Option<&str>) {
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let header = serde_json::json!({"id": id, "cwd": home});
    std::fs::write(sessions.join(format!("{id}.jsonl")), format!("{header}\n")).unwrap();
    if let Some(set) = set {
        std::fs::write(sessions.join(format!("{id}.standing")), set).unwrap();
    }
}

fn general_is(home: &Path, id: &str) {
    chat(home, id, None);
    let said = serde_json::json!({"session": id}).to_string();
    std::fs::write(home.join("main-chat.json"), said).unwrap();
}

fn post(home: &Path, id: &str) {
    general::post(home, id, "cron: x", "check the build", 0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
}

fn waits(home: &Path, id: &str) -> usize {
    general::waiting(home, id).files.len()
}

#[tokio::test]
async fn a_standing_chat_runs_closed_with_its_own_model_and_others_wait() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let set = r#"{"provider":"acme","model":"small","effort":"low","by":"mybots"}"#;
    chat(home, "scout", Some(set));
    chat(home, "plain", None);
    post(home, "scout");
    post(home, "plain");
    let runner = fake(home, &[]);
    let mut brain = Brain::new(home, runner.clone());
    let mut done = brain.take_done();
    brain.step(0);
    brain.finish(done.recv().await.unwrap());
    brain.step(0);
    assert_eq!(brain.busy_keys(), 0);
    let seen = runner.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].id, "scout");
    assert_eq!(seen[0].provider.as_deref(), Some("acme"));
    assert_eq!(seen[0].model.as_deref(), Some("small"));
    assert_eq!(seen[0].effort.as_deref(), Some("low"));
    assert_eq!((waits(home, "scout"), waits(home, "plain")), (0, 1));
}

#[tokio::test]
async fn a_paused_or_open_chat_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    chat(home, "asleep", Some(r#"{"paused":true}"#));
    chat(home, "open", Some("{}"));
    let window = std::fs::File::create(home.join("sessions/open.open")).unwrap();
    window.lock().unwrap();
    post(home, "asleep");
    post(home, "open");
    let mut brain = Brain::new(home, fake(home, &[]));
    brain.step(0);
    assert_eq!(brain.busy_keys(), 0);

    chat(home, "asleep", Some(r#"{"paused":false}"#));
    brain.step(0);
    assert_eq!(brain.busy_keys(), 1);
}

#[tokio::test]
async fn one_chat_failing_does_not_hold_up_another() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    chat(home, "bad", Some("{}"));
    chat(home, "good", Some("{}"));
    post(home, "bad");
    post(home, "good");
    let runner = fake(home, &["bad"]);
    let mut brain = Brain::new(home, runner.clone());
    let mut done = brain.take_done();
    for _ in 0..2 {
        brain.step(0);
        assert_eq!(brain.busy_keys(), 1, "one turn stays free for the owner");
        brain.finish(done.recv().await.unwrap());
    }
    brain.step(0);
    assert_eq!(
        brain.busy_keys(),
        0,
        "the failed one waits before its retry"
    );
    let order: Vec<String> = runner
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(order, ["bad", "good"]);
    assert_eq!((waits(home, "bad"), waits(home, "good")), (1, 0));
    assert_eq!(general::waiting(home, "bad").attempt, 1);
}

#[tokio::test]
async fn general_keeps_its_place_beside_the_others() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    general_is(home, "main");
    chat(home, "main", Some(r#"{"model":"big"}"#));
    chat(home, "scout", Some("{}"));
    post(home, "scout");
    post(home, "main");
    let keys: Vec<String> = standing::chats(home).iter().map(Chat::key).collect();
    assert_eq!(keys, ["general", "standing:scout"]);
    assert_eq!(standing::chats(home)[0].model.as_deref(), Some("big"));
    let mut brain = Brain::new(home, fake(home, &[]));
    brain.step(0);
    assert_eq!(brain.busy_keys(), 2);
}

#[test]
fn a_cut_short_turn_goes_back_to_its_own_chat() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    general_is(home, "main");
    chat(home, "scout", Some("{}"));
    let mut brain = Brain::new(home, fake(home, &[]));
    for key in ["standing:scout", "standing:deleted", "standing:../main"] {
        let record = Running {
            turn: "t".into(),
            key: key.into(),
            events: vec![general::event(key, 0)],
            started_at: 0,
            child: None,
        };
        let path = brain.dir.join("running").join("t.json");
        crate::cron::store::atomic_write_json(&path, &record).unwrap();
        brain.recover();
    }
    assert_eq!((waits(home, "scout"), waits(home, "main")), (1, 0));
    assert_eq!(event::pending(&brain.dir).len(), 0);
}

#[tokio::test]
async fn a_chat_app_hears_which_chat_it_was() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    chat(home, "scout", Some("{}"));
    std::fs::write(home.join("sessions/scout.title"), "Build scout").unwrap();
    post(home, "scout");
    let mut brain = Brain::new(home, fake(home, &[]));
    let owner = serde_json::json!({"owners": [{"platform": "telegram", "chat": "1"}]});
    std::fs::write(brain.dir.join("config.json"), owner.to_string()).unwrap();
    let mut done = brain.take_done();
    brain.step(0);
    brain.finish(done.recv().await.unwrap());
    let sent = event::spool_files(&brain.dir.join("outbox"));
    assert_eq!(sent.len(), 1);
    let sent = std::fs::read_to_string(&sent[0]).unwrap();
    assert!(sent.contains("Build scout:\\n\\nall green"), "{sent}");
}

#[cfg(unix)]
#[tokio::test]
async fn the_settings_reach_gray() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("gray");
    let said = dir.path().join("said");
    let script = format!(
        "#!/bin/sh\necho \"$* effort=$GRAY_THINKING_EFFORT\" > '{}'\n",
        said.display()
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = ChildRunner {
        gray_bin: bin,
        home: dir.path().to_path_buf(),
    };
    let request = TurnRequest {
        key: "standing:scout".into(),
        session_id: Some("scout".into()),
        prompt: "go".into(),
        route: None,
        kind: event::Kind::System,
        cwd: dir.path().to_path_buf(),
        timeout: std::time::Duration::from_secs(30),
        running: None,
        chat: Chat {
            provider: Some("acme".into()),
            model: Some("small".into()),
            effort: Some("low".into()),
            ..Chat::default()
        },
    };
    // A test that forks at the wrong moment can hold the script open for a bit.
    for _ in 0..20 {
        runner.run(request.clone()).await;
        if said.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let said = std::fs::read_to_string(said).unwrap();
    assert!(
        said.contains("--session scout --provider acme --model small effort=low"),
        "{said}"
    );
}
