//! Producer side of the session send mailbox. Wire format is core's
//! `session_send.rs` + `session_mailbox.rs`, byte for byte:
//!   inbox:    <home>/cron/inbox/<session>/<ms:020>-<uuid>.json  (0600, dir 0700)
//!   entry:    {"kind":"send","id","from","text","attachments":[abs],"created_ms"}
//!   receipts: <home>/cron/send-receipts/<id>.json {"id","session","state"}
//! The receiving session (core) claims entries and writes the receipts.

use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const KIND: &str = "send";

pub const STATE_WAITING: &str = "waiting";
pub const STATE_NOT_LIVE: &str = "not live";
pub const STATE_READ: &str = "read";
pub const STATE_WORKING: &str = "working";
pub const STATE_REPLIED: &str = "replied";
pub const STATE_DONE: &str = "done";
pub const STATE_DECLINED: &str = "declined";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn default_label() -> String {
    std::env::var("GRAY_SESSION_ID").unwrap_or_default()
}

pub fn clean_label(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).take(64).collect();
    let s = s.trim();
    if s.is_empty() {
        "cli".to_string()
    } else {
        s.to_string()
    }
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn session_id_env() -> Option<String> {
    let s = std::env::var("GRAY_SESSION_ID").ok()?;
    let s = s.trim().to_string();
    session_inbox(Path::new(""), &s).map(|_| s)
}

/// Core's `session_mailbox::session_inbox`.
pub fn session_inbox(home: &Path, session: &str) -> Option<PathBuf> {
    let safe = !session.is_empty()
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    safe.then(|| home.join("cron").join("inbox").join(session))
}

