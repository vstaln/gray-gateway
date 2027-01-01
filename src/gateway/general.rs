//! General, kept going while no window has it open.
//!
//! General is the one chat the app names in `main-chat.json`. Anything meant
//! for it (a scheduled wake, a message from another chat) waits as a file in
//! its session inbox, and only a process that has the chat open reads that.
//! With the app closed nobody does, so the daemon steps in: it resumes the
//! same session for one turn, which takes the waiting files with it. While a
//! window or terminal has General open the daemon leaves it alone.

use std::io::BufRead as _;
use std::path::{Path, PathBuf};

pub const KEY: &str = "general";

const PROMPT: &str = "This chat is not open in a window, so this turn runs in the background. \
     Handle what arrived above and leave the result here: the owner reads it when they open \
     the chat.";

const RETRY_FIRST_SECS: i64 = 60;
const RETRY_MAX_SECS: i64 = 1800;

/// General's session id, when the app has made one and its transcript exists.
pub fn session(home: &Path) -> Option<String> {
    let raw = std::fs::read(home.join("main-chat.json")).ok()?;
    let said: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let id = said.get("session")?.as_str()?;
    (crate::vendor::valid_session_id(id) && transcript(home, id).is_file()).then(|| id.to_string())
}

fn transcript(home: &Path, id: &str) -> PathBuf {
    home.join("sessions").join(format!("{id}.jsonl"))
}

/// The folder the chat was started in, if it is still there.
pub fn cwd(home: &Path, id: &str) -> Option<PathBuf> {
    let file = std::fs::File::open(transcript(home, id)).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file).read_line(&mut line).ok()?;
    let header: serde_json::Value = serde_json::from_str(&line).ok()?;
    Some(PathBuf::from(header.get("cwd")?.as_str()?)).filter(|p| p.is_dir())
}

pub fn is_open(home: &Path, id: &str) -> bool {
    crate::session::open_lock_held(&home.join("sessions"), id)
}

/// What waits in the chat's inbox and is due.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub files: Vec<PathBuf>,
    /// How many background turns already failed on this work.
    pub attempt: u32,
}

pub fn waiting(home: &Path, id: &str) -> Waiting {
    let mut out = Waiting::default();
    let Some(dir) = crate::cron_serve::session_inbox(home, id) else {
        return out;
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    for path in super::event::spool_files(&dir) {
        let entry: serde_json::Value = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if entry["not_before_ms"].as_i64().is_some_and(|t| t > now_ms) {
            continue;
        }
        let attempt = entry["attempt"].as_u64().unwrap_or(0) as u32;
        out.attempt = out.attempt.max(attempt);
        out.files.push(path);
    }
    out
}

/// Leave something in the chat's inbox. Whoever has the chat reads it: an open
/// window at once, the daemon otherwise.
pub fn post(home: &Path, id: &str, card: &str, prompt: &str, attempt: u32) -> anyhow::Result<()> {
    let dir = crate::cron_serve::session_inbox(home, id)
        .ok_or_else(|| anyhow::anyhow!("unsafe session id {id:?}"))?;
    let entry = serde_json::json!({"card": card, "prompt": prompt, "attempt": attempt});
    crate::cron_serve::write_entry(&dir, &entry.to_string())
}

/// Put back work that a turn took from the inbox and did not finish.
pub fn put_back(home: &Path, id: &str, why: &str, attempt: u32) -> anyhow::Result<()> {
    let prompt = format!(
        "The last background turn in this chat stopped before it finished ({why}). Check \
         what was already done before redoing anything, then finish it."
    );
    post(
        home,
        id,
        "wake: finish the last background turn",
        &prompt,
        attempt,
    )
}

pub fn event(key: &str, attempt: u32) -> super::event::Event {
    let mut ev = super::event::Event::new(super::event::Kind::System, key, PROMPT, None);
    ev.attempt = attempt;
    ev
}

/// Spaces out background turns that keep failing, so an unreachable provider
/// is not asked again every two seconds.
#[derive(Debug, Default)]
pub struct Backoff {
    fails: u32,
    until: i64,
}

impl Backoff {
    pub fn ready(&self, now: i64) -> bool {
        now >= self.until
    }

    pub fn failed(&mut self, now: i64) {
        let wait = RETRY_FIRST_SECS << self.fails.min(5);
        self.fails += 1;
        self.until = now + wait.min(RETRY_MAX_SECS);
    }

    pub fn worked(&mut self) {
        *self = Self::default();
    }
}
