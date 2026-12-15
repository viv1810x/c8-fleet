# Fleet relay

A small Cloudflare Worker that lets every Fleet user reach their machines from anywhere with **no setup on their side**.
You (the maintainer) deploy it once. Its address is built into the Fleet app and Fleet Agent as the default relay.

## How it works

Neither the agent nor the app opens a port. The agent keeps one WebSocket open to the relay. When an app wants a
machine, the relay tells the agent, the agent opens a second WebSocket, and the relay pipes the two together.
App and agent then run the normal encrypted handshake (Noise, keyed with the pairing key from the QR code) over that pipe.

- The machine's address on the relay is a hash of its pairing key, so it cannot be guessed without the key.
- The relay only carries ciphertext. It cannot read, change or fake anything, and it stores nothing.
- Without the pairing key a connection fails at the handshake, so knowing the relay's address gives nobody access.
- Direct connections on the home network are still tried first, and never touch the relay.

## Deploy

You need a free Cloudflare account and Node.js.

```
cd relay-worker
npx wrangler login
npx wrangler deploy
```

Wrangler prints the address, like `https://fleet-relay.<your-subdomain>.workers.dev`. Check it:
`curl https://fleet-relay.<your-subdomain>.workers.dev/health` should answer `Fleet relay is running.`

Then make it the default for all users: put the address on its own line in `fleet-proto/relay-default.txt`, using
the `wss://` form (`wss://fleet-relay.<your-subdomain>.workers.dev`), rebuild the app and agent, and publish the release.
Users on that release get remote access automatically. Use a custom domain on the Worker if you want an address that
you can move later without a new release.

Self-hosters can point their own machines at a different relay with `fleet-agent relay set <url>`.

## Cost and limits

The Worker uses a Durable Object per machine with WebSocket hibernation, so an idle machine costs almost nothing.
Active use costs: each message counts toward Workers requests (billed at 20 messages per request), and the room is
billed for the time a session is open. The free plan covers light use; many users streaming screens will need the
Workers Paid plan (about $5 a month at the time of writing, check Cloudflare's pricing page). The picture quality drops
automatically on the relay (smaller and slower than on the home network) to keep this down.

## Protocol

| Path | Who | What |
| --- | --- | --- |
| `/a/<id>` | agent | control socket; receives `{"s":"<session>"}` when an app connects. `ping` is answered with `pong`. |
| `/c/<id>` | app | opens a session; closed with code 1013 if the machine is offline |
| `/a/<id>/<session>` | agent | data socket for that session; piped to the app |

`<id>` is 32 hex characters (`BLAKE2s("fleet-relay-id-v1" + key)`, first 16 bytes), `<session>` is 16 hex characters.
`fleet-proto/examples/mock_relay.rs` is a local stand-in for testing without Cloudflare.
