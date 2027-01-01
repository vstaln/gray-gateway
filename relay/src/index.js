// Passes sealed alerts from people's computers on to their phones. It can't
// open an alert, keeps nothing and logs no alert, pass or address.
// ../README.md has the setup, and "Phone alerts" in the gateway's README has
// what the gateway sends.

import { PhoneGone, NotSetUp, TryLater, push } from "./google.js";
import { makePass, readPass } from "./pass.js";

const MAX_BODY = 4096;

export default {
  fetch: (request, env) => handle(request, env, (...args) => fetch(...args)),
};

/** `send` is how it reaches Google, so that a test can stand in for it. */
export async function handle(request, env, send) {
  const { pathname } = new URL(request.url);
  const route = { "/v1/passes": newPass, "/v1/alerts": alert }[pathname];
  if (!route) return say(404, "not found");
  if (request.method !== "POST") return say(405, "use POST", { allow: "POST" });
  try {
    return await route(request, env, send);
  } catch (e) {
    if (e instanceof Refused) return say(e.status, e.message);
    if (e instanceof PhoneGone) return say(410, "this phone no longer takes alerts");
    if (e instanceof TryLater) return say(503, "try again later");
    if (e instanceof NotSetUp) {
      console.error(e.message);
      return say(503, "the relay is not set up");
    }
    // The error itself could quote what it was given.
    console.error(`unexpected ${e?.name} at ${pathname}`);
    return say(500, "something went wrong");
  }
}

class Refused extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

/** A phone trades its push address for a pass that only the relay can read. */
async function newPass(request, env, send) {
  await allow(env.NEW_PASSES, request.headers.get("cf-connecting-ip") ?? "unknown");
  const { v, platform, address } = await body(request);
  if (v !== 1 || platform !== "android") throw new Refused(400, "unknown kind of phone");
  if (typeof address !== "string" || !/^[\w:-]{8,512}$/.test(address)) {
    throw new Refused(400, "that is not a push address");
  }
  // A dry run, so that nobody collects passes for made-up addresses.
  try {
    await push(env, send, address, { v: "1" }, { dry: true });
  } catch (e) {
    if (e instanceof PhoneGone) throw new Refused(400, "that is not a push address");
    throw e;
  }
  return Response.json({ pass: await makePass(env, { platform, address }) }, { headers: PLAIN });
}

async function alert(request, env, send) {
  const pass = /^Bearer (\S+)$/i.exec(request.headers.get("authorization") ?? "")?.[1];
  const phone = pass && (await readPass(env, pass));
  if (!phone) throw new Refused(401, "that pass is not valid");
  // By address, so that a second pass for the same phone doesn't double it.
  await allow(env.ALERTS, phone.address);
  const { v, phone: id, alert, sealed } = await body(request);
  const fits =
    v === 1 &&
    is(id, /^[0-9a-f]{16}$/) &&
    is(alert, /^[0-9a-f]{32}$/) &&
    is(sealed, /^[A-Za-z0-9+/]{40,3000}={0,2}$/);
  if (!fits) throw new Refused(400, "that is not an alert");
  await push(env, send, phone.address, { v: "1", phone: id, alert, sealed });
  return say(202, "sent");
}

const is = (value, shape) => typeof value === "string" && shape.test(value);

async function allow(limit, key) {
  // Cloudflare counts this; without the binding, as in a local run, nothing does.
  if (limit && !(await limit.limit({ key })).success) throw new Refused(429, "too many");
}

/** Reads no further than an alert can be long. */
async function body(request) {
  const parts = [];
  let size = 0;
  for await (const part of request.body ?? []) {
    size += part.length;
    if (size > MAX_BODY) throw new Refused(413, "too long");
    parts.push(part);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const part of parts) {
    all.set(part, at);
    at += part.length;
  }
  try {
    const value = JSON.parse(new TextDecoder().decode(all));
    if (value && typeof value === "object") return value;
  } catch {
    // Said below.
  }
  throw new Refused(400, "expected JSON");
}

const PLAIN = { "cache-control": "no-store" };

const say = (status, message, headers) =>
  Response.json({ message }, { status, headers: { ...PLAIN, ...headers } });
