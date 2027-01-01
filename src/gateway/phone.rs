//! Alerts to the owner's phone, sealed on this computer. A relay passes them
//! on to Google or Apple and can read neither the title nor the line: only
//! this computer and the phone hold the key. README, "Phone alerts", has the
//! wire format.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use sha2::{Digest as _, Sha256};

use super::event::Kind;
use super::outbox::{self, Intent};
use crate::cron::store::Origin as Route;

pub const PLATFORM: &str = "phone";

/// The chat of a route that means every connected phone.
pub const ALL: &str = "all";

const POLL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(20);
const TITLE_MAX: usize = 80;
const BODY_MAX: usize = 240;
const CHAT_MAX: usize = 96;

/// Every alert is padded to this before sealing, so its size says nothing
/// about what it holds. Sealed and in base64 it stays under the 4 KB that
/// Google and Apple carry.
const PADDED: usize = 2048;

#[derive(clap::Subcommand, Debug, Clone)]
pub enum PhoneCmd {
    #[command(about = "Connect a phone; the app sends its details as JSON on stdin")]
    Add,

    #[command(about = "List connected phones")]
    List,

    #[command(about = "Disconnect a phone and forget its key")]
    Remove {
        #[arg(value_name = "ID")]
        id: String,
    },

    #[command(about = "Send a test alert")]
    Test {
        #[arg(value_name = "ID", help = "One phone; omit for all of them")]
        id: Option<String>,
    },
}

/// No `Debug`: the pass and the key must not end up in a log.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Phone {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    /// The relay's https address.
    relay: String,
    /// What the relay gave the phone for its push address.
    pass: String,
    /// 32 random bytes in base64, made by the phone for this computer.
    key: String,
    /// Keeps even the title off the lock screen.
    #[serde(default)]
    hide: bool,
    #[serde(default)]
    problem: Option<String>,
}

impl Phone {
    /// The id comes from the key, so the phone can work it out too and
    /// connecting again with the same key replaces the old pass.
    fn checked(mut self) -> anyhow::Result<Self> {
        let key = self.key_bytes()?;
        self.id = Sha256::digest(key)
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        self.name = shorten(&self.name, 40);
        if self.name.is_empty() {
            self.name = "Phone".into();
        }
        self.problem = None;
        anyhow::ensure!(
            (1..=2048).contains(&self.pass.len())
                && self.pass.bytes().all(|b| b.is_ascii_graphic()),
            "the pass is missing or malformed"
        );
        self.endpoint()?;
        Ok(self)
    }

    fn key_bytes(&self) -> anyhow::Result<[u8; 32]> {
        B64.decode(&self.key)
            .ok()
            .and_then(|k| k.try_into().ok())
            .ok_or_else(|| anyhow::anyhow!("the key must be 32 bytes in base64"))
    }

    fn endpoint(&self) -> anyhow::Result<reqwest::Url> {
        let url = reqwest::Url::parse(&self.relay)
            .map_err(|e| anyhow::anyhow!("the relay address is not valid: {e}"))?;
        let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        anyhow::ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && here),
            "the relay address must start with https://"
        );
        anyhow::ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "the relay address must be a plain address"
        );
        Ok(reqwest::Url::parse(&format!(
            "{}/v1/alerts",
            url.as_str().trim_end_matches('/')
        ))?)
    }
}

fn file(dir: &Path) -> PathBuf {
    dir.join("phones.json")
}

