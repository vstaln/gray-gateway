use super::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

/// A stand-in relay: answers each request with the next status and keeps
/// what it was sent.
struct Relay {
    url: String,
    got: std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
}

impl Relay {
    async fn start(answers: &'static [u16]) -> Self {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = got.clone();
        tokio::spawn(async move {
            for code in answers {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut raw = Vec::new();
                let (head, body) = loop {
                    let mut part = [0; 4096];
                    let n = socket.read(&mut part).await.unwrap();
                    assert!(n > 0, "the request ended early");
                    raw.extend_from_slice(&part[..n]);
                    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8(raw[..end].to_vec()).unwrap();
                    let length: usize = head
                        .lines()
                        .filter_map(|l| l.split_once(':'))
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                        .map(|(_, v)| v.trim().parse().unwrap())
                        .unwrap();
                    if raw.len() >= end + 4 + length {
                        break (head, raw[end + 4..].to_vec());
                    }
                };
                let body = serde_json::from_slice(&body).unwrap();
                seen.lock().unwrap().push((head, body));
                let answer =
                    format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Self { url, got }
    }

    fn got(&self) -> Vec<(String, serde_json::Value)> {
        self.got.lock().unwrap().clone()
    }
}

fn details(relay: &str) -> String {
    serde_json::json!({"name": "Pixel", "relay": relay, "pass": "pass-1", "key": KEY}).to_string()
}

/// What the phone does with an alert.
fn open(phone: &Phone, alert: &str, sealed: &str) -> Option<serde_json::Value> {
    let bytes = B64.decode(sealed).unwrap();
    let (nonce, rest) = bytes.split_at(NONCE_LEN);
    let mut rest = rest.to_vec();
    let text = cipher(phone)
        .unwrap()
        .open_in_place(
            Nonce::try_assume_unique_for_key(nonce).unwrap(),
            Aad::from(bound(&phone.id, alert)),
            &mut rest,
        )
        .ok()?;
    Some(serde_json::from_slice(text).unwrap())
}

fn open_body(phone: &Phone, body: &serde_json::Value) -> serde_json::Value {
    open(
        phone,
        body["alert"].as_str().unwrap(),
        body["sealed"].as_str().unwrap(),
    )
    .expect("the phone opens it")
}

#[tokio::test]
async fn a_sealed_alert_reaches_the_phone_and_only_the_phone_reads_it() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::gateway::state_dir(home.path());
    let relay = Relay::start(&[202]).await;
    let phone = add(&dir, &details(&relay.url)).unwrap();

    // A wake with no chat to answer in: the inbox keeps the whole reply, and
    // the phone hears about it.
    crate::gateway::deliver::decide(
        &dir,
        &Default::default(),
        "main",
        Kind::Trigger,
        None,
        None,
        "## Build\n\nThe **nightly** build is red.\n```\nerror: a lot of output\n```",
    );
    let now = crate::cron::now_secs();
    flush(&client().unwrap(), home.path(), now).await;

    let got = relay.got();
    assert_eq!(got.len(), 1);
    let (head, body) = &got[0];
    assert!(head.starts_with("POST /v1/alerts HTTP/1.1"), "{head}");
    assert!(head.contains("Bearer pass-1"), "{head}");
    assert_eq!(body["phone"], phone.id);
    let raw = body.to_string();
    assert!(raw.len() < 4096, "{}", raw.len());
    assert!(!raw.contains("nightly") && !raw.contains(KEY));

    let alert = open_body(&phone, body);
    assert_eq!(alert["title"], "Gray");
    assert_eq!(alert["body"], "Build The nightly build is red.");
    assert_eq!(alert["chat"], "main");

    let mut other = phone.clone();
    other.key = B64.encode([7; 32]);
    let id = body["alert"].as_str().unwrap();
    let sealed = body["sealed"].as_str().unwrap();
    assert!(open(&other, id, sealed).is_none(), "another key");
    assert!(open(&phone, "swapped", sealed).is_none(), "another alert");

    assert!(outbox::pull(&dir, PLATFORM, now + 9999, 10).is_empty());
    let inbox = outbox::pull(&dir, outbox::LOCAL, now, 10);
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].text.contains("a lot of output"));
}

/// Made with Node's own AES-256-GCM, so the format doesn't rest on one
/// library agreeing with itself.
#[test]
fn sealing_matches_another_implementation() {
    let mut phone = serde_json::from_str::<Phone>(&details("https://relay.example")).unwrap();
    phone.id = "phone1".into();
    let nonce = std::array::from_fn(|i| i as u8);
    let text = r#"{"title":"Gray","body":"It works"}"#;
    let sealed =
        "AAECAwQFBgcICQoLPCCicrGJpzm3Y9D50JBaQaG06FCJWWVecRPF8nIba8EjbdLr6ujGtnYaju3GxgdFURQ=";
    assert_eq!(seal_with(&phone, "alert1", text, nonce).unwrap(), sealed);
    assert_eq!(open(&phone, "alert1", sealed).unwrap()["body"], "It works");
}

#[tokio::test]
async fn a_busy_relay_is_tried_again_with_the_same_alert() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::gateway::state_dir(home.path());
    let relay = Relay::start(&[503, 200]).await;
    add(&dir, &details(&relay.url)).unwrap();
    mirror(&dir, "main", Kind::Trigger, "hello");
    let client = client().unwrap();
    let now = crate::cron::now_secs();

    flush(&client, home.path(), now).await;
    assert!(load(&dir).unwrap()[0].problem.is_some());
    flush(&client, home.path(), now + 1).await;
    assert_eq!(relay.got().len(), 1, "it waits before trying again");
    flush(&client, home.path(), now + outbox::LEASE_SECS).await;

    let got = relay.got();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].1["alert"], got[1].1["alert"]);
    assert_ne!(got[0].1["sealed"], got[1].1["sealed"], "a fresh nonce");
    assert!(load(&dir).unwrap()[0].problem.is_none());
    assert!(outbox::pull(&dir, PLATFORM, now + 9999, 10).is_empty());
}

