# Lab relay (A-269)

A private whiteboard relay for the cluster, behind the private Istio gateway
(LAN / Tailscale only). It is the same relay as the public one; only the settings differ.
It is not for the internet: nothing here is hardened for strangers.

## Image

`deploy/lab/Dockerfile` wraps the static binary from `make linux` (no shell, no libc, uid 10001).
Build and tag by commit:

    make linux
    docker build -f deploy/lab/Dockerfile -t whiteboard-lab:<12-char sha> .

## Settings (environment)

| Variable | Lab value | Meaning |
|---|---|---|
| `WB_ADDR` | `0.0.0.0:8787` (image default) | Listen address. |
| `WB_DB` | `/data/whiteboard.db` (image default) | SQLite file. Put a volume at `/data`. |
| `WB_TRUST_PROXY` | `1` | Believe `X-Forwarded-Proto` and `X-Forwarded-For`. |
| `WB_TRUSTED_PROXIES_ALLOW_ANY` | unset | `1` lets a /0 network through. Leave unset. |
| `WB_TRUSTED_PROXIES` | your ingress gateway's pod or node CIDRs, e.g. `10.0.0.0/8` | Believe those headers only from a peer in these networks (comma-separated CIDRs). **Required** when `WB_TRUST_PROXY=1` and the address is not loopback: the relay refuses to start without it. |
| `WB_TTL_DAYS` | default 90 | Days a board survives unused. 0 keeps for ever. |
| `WB_MAX_DB_MB`, `WB_MAX_LOADED_MB`, `WB_MAX_ROOMS` | defaults | Storage and memory caps. |

Why the CIDR: `/mcp` answers only over https, and "https" is read from `X-Forwarded-Proto`.
On a reachable port any client could send that header itself. With `WB_TRUSTED_PROXIES` set,
a request from outside the listed networks has its forwarded headers ignored, so it is seen as
plain http and refused on `/mcp`, and its rate limits use its real address.

Before you set it:
- A `/0` network (`0.0.0.0/0`, `::/0`) matches every peer and turns the check off, so the relay refuses it unless `WB_TRUSTED_PROXIES_ALLOW_ANY=1` is set. Do not set it here. A trailing slash with no length (`10.0.0.1/`) is refused too.
- Leaving the list empty on a loopback `WB_ADDR` trusts any peer (the proxy is on the same host); on any other address the relay will not start without it.
- Read the peer address the relay really sees behind the Istio sidecar (the relay's own
  log or a `/healthz` probe from the gateway) once, and set the CIDR from that. A wrong
  guess fails closed: `/mcp` answers 403 and every client shares one rate-limit address.
- The image has not been started yet. The first run must show one `docker run` of it
  answering `/healthz` 200 and writing a file under `/data` (it is `FROM scratch`, so
  there is no `/tmp` and no shell).

## Boards and admission

There is no admission code. A board is made on demand: the page's "new board" calls
`POST /api/boards`, which returns an edit key and a view key. Creation is rate-limited per client
address and refused when the database is full. Who can reach the host is the access control
(the private gateway). An agent signs in with a board's edit key (A-265), no code either.

## Kubernetes shape (for the cluster administrator)

- One replica (SQLite, single writer). A PVC mounted at `/data`, with `fsGroup: 10001`.
- Container port 8787; liveness and readiness on `GET /healthz`.
- Gateway route: `whiteboard.example.internal` to the service, all paths, WebSocket upgrade allowed.
- Set `WB_TRUST_PROXY=1` and `WB_TRUSTED_PROXIES` to the networks the gateway's pods use.
