# Gray's alert relay

Passes sealed alerts from people's computers on to their phones. It is a small
Cloudflare Worker with no dependencies. Android only for now.

It can't open an alert: only the phone and the computer hold the key. It keeps
no phones and no alerts, and logs no alert, pass or address. Cloudflare and
Google still see when an alert passes through.

## What it answers

`POST /v1/passes` with `{"v": 1, "platform": "android", "address": "..."}`
gives the phone `{"pass": "..."}`. The address is the phone's Firebase
installation id. The pass is that address, sealed with the relay's own key, so
there is nothing to store and the computer can't read it. Google checks the
address first, without ringing the phone.

`POST /v1/alerts` takes what the gateway sends, described under "Phone alerts"
in the [gateway's README](../README.md). It answers 202 when Google took the
alert, 401 for a pass it didn't make, 410 when the phone is gone, 429 over the
limit, and 503 when it should be tried again.

The phone gets a data message with `v`, `phone`, `alert` and `sealed`, all as
text. If it can't open one, it shows "Gray needs you". An alert can arrive
twice, so the phone drops an `alert` id that it has already shown.

To cancel a stolen pass, the phone deletes its Firebase installation and joins
again. The relay can cancel all passes at once with a new `RELAY_KEY`.

## Setting it up

This needs a Cloudflare account and a Firebase project.

1. In Firebase, open Project settings, then Service accounts, and make a new
   private key. Better still, make a service account in Google Cloud that holds
   only the role "Firebase Cloud Messaging API Admin".
2. In this folder:

   ```
   npx wrangler login
   npx wrangler deploy
   openssl rand -base64 32 | npx wrangler secret put RELAY_KEY
   npx wrangler secret put FIREBASE_KEY < the-key-file.json
   ```

3. Delete the key file. Keep a copy of neither key in this repository.

To change `RELAY_KEY`, put the old one in `RELAY_KEY_OLD` until the phones have
new passes.

## Tests

```
npm test
node test/gateway.js ../target/debug/gray-gateway
```

The second runs the real gateway through the relay to a stand-in for Google.
Neither needs an account or installs anything.