#[tokio::test]
async fn a_gone_phone_is_forgotten_and_a_refused_pass_is_shown() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::gateway::state_dir(home.path());
    let relay = Relay::start(&[401, 410]).await;
    add(&dir, &details(&relay.url)).unwrap();
    let client = client().unwrap();
    let now = crate::cron::now_secs();

    mirror(&dir, "main", Kind::Trigger, "one");
    flush(&client, home.path(), now).await;
    let problem = load(&dir).unwrap()[0].problem.clone().unwrap();
    assert!(problem.contains("pass"), "{problem}");
    assert!(!problem.contains("pass-1"), "{problem}");
    assert!(outbox::pull(&dir, PLATFORM, now + 9999, 10).is_empty());

    mirror(&dir, "main", Kind::Trigger, "two");
    flush(&client, home.path(), now).await;
    assert!(load(&dir).unwrap().is_empty());
}

#[tokio::test]
async fn an_alert_for_all_phones_goes_to_each() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::gateway::state_dir(home.path());
    let relay = Relay::start(&[200, 200]).await;
    add(&dir, &details(&relay.url)).unwrap();
    let mut second: serde_json::Value = serde_json::from_str(&details(&relay.url)).unwrap();
    second["key"] = B64.encode([9; 32]).into();
    add(&dir, &second.to_string()).unwrap();

    outbox::enqueue(&dir, &intent(ALL, "cron:x", Kind::Trigger, "done")).unwrap();
    let client = client().unwrap();
    let now = crate::cron::now_secs();
    flush(&client, home.path(), now).await;
    flush(&client, home.path(), now).await;
    let got = relay.got();
    assert_eq!(got.len(), 2);
    assert_ne!(got[0].1["phone"], got[1].1["phone"]);
}

#[test]
fn silent_replies_and_replies_with_a_chat_raise_no_alert() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::gateway::state_dir(home.path());
    add(&dir, &details("https://relay.example")).unwrap();
    let chat = Route {
        platform: "telegram".into(),
        chat: "1".into(),
        thread: None,
        route: None,
    };
    let settings = Default::default();
    let decide = crate::gateway::deliver::decide;
    decide(
        &dir,
        &settings,
        "main",
        Kind::Trigger,
        None,
        None,
        "[SILENT]",
    );
    decide(&dir, &settings, "main", Kind::User, Some(chat), None, "hi");
    assert!(outbox::pull(&dir, PLATFORM, crate::cron::now_secs(), 10).is_empty());
}

#[test]
fn secrets_are_removed_and_the_longest_alert_still_fits() {
    let home = tempfile::tempdir().unwrap();
    let secret = "correct-horse-battery-staple";
    std::fs::write(
        home.path().join("auth.json"),
        serde_json::json!({"x": secret}).to_string(),
    )
    .unwrap();
    let said = intent(
        "p",
        "main",
        Kind::Trigger,
        &format!("the token is {secret}"),
    );
    let alert = content(home.path(), &said, false);
    assert!(!alert.to_string().contains("horse"), "{alert}");
    assert!(alert["body"].as_str().unwrap().starts_with("the token is"));

    let hidden = content(home.path(), &said, true);
    assert_eq!(hidden["title"], "Gray");
    assert_eq!(hidden["body"], "Gray needs you");

    let phone = serde_json::from_str::<Phone>(&details("https://relay.example")).unwrap();
    let long = intent("p", &"🦀".repeat(500), Kind::Trigger, &"🦀".repeat(5000));
    let text = content(home.path(), &long, false).to_string();
    let sealed = seal(&phone, "a", &text).unwrap();
    assert!(sealed.len() < 3000, "{}", sealed.len());
    assert_eq!(sealed.len(), seal(&phone, "a", "{}").unwrap().len());
}

#[test]
fn bad_details_are_refused_without_repeating_them() {
    let dir = tempfile::tempdir().unwrap();
    let with = |k: &str, v: &str| {
        let mut d: serde_json::Value = serde_json::from_str(&details("https://r.example")).unwrap();
        d[k] = v.into();
        add(dir.path(), &d.to_string()).err().unwrap().to_string()
    };
    assert!(with("relay", "http://r.example").contains("https"));
    assert!(with("relay", "https://u:p@r.example").contains("plain"));
    assert!(with("key", "c2hvcnQ=").contains("32 bytes"));
    assert!(with("pass", "a\nb").contains("pass"));
    let e = add(dir.path(), r#"{"key": 12345678}"#).err().unwrap();
    assert!(!e.to_string().contains("12345678"));
    assert!(load(dir.path()).unwrap().is_empty());
}

#[test]
fn connecting_again_replaces_the_pass_and_removing_forgets_it() {
    let dir = tempfile::tempdir().unwrap();
    let first = add(dir.path(), &details("https://relay.example")).unwrap();
    let again = details("https://relay.example").replace("pass-1", "pass-2");
    assert_eq!(add(dir.path(), &again).unwrap().id, first.id);
    let phones = load(dir.path()).unwrap();
    assert_eq!(phones.len(), 1);
    assert_eq!(phones[0].pass, "pass-2");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(file(dir.path())).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
    assert!(remove(dir.path(), &first.id).unwrap());
    assert!(!remove(dir.path(), &first.id).unwrap());
    let left = std::fs::read_to_string(file(dir.path())).unwrap();
    assert!(!left.contains(KEY));
}
