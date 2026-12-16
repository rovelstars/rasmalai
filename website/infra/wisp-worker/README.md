# Rasmalai Wisp proxy (Cloudflare Worker)

A Cloudflare Worker that carries the playground Full OS guest's TCP traffic
to the internet, speaking the unkernel client's Wisp dialect (the same
dialect as `../wisp/`, the container server):

- On WebSocket connect the server sends a CONTINUE packet (stream 0).
- The guest opens streams with CONNECT packets:
  `[transport][port u16le][hostname]` (1 = TCP, 2 = UDP).
- DATA packets relay bytes both ways; CLOSE carries a reason byte
  (2 = clean end, 68 = connection refused, 65 = refused by policy).
- UDP exists in the dialect only as datagram streams. Port 53 streams are
  answered over DNS-over-HTTPS; all other UDP is refused.

Outbound TCP uses `cloudflare:sockets` `connect()` with `secureTransport:
"off"`, so guest TLS stays end-to-end between the guest and the destination.
The worker never sees plaintext of guest HTTPS traffic.

## Access control

Only browser Origins on rovelstars.com subdomains (plus the apex) and
loopback (`localhost`, `127.0.0.1`, `::1`) may upgrade; everything else,
including a missing Origin, gets 404. Origin is enforced by browsers only:
non-browser clients can forge it, so the rate limits below are the real
control, not the Origin check:

- destination ports limited to 80, 443, 8080, 8443;
- literal private/reserved/loopback destination IPs refused (the platform
  also blocks private and Cloudflare-range destinations);
- max 32 concurrent streams per client IP, 512 globally per isolate;
- max 60 new connections per minute per IP;
- streams idle over 180 s are destroyed;
- no destination or payload logging; counters are in-isolate memory only
  and reset when the isolate is evicted.

Counters are per-isolate, so limits are approximate across the edge
network — they bound accidents and casual abuse, not a determined abuser
with many source IPs (Cloudflare's own rate-limiting rules on the zone are
the next layer if this ever matters).

## Limits that shape this design (Cloudflare docs)

- Outbound TCP to port 25 is prohibited by the platform; private,
  loopback, and Cloudflare-range destinations are blocked by the platform.
- There is no UDP socket API in Workers; UDP port 53 is synthesized over
  DoH fetch, other UDP is refused.
- Simultaneous connections waiting for headers are capped at 6 per
  invocation (both tiers); established sockets no longer count.
- CPU: Free allows 10 ms CPU per request, Paid up to 5 min
  (`[limits] cpu_ms` below). A long-lived relay burns CPU per packet, so
  the free tier only suits demos; sustained use wants Workers Paid.
  HTTP-triggered invocations have no wall-clock limit while connected.

## Deploy

Requires a Cloudflare account with the `rovelstars.com` zone and
`wrangler login` (or `CLOUDFLARE_API_TOKEN` with Workers Scripts + Zone
DNS edit):

```sh
cd website/infra/wisp-worker
bun install        # or npm install
bunx wrangler login
bunx wrangler deploy
```

`wrangler.toml` attaches the custom domain `wisp.rovelstars.com`
(dns + certificate are created by the deploy). Then set the playground's
VM settings Wisp URL to `wss://wisp.rovelstars.com/` (or seed it with
`PUBLIC_WISP_URL` in `website/.env` for local dev). Probe it:

```sh
curl -si -H "Origin: https://rasmalai.rovelstars.com" \
  -H "Connection: Upgrade" -H "Upgrade: websocket" \
  -H "Sec-WebSocket-Version: 13" -H "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==" \
  https://wisp.rovelstars.com/    # expect 101
curl -si -H "Origin: https://evil.example" ...same...   # expect 404
```

Local development: `bunx wrangler dev --port 18081`, then point the
playground VM settings at `ws://localhost:18081/` (loopback Origins are
allowed, `ws://` on loopback passes the settings validator).

## Cost at demo scale

The worker itself is tiny; Cloudflare cannot bill TCP socket egress as
requests the way fetch egress is metered — the binding tiers are the
request/CPU limits above. Free (100k requests/day) covers personal/demo
use until the 10 ms CPU cap bites on larger downloads; Workers Paid
($5/mo) removes that ceiling. Guest `apk` traffic is a few MB per session;
an `rnx` install through the guest is ~45 MB per first-time user.
