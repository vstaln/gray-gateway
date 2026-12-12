use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Fault {
    IdentityCheck,
    PollTimeout,
    AccessDenied,
    RateLimited,
    PollFailed,
    GatewayError,
    GatewayClosed,
}

#[derive(Serialize, Deserialize)]
struct Failure {
    at: i64,
    kind: Fault,
}

#[derive(Default)]
pub(crate) struct FaultLog(Option<Failure>);

impl FaultLog {
    pub(crate) fn record(&mut self, dir: &Path, kind: Fault) {
        let at = crate::cron::now_secs();
        if self
            .0
            .as_ref()
            .is_some_and(|last| last.kind == kind && (0..30).contains(&at.saturating_sub(last.at)))
        {
            return;
        }
        let failure = Failure { at, kind };
        let _ = super::common::config::atomic_json(
            &dir.join("transport-error.json"),
            &serde_json::json!(&failure),
        );
        self.0 = Some(failure);
    }
}

#[derive(Serialize)]
pub(crate) struct Row {
    channel: &'static str,
    config: &'static str,
    daemon_pid_alive: Option<bool>,
    last_connected_at: Option<i64>,
    last_error: Option<Failure>,
}

impl Row {
    pub(crate) fn render(&self, now: i64) -> String {
        let mut line = format!("  {}: {}", self.channel, self.config);
        match self.daemon_pid_alive {
            Some(true) => line.push_str(", live PID"),
            Some(false) => line.push_str(", stale PID"),
            None => {}
        }
        if let Some(at) = self.last_connected_at {
            let age = crate::cron_status::ago_short(now.saturating_sub(at));
            line.push_str(&format!(", last handshake {age} ago"));
        }
        if let Some(error) = &self.last_error {
            let age = crate::cron_status::ago_short(now.saturating_sub(error.at));
            line.push_str(&format!(", last error {:?} {age} ago", error.kind));
        }
        line
    }
}

fn marker(path: &Path) -> Option<Value> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    serde_json::from_reader(std::fs::File::open(path).ok()?.take(4096)).ok()
}

pub(crate) fn snapshot(home: &Path, now: i64) -> Vec<Row> {
    let parts = crate::parts::Parts::load("gateway", super::PARTS);
    let mut rows = Vec::new();
    for part in super::PARTS {
        let name = part.name;
        if !parts.on(name) || !super::is_part(name) {
            continue;
        }
        let bridge = super::common::service_migrate::names(name).is_some();
        let path = if bridge {
            super::config_path(name)
        } else {
            home.join(name).join("config.json")
        };
        let config = match path.metadata() {
            Ok(m) if m.is_file() && m.len() > 0 => "config file present",
            Ok(_) => "empty or invalid config file",
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match name {
                "webchat" => "default or environment settings",
                _ if bridge => "no default config file",
                _ => "no config file (env possible)",
            },
            Err(_) => "config file inaccessible",
        };
        let mut row = Row {
            channel: name,
            config,
            daemon_pid_alive: None,
            last_connected_at: None,
            last_error: None,
        };
        if let Some(dir) = path.parent().filter(|_| bridge) {
            row.daemon_pid_alive = marker(&dir.join("daemon.json"))
                .and_then(|m| m["pid"].as_u64())
                .and_then(|pid| u32::try_from(pid).ok())
                .map(crate::gateway::pid::pid_alive);
            if matches!(name, "telegram" | "discord") {
                row.last_connected_at = marker(&dir.join("state.json"))
                    .and_then(|m| m["connected_at"].as_f64())
                    .map(|at| at as i64)
                    .filter(|at| (1..=now).contains(at));
                row.last_error = marker(&dir.join("transport-error.json"))
                    .and_then(|m| serde_json::from_value::<Failure>(m).ok())
                    .filter(|failure| (1..=now).contains(&failure.at));
            }
        }
        rows.push(row);
    }
    rows
}
