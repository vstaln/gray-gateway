//! Every chat the daemon keeps going while no window has it open: General, and
//! the standing chats plugins set up with `gray sessions keep`.
//!
//! Gray marks a standing chat with `sessions/<id>.standing`, a JSON object with
//! what its background turns should use. General needs no such file, and uses
//! one when it has it.

use std::path::Path;

use super::general;

const PREFIX: &str = "standing:";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Chat {
    pub id: String,
    pub general: bool,
    pub paused: bool,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Chat {
    fn read(home: &Path, id: &str, general: bool) -> Self {
        let set: serde_json::Value = std::fs::read(sidecar(home, id, "standing"))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        let text = |key: &str| {
            let value = set[key].as_str()?.trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        Self {
            id: id.to_string(),
            general,
            paused: set["paused"].as_bool().unwrap_or(false),
            provider: text("provider"),
            model: text("model"),
            effort: text("effort"),
        }
    }

    pub fn key(&self) -> String {
        if self.general {
            general::KEY.to_string()
        } else {
            format!("{PREFIX}{}", self.id)
        }
    }

    /// The chat's title, unless it is General or has none.
    pub fn name(&self, home: &Path) -> Option<String> {
        let title = std::fs::read_to_string(sidecar(home, &self.id, "title")).ok()?;
        let title = title.trim();
        (!self.general && !title.is_empty()).then(|| title.to_string())
    }
}

fn sidecar(home: &Path, id: &str, ext: &str) -> std::path::PathBuf {
    home.join("sessions").join(format!("{id}.{ext}"))
}

/// Whether turns under this key belong to a chat kept here.
pub fn owns(key: &str) -> bool {
    key == general::KEY || key.starts_with(PREFIX)
}

/// The chat behind a key. It is still found after a plugin let go of it, so
/// work that was cut short is not lost, but not once its history is gone.
pub fn find(home: &Path, key: &str) -> Option<Chat> {
    let id = match key.strip_prefix(PREFIX) {
        Some(id) => id.to_string(),
        None if key == general::KEY => general::session(home)?,
        None => return None,
    };
    let kept = crate::vendor::valid_session_id(&id) && sidecar(home, &id, "jsonl").is_file();
    kept.then(|| Chat::read(home, &id, key == general::KEY))
}

/// General first, then the rest in a steady order.
pub fn chats(home: &Path) -> Vec<Chat> {
    let main = general::session(home);
    let mut ids: Vec<String> = std::fs::read_dir(home.join("sessions"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            Some(
                e.file_name()
                    .to_str()?
                    .strip_suffix(".standing")?
                    .to_string(),
            )
        })
        .filter(|id| main.as_ref() != Some(id))
        .collect();
    ids.sort();
    let rest = ids
        .iter()
        .filter_map(|id| find(home, &format!("{PREFIX}{id}")));
    let main = main.iter().map(|id| Chat::read(home, id, true));
    main.chain(rest).collect()
}
