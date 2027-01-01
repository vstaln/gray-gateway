// A pass is the phone's push address, sealed with the relay's own key. So the
// relay stores no phones, and a computer holding a pass can't read the address.

import { Buffer } from "node:buffer";
import { NotSetUp } from "./google.js";

const KIND = "g1.";
const BOUND = new TextEncoder().encode("gray-pass-1");

export async function makePass(env, phone) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const text = new TextEncoder().encode(JSON.stringify(phone));
  const key = await relayKey(env.RELAY_KEY);
  const sealed = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: BOUND }, key, text);
  return KIND + Buffer.concat([iv, new Uint8Array(sealed)]).toString("base64url");
}

/** The phone behind a pass, or null. */
export async function readPass(env, pass) {
  if (!pass.startsWith(KIND) || pass.length > 2048) return null;
  const bytes = Buffer.from(pass.slice(KIND.length), "base64url");
  if (bytes.length < 12 + 16) return null;
  // The old key keeps passes working while phones move to a new one.
  const secrets = env.RELAY_KEY_OLD ? [env.RELAY_KEY, env.RELAY_KEY_OLD] : [env.RELAY_KEY];
  for (const secret of secrets) {
    const key = await relayKey(secret);
    try {
      const text = await crypto.subtle.decrypt(
        { name: "AES-GCM", iv: bytes.subarray(0, 12), additionalData: BOUND },
        key,
        bytes.subarray(12),
      );
      return JSON.parse(new TextDecoder().decode(text));
    } catch {
      // Not made with this key.
    }
  }
  return null;
}

async function relayKey(secret) {
  const bytes = Buffer.from(secret ?? "", "base64");
  if (bytes.length !== 32) throw new NotSetUp("RELAY_KEY must be 32 bytes in base64");
  return crypto.subtle.importKey("raw", bytes, "AES-GCM", false, ["encrypt", "decrypt"]);
}
