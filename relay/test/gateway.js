// The whole way in one run: the real gateway seals an alert, the real relay
// passes it on, and the phone's side opens what Google was given. Only Google
// is a stand-in. Run it as: node test/gateway.js path/to/gray-gateway

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createDecipheriv, randomBytes } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { handle } from "../src/index.js";
import { ADDRESS, google } from "./google.js";

const gateway = resolve(process.argv[2]);
const home = mkdtempSync(join(tmpdir(), "gray-relay-"));
const { env, send, state } = google();

const server = createServer(async (req, res) => {
  const parts = [];
  for await (const part of req) parts.push(part);
  const request = new Request(`http://localhost${req.url}`, {
    method: req.method,
    headers: req.headers,
    body: req.method === "POST" ? Buffer.concat(parts) : undefined,
  });
  const answer = await handle(request, env, send);
  res.writeHead(answer.status, Object.fromEntries(answer.headers));
  res.end(await answer.text());
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const relay = `http://127.0.0.1:${server.address().port}`;

const gray = (args, input = "") =>
  new Promise((done, fail) => {
    const child = spawn(gateway, ["phone", ...args], {
      env: { ...process.env, GRAY_HOME: home },
      stdio: ["pipe", "pipe", "inherit"],
    });
    let out = "";
    child.stdout.on("data", (text) => (out += text));
    child.on("error", fail);
    child.on("close", (code) => done({ code, out }));
    child.stdin.end(input);
  });

try {
  const asked = await fetch(`${relay}/v1/passes`, {
    method: "POST",
    body: JSON.stringify({ v: 1, platform: "android", address: ADDRESS }),
  });
  const { pass } = await asked.json();
  const key = randomBytes(32);
  const details = { name: "Pixel", relay, pass, key: key.toString("base64") };
  assert.equal((await gray(["add"], JSON.stringify(details))).code, 0);

  const sent = await gray(["test"]);
  assert.equal(sent.code, 0, sent.out);
  assert.equal(state.messages.length, 1);
  const { phone, alert, sealed } = state.messages[0].data;
  const bytes = Buffer.from(sealed, "base64");
  const opener = createDecipheriv("aes-256-gcm", key, bytes.subarray(0, 12));
  opener.setAAD(Buffer.from(`gray-alert-1:${phone}:${alert}`));
  opener.setAuthTag(bytes.subarray(-16));
  const text = Buffer.concat([opener.update(bytes.subarray(12, -16)), opener.final()]);
  const shown = JSON.parse(text);
  assert.equal(shown.title, "Gray");
  assert.equal(shown.body, "Alerts work on this phone.");
  console.log("the phone shows:", shown.title, "/", shown.body);

  state.answers.push([404, "UNREGISTERED"]);
  assert.equal((await gray(["test"])).code, 1);
  assert.match((await gray(["list"])).out, /no phones connected/);
  console.log("a phone that dropped the app is disconnected");
} finally {
  server.close();
  rmSync(home, { recursive: true });
}