fn load(dir: &Path) -> anyhow::Result<Vec<Phone>> {
    match std::fs::read(file(dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("{} is unreadable: {e}", file(dir).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn change<T>(dir: &Path, f: impl FnOnce(&mut Vec<Phone>) -> T) -> anyhow::Result<T> {
    let lock = file(dir).with_extension("lock");
    let Some(_lock) = crate::vendor::lock_file_at(&lock, Duration::from_secs(5))? else {
        anyhow::bail!("another process is changing the connected phones; try again");
    };
    let mut phones = load(dir)?;
    let out = f(&mut phones);
    crate::cron::store::atomic_write_json(&file(dir), &phones)?;
    Ok(out)
}

fn add(dir: &Path, json: &str) -> anyhow::Result<Phone> {
    // serde's own message can quote the input, which holds the key.
    let phone: Phone = serde_json::from_str(json)
        .map_err(|_| anyhow::anyhow!("expected JSON with relay, pass and key"))?;
    let phone = phone.checked()?;
    change(dir, |all| {
        all.retain(|p| p.id != phone.id);
        all.push(phone.clone());
    })?;
    Ok(phone)
}

fn remove(dir: &Path, id: &str) -> anyhow::Result<bool> {
    change(dir, |all| {
        let before = all.len();
        all.retain(|p| p.id != id);
        all.len() < before
    })
}

pub async fn run(cmd: PhoneCmd) -> anyhow::Result<()> {
    let home = crate::vendor::gray_home()?;
    let dir = super::state_dir(&home);
    match cmd {
        PhoneCmd::Add => {
            let mut json = String::new();
            std::io::stdin().take(16 * 1024).read_to_string(&mut json)?;
            let phone = add(&dir, &json)?;
            println!("connected {} ({})", phone.name, phone.id);
        }
        PhoneCmd::List => {
            let phones = load(&dir)?;
            if phones.is_empty() {
                println!("no phones connected");
            }
            for p in phones {
                let state = p.problem.as_deref().unwrap_or("ok");
                println!("{}  {}  {state}", p.id, p.name);
            }
        }
        PhoneCmd::Remove { id } => {
            anyhow::ensure!(remove(&dir, &id)?, "no phone with the id {id}");
            println!("disconnected {id}");
        }
        PhoneCmd::Test { id } => {
            let phones: Vec<Phone> = load(&dir)?
                .into_iter()
                .filter(|p| id.as_ref().is_none_or(|id| *id == p.id))
                .collect();
            anyhow::ensure!(!phones.is_empty(), "no phone to send to");
            let client = client()?;
            let mut failed = 0;
            for p in &phones {
                let intent = intent(&p.id, "test", Kind::Trigger, "Alerts work on this phone.");
                match deliver(&client, &home, &dir, p, &intent).await {
                    Sent::Ok => println!("the relay took the test alert for {}", p.name),
                    Sent::Gone => {
                        failed += 1;
                        println!("{} no longer takes alerts; disconnected it", p.name);
                    }
                    Sent::Refused(why) | Sent::Later(why) => {
                        failed += 1;
                        println!("{}: {why}", p.name);
                    }
                }
            }
            anyhow::ensure!(failed == 0, "{failed} of {} not sent", phones.len());
        }
    }
    Ok(())
}

fn intent(phone: &str, key: &str, kind: Kind, text: &str) -> Intent {
    let route = Route {
        platform: PLATFORM.into(),
        chat: phone.into(),
        thread: None,
        route: None,
    };
    Intent::new(key, kind, Some(route), text)
}

/// Queues an alert for every connected phone.
pub fn mirror(dir: &Path, key: &str, kind: Kind, text: &str) {
    let phones = load(dir).unwrap_or_else(|e| {
        log::warn!("gateway: {e:#}");
        Vec::new()
    });
    for p in phones {
        if let Err(e) = outbox::enqueue(dir, &intent(&p.id, key, kind, text)) {
            log::warn!("gateway: cannot queue a phone alert for {key}: {e:#}");
        }
    }
}

/// Sends queued phone alerts until the gateway stops.
pub async fn serve(home: PathBuf) {
    let client = match client() {
        Ok(c) => c,
        Err(e) => return log::warn!("gateway: phone alerts are off: {e:#}"),
    };
    loop {
        flush(&client, &home, crate::cron::now_secs()).await;
        tokio::time::sleep(POLL).await;
    }
}

fn client() -> anyhow::Result<reqwest::Client> {
    // A redirect would carry the pass to another address.
    Ok(reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// Each alert is acked once it is settled. One that should be tried again
/// stays leased, and the outbox hands it out again or gives it up.
async fn flush(client: &reqwest::Client, home: &Path, now: i64) {
    let dir = super::state_dir(home);
    for intent in outbox::pull(&dir, PLATFORM, now, 3) {
        let phones = match load(&dir) {
            Ok(p) => p,
            Err(e) => return log::warn!("gateway: {e:#}"),
        };
        let chat = intent.route.as_ref().map_or(ALL, |r| r.chat.as_str());
        let settled = if chat == ALL {
            mirror(&dir, &intent.key, intent.kind, &intent.text);
            true
        } else if let Some(phone) = phones.iter().find(|p| p.id == chat) {
            !matches!(
                deliver(client, home, &dir, phone, &intent).await,
                Sent::Later(_)
            )
        } else {
            true
        };
        if settled {
            outbox::ack(&dir, std::slice::from_ref(&intent.id));
        }
    }
}

#[derive(Debug, PartialEq)]
enum Sent {
    Ok,
    /// The phone dropped the app or its push address.
    Gone,
    Refused(String),
    Later(String),
}

async fn deliver(
    client: &reqwest::Client,
    home: &Path,
    dir: &Path,
    phone: &Phone,
    intent: &Intent,
) -> Sent {
    let sent = send(client, home, phone, intent).await;
    let problem = match &sent {
        Sent::Ok => None,
        Sent::Gone => {
            log::info!("gateway: {} no longer takes alerts", phone.name);
            if let Err(e) = remove(dir, &phone.id) {
                log::warn!("gateway: cannot disconnect {}: {e:#}", phone.name);
            }
            return sent;
        }
        Sent::Refused(why) | Sent::Later(why) => Some(why.clone()),
    };
    if problem != phone.problem {
        if let Some(why) = &problem {
            log::warn!("gateway: alert to {} not sent: {why}", phone.name);
        }
        let _ = change(dir, |all| {
            // The phone may have connected again with a new pass meanwhile.
            if let Some(p) = all
                .iter_mut()
                .find(|p| p.id == phone.id && p.pass == phone.pass)
            {
                p.problem = problem;
            }
        });
    }
    sent
}

async fn send(client: &reqwest::Client, home: &Path, phone: &Phone, intent: &Intent) -> Sent {
    let sealed = phone.endpoint().and_then(|url| {
        let text = content(home, intent, phone.hide).to_string();
        Ok((url, seal(phone, &intent.id, &text)?))
    });
    let (url, sealed) = match sealed {
        Ok(v) => v,
        Err(e) => return Sent::Refused(format!("{e:#}")),
    };
    let body = serde_json::json!({
        "v": 1, "phone": phone.id, "alert": intent.id, "sealed": sealed,
    });
    let answer = client
        .post(url)
        .bearer_auth(&phone.pass)
        .json(&body)
        .send()
        .await;
    match answer {
        Ok(r) => match r.status().as_u16() {
            200..=299 => Sent::Ok,
            410 => Sent::Gone,
            code @ (408 | 425 | 429 | 500..=599) => {
                Sent::Later(format!("the relay is busy or down ({code})"))
            }
            401 | 403 => Sent::Refused("the relay refused this phone's pass".into()),
            code => Sent::Refused(format!("the relay refused the alert ({code})")),
        },
        Err(e) => Sent::Later(format!("cannot reach the relay: {}", e.without_url())),
    }
}

/// A title, one short line, and the chat that a tap opens.
fn content(home: &Path, intent: &Intent, hide: bool) -> serde_json::Value {
    let (title, body) = if hide {
        ("Gray".to_string(), "Gray needs you".to_string())
    } else {
        // Secrets go before the cut, which could leave half of one behind.
        let clean = |text: &str| crate::cron_fire::redact_secrets(text, home);
        let line = shorten(&prose(&clean(&intent.text)), BODY_MAX);
        (
            shorten(&clean(&title(home, &intent.key)), TITLE_MAX),
            if line.is_empty() {
                "Open Gray to see it".to_string()
            } else {
                line
            },
        )
    };
    serde_json::json!({
        "title": title,
        "body": body,
        "chat": shorten(&intent.key, CHAT_MAX),
        "at": intent.created_at,
    })
}

fn title(home: &Path, key: &str) -> String {
    key.strip_prefix("cron:")
        .and_then(|id| {
            let store = crate::cron::CronStore::open(home.join("cron")).ok()?;
            Some(store.get(id).ok()??.name)
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Gray".into())
}

/// The words of a reply, without its code blocks and Markdown marks.
fn prose(text: &str) -> String {
    let mut code = false;
    let mut out = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with("```") || line.starts_with("~~~") {
            code = !code;
        } else if !code {
            out.push_str(line.trim_start_matches(['#', '>', '-', '*', ' ']));
            out.push(' ');
        }
    }
    out.replace("**", "").replace('`', "")
}

fn shorten(text: &str, max: usize) -> String {
    let line = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

fn seal(phone: &Phone, alert: &str, text: &str) -> anyhow::Result<String> {
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("no random numbers available"))?;
    anyhow::ensure!(text.len() <= PADDED, "the alert is too long");
    // JSON allows spaces at its end, so the phone has nothing to strip.
    let padding = " ".repeat(PADDED - text.len());
    seal_with(phone, alert, &format!("{text}{padding}"), nonce)
}

/// The phone and the alert are bound in, so a relay can't pass off one
/// alert as another.
fn bound(phone: &str, alert: &str) -> String {
    format!("gray-alert-1:{phone}:{alert}")
}

fn cipher(phone: &Phone) -> anyhow::Result<LessSafeKey> {
    let key = UnboundKey::new(&AES_256_GCM, &phone.key_bytes()?)
        .map_err(|_| anyhow::anyhow!("the phone's key doesn't work"))?;
    Ok(LessSafeKey::new(key))
}

fn seal_with(
    phone: &Phone,
    alert: &str,
    text: &str,
    nonce: [u8; NONCE_LEN],
) -> anyhow::Result<String> {
    let mut sealed = text.as_bytes().to_vec();
    cipher(phone)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(bound(&phone.id, alert)),
            &mut sealed,
        )
        .map_err(|_| anyhow::anyhow!("the alert could not be sealed"))?;
    Ok(B64.encode([nonce.as_slice(), sealed.as_slice()].concat()))
}

#[cfg(test)]
#[path = "phone_tests.rs"]
mod tests;
