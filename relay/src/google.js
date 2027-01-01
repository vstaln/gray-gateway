// Hands an alert to Firebase Cloud Messaging, which rings the phone.

import { Buffer } from "node:buffer";

export class PhoneGone extends Error {}
export class NotSetUp extends Error {}
export class TryLater extends Error {}

const TOKENS = "https://oauth2.googleapis.com/token";
const SCOPE = "https://www.googleapis.com/auth/firebase.messaging";

/** Google drops an alert that it couldn't deliver for this long. */
const KEEP = "86400s";

export async function push(env, send, address, data, { dry = false } = {}) {
  const account = serviceAccount(env);
  const url = `https://fcm.googleapis.com/v1/projects/${account.project_id}/messages:send`;
  const message = { fid: address, data, android: { priority: "HIGH", ttl: KEEP } };
  const ask = async () =>
    reach(send, url, {
      method: "POST",
      headers: {
        authorization: `Bearer ${await accessToken(account, send)}`,
        "content-type": "application/json",
      },
      body: JSON.stringify(dry ? { validate_only: true, message } : { message }),
    });
  let answer = await ask();
  if (answer.status === 401) {
    // Google can end a token early.
    saved = null;
    answer = await ask();
  }
  if (answer.ok) return;
  const error = (await answer.json().catch(() => null))?.error;
  const code = error?.details?.find((d) => d.errorCode)?.errorCode ?? error?.status;
  if (code === "UNREGISTERED" || code === "SENDER_ID_MISMATCH") throw new PhoneGone();
  // Only the address differs between messages. But a mistake here would look
  // the same, and must not disconnect every phone, so only a new address is
  // turned away for it.
  if (dry && answer.status === 400) throw new PhoneGone();
  console.error(`Google answered ${answer.status} ${code ?? ""}`.trim());
  throw new TryLater();
}

// One token serves everybody for an hour. It lives in memory only, and each
// copy of the Worker gets its own.
let saved = null;

async function accessToken(account, send) {
  const now = Math.floor(Date.now() / 1000);
  if (saved?.key === account.private_key && saved.until > now) return saved.token;
  const answer = await reach(send, TOKENS, {
    method: "POST",
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion: await assertion(account, now),
    }),
  });
  if (answer.status >= 500) throw new TryLater();
  const { access_token: token, expires_in: lasts } = await answer.json().catch(() => ({}));
  if (!answer.ok || !token) throw new NotSetUp(`Google refused FIREBASE_KEY (${answer.status})`);
  saved = { key: account.private_key, token, until: now + (lasts ?? 3600) - 300 };
  return token;
}

async function assertion(account, now) {
  const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const text = [
    part({ alg: "RS256", typ: "JWT" }),
    part({ iss: account.client_email, scope: SCOPE, aud: TOKENS, iat: now, exp: now + 3600 }),
  ].join(".");
  const der = Buffer.from(account.private_key.replace(/-----[A-Z ]+-----|\s/g, ""), "base64");
  const kind = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
  let key;
  try {
    key = await crypto.subtle.importKey("pkcs8", der, kind, false, ["sign"]);
  } catch {
    throw new NotSetUp("the private key in FIREBASE_KEY is not readable");
  }
  const signature = await crypto.subtle.sign(kind.name, key, new TextEncoder().encode(text));
  return `${text}.${Buffer.from(signature).toString("base64url")}`;
}

function serviceAccount(env) {
  let account;
  try {
    account = JSON.parse(env.FIREBASE_KEY);
  } catch {
    // Said below, without the error: it can quote the key.
  }
  const { project_id: project, client_email: email, private_key: key } = account ?? {};
  if (!/^[a-z0-9-]+$/.test(project ?? "") || !email || !key) {
    throw new NotSetUp("FIREBASE_KEY must be a service account's JSON");
  }
  return account;
}

async function reach(send, url, init) {
  try {
    return await send(url, { ...init, signal: AbortSignal.timeout(10_000) });
  } catch {
    throw new TryLater();
  }
}
