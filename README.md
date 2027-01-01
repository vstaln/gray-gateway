# gray-gateway

The always-on gateway daemon for gray, extracted from core as a plugin.

Installs as `gateway` and provides both CLI surfaces core used to own:

```sh
gray gateway status      # daemon, socket, cron ticker, service
gray gateway run         # foreground daemon (what the service unit execs)
gray gateway install     # runit / systemd user service
gray cron list           # job table
gray cron add "in 10m" "check CI"
```

It owns `$GRAY_HOME/gateway.sock` (the control socket channel plugins talk
to), the `$GRAY_HOME/cron` job store, the outbox under `$GRAY_HOME/gateway`,
and the per-minute cron ticker. Turns run as `gray -p … --json` subprocesses.

The sidecar (NDJSON on stdio, spawned bare) exposes the `schedule` tool —
the in-agent interface to the job store — and a `/cron` command. The
daemon, the cron ticker, the schedule tool and `/cron` are always on.

## Channels and inbound sources are parts

The fifteen chat channels and the four inbound sources that used to be
separate plugins now live here as **parts**. Every part is off by default, so
a gateway install carries only the parts you ask for:

```sh
gray plugin install gateway --parts telegram,discord   # at install time
gray plugin enable gateway/telegram                    # later
gray plugin disable gateway/slack                      # turn one off again
```

Run `gray gateway setup` to choose a channel or `gray gateway setup telegram`
to open an enabled channel directly. The picker also lists installed chat
plugins. It never installs a plugin or enables a channel for you. Disabled
channels show their enable command. Channels without a wizard show the
configuration command or, for webchat, how to check the local address.

`gray gateway status` and `/gateway` show evidence for each enabled channel
at its default location. A config file does not prove valid credentials, and
a live PID does not prove connectivity. Telegram and Discord also report
the last recorded handshake and transport error category when available.
The control socket's `status` reply includes these rows in `channels`. The
report never contacts a platform, opens a credential file or prints bot IDs.

Enabling a part is what puts the channel's tools, `/commands` and hooks in
the manifest. A disabled part contributes nothing — no tools, no commands,
no hooks — and its service refuses to start:

```
$ gray gateway telegram run
the telegram channel is off, so its service will not start —
`gray plugin enable gateway/telegram` turns it on
```

| part | what it is |
| --- | --- |
| `discord` | Discord: send, rich components, voice-note transcripts |
| `telegram` | Telegram: send, files, voice-note transcripts |
| `slack` | Slack over Socket Mode |
| `signal` | Signal through signal-cli |
| `matrix` | Matrix over /sync |
| `irc` | IRC with TLS |
| `email` | Email over IMAP and SMTP |
| `ntfy` | ntfy subscribe/publish |
| `webchat` | local browser chat on 127.0.0.1 |
| `whatsapp` | WhatsApp Business Cloud API |
| `teams` | Microsoft Teams webhook |
| `twilio` | Twilio SMS |
| `gchat` | Google Chat webhook |
| `mastodon` | Mastodon post, timeline, notifications |
| `mattermost` | Mattermost REST |
| `send-message` | queue `/tell` messages for the next turn |
| `webhooks` | local HTTP webhooks that start turns |
| `file-trigger` | per-path reminders appended to write results |
| `control` | remote-control socket and `send_to_session` |

The four inbound parts run inside the gateway sidecar rather than as a
separate `inbound` process. Their state, config and socket paths are
unchanged — `$GRAY_HOME/send-message/`, `$GRAY_HOME/webhooks/`,
`$GRAY_HOME/file-trigger/`, `$GRAY_HOME/control/<sid>.sock` — and so are
their commands (`/tell`, `/webhook`, `/trigger`, `/control`) and tools
(`webhook_emit`, `send_to_session`). `/inbound` is gone; `gray gateway
manifest` lists the parts.

Tool names do not change when a channel becomes a part: `telegram_send`,
`telegram_file`, `discord_send`, `discord_send_ui`, `discord_open_modal`,
`discord_file`, `discord_ui_schema`, `slack_send`, `slack_file`,
`signal_send`, `matrix_send`, `irc_send`, `email_send`, `ntfy_send`,
`wa_send`, `wa_inbox`, `teams_send`, `twilio_send`, `twilio_inbox`,
`gchat_send`, `mastodon_post`, `mastodon_notifications`,
`mastodon_timeline`, `mastodon_search`, `mm_post`, `mm_posts`,
`mm_channels`, `mm_users`, `mm_react`, `mm_search`.

In Telegram, `/status` counts queued, running and delivering turns in the
current conversation. In group topics the counts are specific to the sender
and topic. An idle `/steer` queues its follow-up there, too. If Telegram
rejects an explicit topic, Gray does not retry the text in the main chat.

## CLI mapping

Every former plugin binary is now a subcommand, with its arguments, flags
and `--help` unchanged:

| before | now |
| --- | --- |
| `gray telegram setup` | `gray gateway telegram setup` |
| `gray discord run` | `gray gateway discord run` |
| `gray slack status` | `gray gateway slack status` |
| `gray signal doctor` | `gray gateway signal doctor` |
| `gray email install` | `gray gateway email install` |
| `gray ntfy sidecar` | `gray gateway ntfy sidecar` |
| `gray webchat` | `gray gateway webchat` |
| `gray mattermost post …` | `gray gateway mattermost post …` |

The eight big channels keep their own long-lived service under the unit
names they already use (`gray-discord-plugin.service`,
`gray-telegram-plugin.service`, `gray-slack-plugin.service`, and
`gray-signal.service`, `gray-matrix.service`, `gray-irc.service`,
`gray-email.service`, `gray-ntfy.service`), now execing
`gray-gateway <channel> run`. The gateway daemon does not absorb them.
`gray gateway <channel> install` writes the unit, and `setup`, `status`,
`stop`, `restart`, `doctor` and `uninstall` behave as they did.

An existing install needs no manual step: when the sidecar starts — once per
session — any runit `run` script or systemd user unit of a channel that
still execs the old standalone binary is repointed at
`gray-gateway <channel> run` with the rest of its arguments kept, and the
supervisor is told to re-read it (`sv restart`, or `systemctl --user
daemon-reload`). A service that is not running is only rewritten, never
started. The rewrite is idempotent.

Config and state paths are unchanged, so an existing setup keeps working:
`~/.config/gray-telegram/config.json`, `~/.config/gray-discord/`,
`~/.config/gray-slack/`, and so on, with each channel's sqlite, lock and
pid files next to its config; the smaller channels keep
`$GRAY_HOME/<channel>/config.json`.

## Phone alerts

A connected phone is told when the gateway has something to say and no chat
to say it in, and when a scheduled job's origin is the platform `phone` (its
chat is a phone's id, or `all`). Nothing is sent until a phone is connected.

```
gray gateway phone add      # the app's details as JSON on stdin
gray gateway phone list
gray gateway phone test
gray gateway phone remove ID
```

`add` reads `{"name", "relay", "pass", "key", "hide"}`: the relay's https
address, the pass it gave the phone, and 32 random bytes in base64 that the
phone made for this computer. They are kept in `gateway/phones.json`, readable
only by you. With `hide`, an alert says only "Gray needs you".

The relay is in [`relay/`](relay/README.md).

Each alert is `POST <relay>/v1/alerts` with the pass as the bearer token:

```
{"v": 1, "phone": ID, "alert": ID, "sealed": BASE64}
```

- `sealed` is a 12-byte nonce, the ciphertext and a 16-byte tag, AES-256-GCM
  under the phone's key. The bound data is `gray-alert-1:<phone>:<alert>`.
- Inside is JSON, `{"title", "body", "chat", "at"}`, padded with spaces so that
  every alert has the same size. Known secrets and code blocks are taken out.
- `phone` is the first 8 bytes of the key's SHA-256, in hex. `alert` stays the
  same when an alert is tried again, so a repeat can be dropped.
- The relay answers 2xx when it took the alert, 410 when the phone is gone (it
  is then disconnected), and 408, 425, 429 or 5xx to be tried again. Any other
  answer drops the alert, and `phone list` shows why.

## Wire

- `plugin/manifest`, `plugin/tools`, `tool/call`, `command/run`,
  `prompt/context`, `plugin/shutdown`; unknown methods get `-32601`,
  notifications are silent.
- The schedule tool creates jobs bound to the calling session (deliver:
  origin, platform `repl`), which land in `$GRAY_HOME/cron/inbox/<sid>` and
  are drained by the REPL.
- A `tool/call` for a channel tool is routed to the enabled channel that
  claims the name; a `command/run` for `/telegram` (or the `telegram`
  subcommand) is routed the same way. `prompt/context` concatenates the
  context blocks of every enabled channel that asks for the hook.
- `agent/before_start`, `tool/before` and `tool/after` are fanned out to the
  enabled inbound parts, whose `{text}` blocks are joined with blank lines;
  a part that has nothing to say contributes `{}`. `webhook_emit`,
  `send_to_session`, `/tell`, `/webhook`, `/trigger` and `/control` are
  handled by the same copy.

## Layout

```
src/main.rs          gateway CLI (daemon, cron, session, channel subcommands)
src/sidecar.rs       the one sidecar loop: gateway tools + enabled channels
src/parts.rs         parts.json loading (off unless enabled)
src/channels/mod.rs  the part table, merged manifest, tool/command routing
src/inbound/         the four inbound parts and their shared wire
src/channels/common/ code shared by every channel: busy, stt, config helpers
src/channels/<part>/ one former plugin each, internals unchanged
```

## Vendored bits

Self-contained: cron store/schedule, gateway lifecycle/pid/socket/state/
service/brain/turn, plus small helpers for `GRAY_HOME`, `config.json` flags,
the session JSONL append format, skill discovery, `gateway.pid`, and
secret redaction (from `gray-core`).
