import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { test } from "node:test";
import { handle } from "../src/index.js";
import { ADDRESS, google } from "./google.js";

const ALERT = {
  v: 1,
  phone: "0123456789abcdef",
  alert: "0123456789abcdef0123456789abcdef",
  sealed: randomBytes(2076).toString("base64"),
};

const logged = [];
console.error = (...words) => logged.push(words.join(" "));

function relay() {
  const g = google();
  const post = (path, body, pass) =>
    handle(
      new Request(`https://relay.example${path}`, {
        method: "POST",
        headers: pass ? { authorization: `Bearer ${pass}` } : {},
        body: typeof body === "string" ? body : JSON.stringify(body),
      }),
      g.env,
      g.send,
    );
  const join = async () => {
    const answer = await post("/v1/passes", { v: 1, platform: "android", address: ADDRESS });
    assert.equal(answer.status, 200);
    return (await answer.json()).pass;
  };
  return { ...g, post, join };
}

test("an alert goes from a pass to the phone, still sealed", async () => {
  const r = relay();
  const pass = await r.join();
  assert.equal(r.state.dry.length, 1);
  assert.equal(r.state.messages.length, 0, "joining rings nothing");
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 202);
  const [message] = r.state.messages;
  assert.equal(message.fid, ADDRESS);
  assert.equal(message.android.priority, "HIGH");
  assert.deepEqual(message.data, { ...ALERT, v: "1" });
  assert.ok(JSON.stringify(message.data).length < 4096);
  assert.equal(message.notification, undefined, "Google gets no readable text");
  assert.equal(r.state.signIns, 1, "one sign-in serves both");
});

test("a pass hides the address and can't be changed", async () => {
  const r = relay();
  const pass = await r.join();
  assert.match(pass, /^[\x21-\x7e]{1,2048}$/, "the gateway takes it");
  assert.ok(!Buffer.from(pass.slice(3), "base64url").includes(ADDRESS));
  const changed = pass.slice(0, 30) + (pass[30] === "A" ? "B" : "A") + pass.slice(31);
  const other = await relay().join();
  for (const bad of [changed, other, "g1.", "x", "g1.AAAA", undefined]) {
    assert.equal((await r.post("/v1/alerts", ALERT, bad)).status, 401, bad);
  }
  assert.equal(r.state.messages.length, 0);
});

test("passes outlive a change of the relay's key only while the old one is kept", async () => {
  const r = relay();
  const pass = await r.join();
  r.env.RELAY_KEY_OLD = r.env.RELAY_KEY;
  r.env.RELAY_KEY = randomBytes(32).toString("base64");
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 202);
  delete r.env.RELAY_KEY_OLD;
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 401);
});

test("the gateway learns when to forget a phone and when to try again", async () => {
  const r = relay();
  const pass = await r.join();
  const cases = [
    [[404, "UNREGISTERED"], 410],
    [[403, "SENDER_ID_MISMATCH"], 410],
    [[404, "NOT_FOUND"], 503],
    [[403, "PERMISSION_DENIED"], 503],
    [[400, "INVALID_ARGUMENT"], 503],
    [[429, "QUOTA_EXCEEDED"], 503],
    [[503, "UNAVAILABLE"], 503],
    [new Error("no network"), 503],
  ];
  for (const [answer, status] of cases) {
    r.state.answers.push(answer);
    assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, status, String(answer));
  }
});

test("a sign-in that Google ended early is renewed once", async () => {
  const r = relay();
  const pass = await r.join();
  r.state.token = "ended";
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 202);
  assert.equal(r.state.signIns, 2);
  r.state.answers.push([401, "UNAUTHENTICATED"], [401, "UNAUTHENTICATED"]);
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 503);
});

test("made-up addresses and malformed alerts are turned away", async () => {
  const r = relay();
  const join = (address, platform = "android") =>
    r.post("/v1/passes", { v: 1, platform, address }).then((a) => a.status);
  assert.equal(await join("made-up-address"), 400);
  assert.equal(await join("a b"), 400);
  assert.equal(await join(undefined), 400);
  assert.equal(await join(ADDRESS, "pager"), 400);

  const pass = await r.join();
  const bad = [
    { ...ALERT, v: 2 },
    { ...ALERT, phone: "../x" },
    { ...ALERT, alert: 1 },
    { ...ALERT, sealed: "plain words" },
    {},
    "not json",
    "null",
  ];
  for (const body of bad) {
    assert.equal((await r.post("/v1/alerts", body, pass)).status, 400, JSON.stringify(body));
  }
  assert.equal((await r.post("/v1/alerts", "x".repeat(5000), pass)).status, 413);
  assert.equal(r.state.messages.length, 0);
});

test("the limits count phones and internet addresses", async () => {
  const r = relay();
  const keys = [];
  const limit = (name, success) => ({
    limit: async ({ key }) => (keys.push([name, key]), { success }),
  });
  r.env.NEW_PASSES = limit("new", true);
  r.env.ALERTS = limit("alert", false);
  const pass = await r.join();
  assert.equal((await r.post("/v1/alerts", ALERT, pass)).status, 429);
  assert.deepEqual(keys, [["new", "unknown"], ["alert", ADDRESS]]);
  r.env.NEW_PASSES = limit("new", false);
  assert.equal((await r.post("/v1/passes", {})).status, 429);
});

test("other requests get nothing", async () => {
  const r = relay();
  const get = (path) => handle(new Request(`https://relay.example${path}`), r.env, r.send);
  assert.equal((await get("/")).status, 404);
  assert.equal((await get("/constructor")).status, 404);
  assert.equal((await get("/v1/alerts")).status, 405);
});

test("a relay without its keys says so, and no log holds a secret", async () => {
  const r = relay();
  const pass = await r.join();
  const { FIREBASE_KEY, RELAY_KEY } = r.env;
  const account = JSON.parse(FIREBASE_KEY);
  const join = () => r.post("/v1/passes", { v: 1, platform: "android", address: ADDRESS });
  for (const key of [undefined, "{}", "secret words", JSON.stringify({ ...account, private_key: "secret" })]) {
    r.env.FIREBASE_KEY = key;
    assert.equal((await join()).status, 503);
  }
  r.env.FIREBASE_KEY = FIREBASE_KEY;
  r.env.RELAY_KEY = "short";
  assert.equal((await join()).status, 503);

  const log = logged.join("\n");
  assert.match(log, /FIREBASE_KEY/);
  for (const secret of ["secret", ADDRESS, pass, RELAY_KEY, ALERT.sealed, account.private_key]) {
    assert.ok(!log.includes(secret), secret);
  }
});