pub fn receipt_dir(home: &Path) -> PathBuf {
    home.join("cron").join("send-receipts")
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Core's `session_mailbox::write_entry`: atomic tmp+rename, 0600, name sorts
/// by enqueue time.
fn write_entry(dir: &Path, body: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let name = format!("{stamp:020}-{}.json", uuid::Uuid::new_v4());
    let tmp = dir.join(format!(".{name}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(&tmp)?, body.as_bytes())?;
    std::fs::rename(&tmp, dir.join(name))?;
    Ok(())
}

pub fn entry_json(
    id: &str,
    from: &str,
    text: &str,
    attachments: &[PathBuf],
    extra: &[(&str, Option<&str>)],
) -> String {
    let mut v = serde_json::json!({
        "kind": KIND,
        "id": id,
        "from": from,
        "text": text,
        "attachments": attachments.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "created_ms": now_ms(),
    });
    for (k, val) in extra {
        if let Some(s) = val {
            v[*k] = serde_json::json!(s);
        }
    }
    v.to_string()
}

pub fn enqueue(
    home: &Path,
    session: &str,
    from: &str,
    text: &str,
    attachments: &[PathBuf],
    extra: &[(&str, Option<&str>)],
) -> anyhow::Result<String> {
    let dir = session_inbox(home, session)
        .ok_or_else(|| anyhow::anyhow!("unsafe session id {session:?}"))?;
    private_dir(&dir)?;
    let id = uuid::Uuid::new_v4().to_string();
    write_entry(&dir, &entry_json(&id, from, text, attachments, extra))?;
    Ok(id)
}

fn read_receipt(home: &Path, id: &str) -> Option<serde_json::Value> {
    if !safe_id(id) {
        return None;
    }
    let text = std::fs::read_to_string(receipt_dir(home).join(format!("{id}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

fn receipt_status(r: &serde_json::Value) -> String {
    if let Some(s) = r["status"].as_str() {
        return s.to_string();
    }
    match r["state"].as_str().unwrap_or("") {
        "steered" | "delivered" => STATE_READ.to_string(),
        "queued" => STATE_WAITING.to_string(),
        "queued (session not live)" => STATE_NOT_LIVE.to_string(),
        other => other.to_string(),
    }
}

fn is_final(s: &str) -> bool {
    matches!(s, STATE_REPLIED | STATE_DONE | STATE_DECLINED)
}

fn live_state(root: &Path, session: &str) -> &'static str {
    if super::store::open_lock_held(root, session) {
        STATE_WAITING
    } else {
        STATE_NOT_LIVE
    }
}

fn receipt_lock(home: &Path, id: &str) -> anyhow::Result<std::fs::File> {
    let dir = receipt_dir(home);
    private_dir(&dir)?;
    let path = dir.join(format!("{id}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn write_receipt(home: &Path, id: &str, v: &serde_json::Value) -> anyhow::Result<()> {
    let dir = receipt_dir(home);
    private_dir(&dir)?;
    let tmp = dir.join(format!(".{id}.{}.tmp", uuid::Uuid::new_v4()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&tmp)?.write_all(v.to_string().as_bytes())?;
    std::fs::rename(&tmp, dir.join(format!("{id}.json")))?;
    Ok(())
}

fn resolve_attachments(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    paths
        .iter()
        .map(|p| {
            let abs =
                std::fs::canonicalize(p).map_err(|e| format!("attach {}: {e}", p.display()))?;
            if abs.is_file() {
                Ok(abs)
            } else {
                Err(format!("attach {}: not a file", p.display()))
            }
        })
        .collect()
}

fn usage(msg: String) -> ! {
    eprintln!("gray send: {msg}");
    std::process::exit(2)
}

fn need(ok: bool, msg: impl Into<String>) {
    if !ok {
        usage(msg.into());
    }
}

fn pending_session(home: &Path, id: &str) -> Option<String> {
    let root = home.join("cron").join("inbox");
    std::fs::read_dir(&root).ok()?.flatten().find_map(|dir| {
        std::fs::read_dir(dir.path()).ok()?.flatten().find_map(|f| {
            let text = std::fs::read_to_string(f.path()).ok()?;
            let v: serde_json::Value = serde_json::from_str(&text).ok()?;
            let hit = v["kind"] == KIND && v["id"] == id;
            hit.then(|| dir.file_name().to_string_lossy().to_string())
        })
    })
}

fn print_status(home: &Path, id: &str) -> anyhow::Result<()> {
    need(safe_id(id), format!("unsafe message id {id:?}"));
    if let Some(mut r) = read_receipt(home, id) {
        r["state"] = serde_json::json!(receipt_status(&r));
        if let Some(o) = r.as_object_mut() {
            o.remove("status");
        }
        println!("{r}");
        return Ok(());
    }
    let Some(session) = pending_session(home, id) else {
        usage(format!("no message {id}"));
    };
    let state = live_state(&home.join("sessions"), &session);
    let out = serde_json::json!({ "id": id, "session": session, "state": state });
    println!("{out}");
    Ok(())
}

fn withdraw(home: &Path, session: &str, id: &str) {
    let Some(dir) = session_inbox(home, session) else {
        return;
    };
    for path in std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if v["kind"] == KIND && v["id"] == id {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn answer(home: &Path, id: &str, status: Option<&str>, text: &str) -> anyhow::Result<()> {
    need(safe_id(id), format!("unsafe message id {id:?}"));
    let Some(me) = session_id_env() else {
        usage(
            "only the chat that received a message may answer it; GRAY_SESSION_ID is not set"
                .into(),
        )
    };
    let final_state = match status.unwrap_or(STATE_REPLIED) {
        STATE_WORKING => None,
        STATE_REPLIED => Some(STATE_REPLIED),
        STATE_DONE => Some(STATE_DONE),
        STATE_DECLINED => Some(STATE_DECLINED),
        other => usage(format!(
            "unknown --status {other:?}: use working, done or declined"
        )),
    };
    let text = text.trim();
    if final_state.is_some() && text.is_empty() && status != Some(STATE_DONE) {
        let what = if status.is_none() {
            "reply"
        } else {
            "declined"
        };
        let need = if status.is_none() { "answer" } else { "reason" };
        usage(format!("{what} needs text: the {need}"));
    }
    if !receipt_dir(home).join(format!("{id}.json")).is_file() {
        usage(format!("no message {id}"));
    }
    let _lock = receipt_lock(home, id)?;
    let Some(mut r) = read_receipt(home, id) else {
        usage(format!("no message {id}"));
    };
    need(
        r["session"].as_str() == Some(me.as_str()),
        format!("message {id} was received by another chat; only that chat may answer it"),
    );
    let current = receipt_status(&r);
    if is_final(&current) {
        need(
            final_state.is_none(),
            format!("message {id} is already {current}: a message takes one final answer"),
        );
        println!("{}", serde_json::json!({ "id": id, "state": current }));
        return Ok(());
    }
    let state = final_state.unwrap_or(STATE_WORKING);
    if let Some(final_state) = final_state {
        if let Some(to) = r["sender"]
            .as_str()
            .filter(|s| session_inbox(home, s).is_some())
        {
            let extra = [
                ("sender", Some(me.as_str())),
                ("reply_to", Some(id)),
                ("answer", Some(final_state)),
            ];
            r["reply_id"] =
                serde_json::json!(enqueue(home, to, &clean_label(&me), text, &[], &extra)?);
        }
        r["answer"] = serde_json::json!(text);
    }
    r["state"] = serde_json::json!(state);
    r["status"] = serde_json::json!(state);
    r["updated_ms"] = serde_json::json!(now_ms());
    write_receipt(home, id, &r)?;
    println!("{}", serde_json::json!({ "id": id, "state": state }));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    session: Option<&str>,
    text: &[String],
    attach: &[PathBuf],
    from: Option<&str>,
    wait: Option<u64>,
    reply_to: Option<&str>,
    status: Option<&str>,
    status_of: Option<&str>,
) -> anyhow::Result<()> {
    let home = super::owner_home()?;
    if status.is_some() && reply_to.is_none() {
        usage("--status is only used with --reply-to".to_string());
    }
    if let Some(id) = status_of {
        if reply_to.is_some() || session.is_some() || !text.is_empty() || !attach.is_empty() {
            usage("--status-of takes only a message id".to_string());
        }
        return print_status(&home, id);
    }
    if let Some(id) = reply_to {
        if wait.is_some() || !attach.is_empty() || from.is_some() {
            usage("--reply-to takes no --attach, --from or --wait".to_string());
        }
        let mut parts: Vec<&str> = session.into_iter().collect();
        parts.extend(text.iter().map(String::as_str));
        return answer(&home, id, status, &parts.join(" "));
    }
    let Some(session) = session else {
        usage("SESSION_ID is required".to_string());
    };
    let root = home.join("sessions");
    let session = match super::store::resolve_unique_prefix(&root, session) {
        Ok(id) => id,
        Err(msg) => usage(msg),
    };
    let text = text.join(" ");
    if text.trim().is_empty() && attach.is_empty() {
        usage("nothing to send: give text or --attach".to_string());
    }
    let attachments = resolve_attachments(attach).unwrap_or_else(|e| usage(e));
    let from = clean_label(&from.map(str::to_string).unwrap_or_else(default_label));
    let live = super::store::open_lock_held(&root, &session);
    let sender = session_id_env();
    let extra = [("sender", sender.as_deref())];
    let id = enqueue(&home, &session, &from, &text, &attachments, &extra)?;
    let mut state = if live { STATE_WAITING } else { STATE_NOT_LIVE }.to_string();
    let mut answer: Option<String> = None;
    if let Some(secs) = wait {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        loop {
            match read_receipt(&home, &id) {
                Some(receipt) => {
                    state = receipt_status(&receipt);
                    if is_final(&state) {
                        answer = receipt["answer"].as_str().map(str::to_string);
                        if let (Some(me), Some(rid)) = (&sender, receipt["reply_id"].as_str()) {
                            withdraw(&home, me, rid);
                        }
                        break;
                    }
                }
                None => state = live_state(&root, &session).to_string(),
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    let mut out = serde_json::json!({ "session": session, "id": id, "state": state });
    if let Some(a) = answer {
        out["answer"] = serde_json::json!(a);
    }
    println!("{out}");
    Ok(())
}
