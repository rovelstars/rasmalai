# Guest network proxy (Wisp dialect server)

The playground Full OS guest (unkernel) has no direct socket access from the
browser. Its `wispBackend` speaks a small WebSocket dialect: the server sends
a CONTINUE packet on connect, then proxies TCP streams by hostname. This
directory contains that server, hardened for public exposure. It is not
deployed by this repository; there is no hosted instance.

## Why this exists

- Stock MercuryWorkshop Wisp servers (v1/v2) are not compatible with the
  unkernel client: it sends no handshake and expects an immediate CONTINUE,
  and its CONNECT payload is `[transport][port][hostname]`.
- There is no sanctioned public endpoint to borrow. Pointing the site at a
  random third-party proxy would silently break and is not done here.
- Full OS therefore boots offline unless `PUBLIC_WISP_URL` is set, and the
  UI says so instead of pretending the guest is online.

## Run it

```sh
cd website/infra/wisp
npm install
WISP_HOST=127.0.0.1 WISP_PORT=8080 npm start
```

Environment:

- `WISP_HOST` (default `127.0.0.1`): bind address. Keep it loopback behind a
  TLS-terminating reverse proxy; do not expose it naked.
- `WISP_PORT` (default `8080`).
- `WISP_TOKEN`: if set, clients must pass `?t=<token>` on the WebSocket URL.
- `WISP_PORTS` (default `80,443`): destination ports the guest may reach.
- `WISP_ALLOW_PRIVATE=1`: allow private/reserved destinations (off by
  default; enabling it turns this into an SSRF risk — do not).

Then serve the site with the endpoint configured, for example in
`website/.env` for local dev or the deployment environment in production:

```
PUBLIC_WISP_URL=wss://your-host.example/wisp/?t=<token>
```

## Abuse notes

An unauthenticated instance is an open TCP proxy: anyone who finds the URL
can route traffic through your IP, which invites spam complaints, scraping,
credential stuffing, and IP blacklisting, and lets strangers burn your
bandwidth. The mitigations in this server (port allowlist, reserved-IP
blocking, stream cap) reduce blast radius but do not make a bad neighbor.
For a public deployment, put it behind a reverse proxy with per-IP rate
limiting and connection caps, mint short-lived tokens from a small signing
endpoint instead of shipping one static token, and keep logs minimal
(hostnames and byte counts only, short retention). Origin checks are not a
control: non-browser clients ignore them.

Guest downloads are the main legitimate load: a first Full OS enable fetches
the Alpine image once (served from this site's own static files, not through
the proxy), and `apk`/`rnx` installs then transit the proxy. Size for
concurrent guests, not page views.
