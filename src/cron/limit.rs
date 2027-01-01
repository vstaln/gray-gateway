//! How many scheduled runs a chat may start in a day. Every run is a model
//! turn, and nobody is watching it. A chat a plugin keeps
//! (`sessions/<id>.standing`) has a limit unless somebody took it away, and
//! any other chat has one once it is set.

use std::path::{Path, PathBuf};

use chrono::TimeZone as _;

pub const PER_DAY: u32 = 24;

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Saved {
    /// `None` is never asked for, and 0 is no limit.
    per_day: Option<u32>,
    day: String,
    runs: u32,
    stopped: bool,
}

/// What `gray cron limit` prints. `per_day` is null for a chat without one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Limit {
    pub per_day: Option<u32>,
    pub runs: u32,
    pub stopped: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    Free,
    Counted { run: u32, of: u32 },
    Stopped { of: u32 },
}

fn day(now: i64) -> String {
    chrono::DateTime::from_timestamp(now, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string()
}

/// The first moment of the next day here.
pub fn tomorrow(now: i64) -> i64 {
    let here = chrono::DateTime::from_timestamp(now, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local);
    here.date_naive()
        .succ_opt()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|t| chrono::Local.from_local_datetime(&t).earliest())
        .map_or(now + 86_400, |t| t.timestamp())
}

fn path(home: &Path, session: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        crate::vendor::valid_session_id(session),
        "unsafe session id {session:?}"
    );
    Ok(home
        .join("cron")
        .join("limits")
        .join(format!("{session}.json")))
}

fn load(path: &Path, now: i64) -> anyhow::Result<Saved> {
    let mut saved: Saved = match std::fs::read(path) {
        Ok(raw) => serde_json::from_slice(&raw)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
        Err(e) => return Err(e.into()),
    };
    let today = day(now);
    if saved.day != today {
        (saved.day, saved.runs, saved.stopped) = (today, 0, false);
    }
    Ok(saved)
}

fn per_day(home: &Path, session: &str, saved: &Saved) -> Option<u32> {
    let kept = || {
        home.join("sessions")
            .join(format!("{session}.standing"))
            .is_file()
    };
    match saved.per_day {
        Some(0) => None,
        None => kept().then_some(PER_DAY),
        some => some,
    }
}

fn shown(home: &Path, session: &str, saved: &Saved) -> Limit {
    let per_day = per_day(home, session, saved);
    Limit {
        per_day,
        runs: saved.runs,
        stopped: saved.stopped && per_day.is_some_and(|most| saved.runs >= most),
    }
}

pub fn read(home: &Path, session: &str, now: i64) -> anyhow::Result<Limit> {
    Ok(shown(home, session, &load(&path(home, session)?, now)?))
}

/// Sets the limit, where 0 takes it away. What ran today still counts.
pub fn set(home: &Path, session: &str, most: u32, now: i64) -> anyhow::Result<Limit> {
    let path = path(home, session)?;
    super::store::with_jobs_lock(&path.with_extension("lock"), || {
        let mut saved = load(&path, now)?;
        saved.per_day = Some(most);
        super::store::atomic_write_json(&path, &saved)?;
        Ok(shown(home, session, &saved))
    })
}

/// Asks for one more run today, and counts it when there is room.
pub fn take(home: &Path, session: &str, now: i64) -> anyhow::Result<Turn> {
    let path = path(home, session)?;
    super::store::with_jobs_lock(&path.with_extension("lock"), || {
        let mut saved = load(&path, now)?;
        let Some(of) = per_day(home, session, &saved) else {
            return Ok(Turn::Free);
        };
        let turn = if saved.runs < of {
            saved.runs += 1;
            Turn::Counted {
                run: saved.runs,
                of,
            }
        } else {
            saved.stopped = true;
            Turn::Stopped { of }
        };
        super::store::atomic_write_json(&path, &saved)?;
        Ok(turn)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_chat_has_a_limit_until_it_is_taken_away() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let now = crate::cron::now_secs();
        assert_eq!(take(home, "plain", now).unwrap(), Turn::Free);
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        std::fs::write(home.join("sessions/bot.standing"), "{}").unwrap();
        assert_eq!(read(home, "bot", now).unwrap().per_day, Some(PER_DAY));
        for run in 1..=PER_DAY {
            let counted = Turn::Counted { run, of: PER_DAY };
            assert_eq!(take(home, "bot", now).unwrap(), counted);
        }
        let stopped = Turn::Stopped { of: PER_DAY };
        assert_eq!(take(home, "bot", now).unwrap(), stopped);
        let next = tomorrow(now);
        assert_eq!(read(home, "bot", next).unwrap().runs, 0);
        assert!(matches!(
            take(home, "bot", next).unwrap(),
            Turn::Counted { run: 1, .. }
        ));
        set(home, "bot", 0, next).unwrap();
        assert_eq!(take(home, "bot", next).unwrap(), Turn::Free);
        assert!(read(home, "../bot", now).is_err());
    }
}
