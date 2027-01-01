// A stand-in for Google: checks what the relay sends as Google would, and
// keeps the messages it was given.

import { createVerify, generateKeyPairSync, randomBytes } from "node:crypto";

export const ADDRESS = "fake-phone-address_01:x";

export function google() {
  const { publicKey, privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const env = {
    RELAY_KEY: randomBytes(32).toString("base64"),
    FIREBASE_KEY: JSON.stringify({
      project_id: "gray-test",
      client_email: "relay@gray-test.example",
      private_key: privateKey.export({ type: "pkcs8", format: "pem" }),
    }),
  };
  const state = { messages: [], dry: [], signIns: 0, answers: [], token: "token-0" };

  const send = async (url, { body, headers }) => {
    if (url === "https://oauth2.googleapis.com/token") {
      const [head, claims, signature] = body.get("assertion").split(".");
      const good = createVerify("RSA-SHA256")
        .update(`${head}.${claims}`)
        .verify(publicKey, signature, "base64url");
      const { iss, aud, iat, exp, scope } = JSON.parse(Buffer.from(claims, "base64url"));
      const now = Date.now() / 1000;
      const right =
        good &&
        iss === "relay@gray-test.example" &&
        aud === url &&
        scope.endsWith("/firebase.messaging") &&
        Math.abs(iat - now) < 60 &&
        exp - iat <= 3600;
      if (!right) return Response.json({ error: "invalid_grant" }, { status: 400 });
      state.token = `token-${++state.signIns}`;
      return Response.json({ access_token: state.token, expires_in: 3600 });
    }
    if (url !== "https://fcm.googleapis.com/v1/projects/gray-test/messages:send") {
      throw new Error(`the relay called ${url}`);
    }
    if (headers.authorization !== `Bearer ${state.token}`) return refuse(401, "UNAUTHENTICATED");
    const next = state.answers.shift();
    if (next instanceof Error) throw next;
    if (next) return refuse(...next);
    const { message, validate_only: dry } = JSON.parse(body);
    if (message.fid !== ADDRESS) return refuse(400, "INVALID_ARGUMENT");
    (dry ? state.dry : state.messages).push(message);
    return Response.json({ name: "projects/gray-test/messages/1" });
  };
  return { env, send, state };
}

const refuse = (code, errorCode) =>
  Response.json({ error: { code, details: [{ errorCode }] } }, { status: code });
