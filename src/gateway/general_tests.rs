use std::path::Path;
use std::sync::{Arc, Mutex};

use super::brain::{Brain, MAX_RECOVERY, Running};
use super::general;
use super::turn::{TurnOutcome, TurnRequest, TurnRunner};

const SID: &str = "general-chat";

/// Stands in for `gray -p --session`: takes the inbox like the real one does,
/// unless the turn is set to fail before it gets that far.
struct Fake {
    inbox: std::path::PathBuf,
    takes: bool,
    error: Option<&'static str>,
    seen: Mutex<Vec<(Option<String>, std::path::PathBuf)>>,
}

#[async_trait::async_trait]
impl TurnRunner for Fake {
    async fn run(&self, req: TurnRequest) -> TurnOutcome {
        self.seen.lock().unwrap().push((req.session_id, req.cwd));
        if self.takes {
            for path in super::event::spool_files(&self.inbox) {
                std::fs::remove_file(path).unwrap();
            }
        }
        TurnOutcome {
            session_id: Some(SID.into()),
            text: "done".into(),
            error: self.error.map(str::to_string),
        }
    }
}

fn home_with_general() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let sessions = home.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let header = serde_json::json!({"id": SID, "cwd": home.path()});
    std::fs::write(sessions.join(format!("{SID}.jsonl")), format!("{header}\n")).unwrap();
    std::fs::write(
        home.path().join("main-chat.json"),
        serde_json::json!({"session": SID}).to_string(),
    )
    .unwrap();
    home
}

fn fake(home: &Path, takes: bool, error: Option<&'static str>) -> Arc<Fake> {
    Arc::new(Fake {
        inbox: crate::cron_serve::session_inbox(home, SID).unwrap(),
        takes,
        error,
        seen: Mutex::new(Vec::new()),
    })
}

fn left(home: &Path) -> general::Waiting {
    general::waiting(home, SID)
}

#[tokio::test]
async fn waiting_work_runs_in_general_while_it_is_closed() {
    let home = home_with_general();
    general::post(home.path(), SID, "cron: x", "check the deploy", 0).unwrap();
    let runner = fake(home.path(), true, None);
    let mut brain = Brain::new(home.path(), runner.clone());
    let mut done = brain.take_done();
    brain.step(0);
    brain.step(0);
    brain.finish(done.recv().await.unwrap());
    brain.step(0);

    let seen = runner.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some(SID));
    assert_eq!(seen[0].1, home.path());
    assert!(left(home.path()).files.is_empty());
    assert_eq!(brain.busy_keys(), 0);
    let outbox = super::event::spool_files(&brain.dir.join("outbox"));
    assert!(outbox.is_empty(), "the result is in General already");
}

#[tokio::test]
async fn general_is_left_alone_while_it_is_open_or_paused() {
    let home = home_with_general();
    general::post(home.path(), SID, "cron: x", "check the deploy", 0).unwrap();
    let runner = fake(home.path(), true, None);
    let mut brain = Brain::new(home.path(), runner.clone());

    let open = home.path().join("sessions").join(format!("{SID}.open"));
    let window = std::fs::File::create(open).unwrap();
    window.lock().unwrap();
    brain.step(0);
    assert_eq!(brain.busy_keys(), 0);

    drop(window);
    std::fs::write(brain.dir.join("PAUSED"), "").unwrap();
    brain.step(0);
    assert_eq!(brain.busy_keys(), 0);

    std::fs::remove_file(brain.dir.join("PAUSED")).unwrap();
    brain.step(0);
    assert_eq!(brain.busy_keys(), 1);
}

#[tokio::test]
async fn a_failed_turn_goes_back_to_general_and_gives_up_in_the_end() {
    let home = home_with_general();
    general::post(home.path(), SID, "cron: x", "check the deploy", 0).unwrap();
    let runner = fake(home.path(), true, Some("provider is down"));
    let mut turns = 0;
    while !left(home.path()).files.is_empty() {
        assert_eq!(left(home.path()).attempt, turns);
        let mut brain = Brain::new(home.path(), runner.clone());
        let mut done = brain.take_done();
        brain.step(0);
        brain.finish(done.recv().await.unwrap());
        brain.step(0);
        assert_eq!(brain.busy_keys(), 0, "no second try at once");
        turns += 1;
    }
    assert_eq!(turns, MAX_RECOVERY + 1);
}

#[tokio::test]
async fn a_turn_that_never_started_leaves_the_work_as_it_was() {
    let home = home_with_general();
    general::post(home.path(), SID, "cron: x", "check the deploy", 0).unwrap();
    let before = left(home.path());
    let runner = fake(home.path(), false, Some("session is open"));
    let mut brain = Brain::new(home.path(), runner);
    let mut done = brain.take_done();
    brain.step(0);
    brain.finish(done.recv().await.unwrap());
    assert_eq!(left(home.path()), before);
}

#[test]
fn a_turn_cut_short_by_a_restart_goes_back_to_general() {
    let home = home_with_general();
    let mut brain = Brain::new(home.path(), fake(home.path(), true, None));
    let record = Running {
        turn: "t".into(),
        key: general::KEY.into(),
        events: vec![general::event(general::KEY, 0)],
        started_at: 0,
        child: None,
    };
    crate::cron::store::atomic_write_json(&brain.dir.join("running").join("t.json"), &record)
        .unwrap();
    brain.recover();
    assert_eq!(left(home.path()).files.len(), 1);
    assert_eq!(left(home.path()).attempt, 1);
}

#[test]
fn a_home_without_general_has_nothing_to_run() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(general::session(home.path()), None);
    std::fs::write(home.path().join("main-chat.json"), r#"{"session":"gone"}"#).unwrap();
    assert_eq!(general::session(home.path()), None);
}

#[test]
fn failures_wait_longer_each_time() {
    let mut b = general::Backoff::default();
    assert!(b.ready(0));
    b.failed(0);
    assert!(!b.ready(59) && b.ready(60));
    b.failed(60);
    assert!(!b.ready(179) && b.ready(180));
    for _ in 0..20 {
        b.failed(0);
    }
    assert!(b.ready(1800));
    b.worked();
    assert!(b.ready(0));
}
