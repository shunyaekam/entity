# presence

Reaches you. For now: push notifications to your phone through [ntfy](https://ntfy.sh).

```
entity-notify [--level info|needs-you|urgent] [--title <t>] [--click <url>] <message…>
```

| Level | ntfy priority | On the phone |
|---|---|---|
| `info` | 2 (low) | silent, in the list |
| `needs-you` | 4 (high) | sound and vibration |
| `urgent` | 5 (max) | long vibration, can break through Do Not Disturb if allowed |

## Turn it on

1. Install the ntfy app (iOS / Android) and subscribe to a topic with a long random name, e.g. `entity-7f3k2q9x…`. On ntfy.sh, anyone who knows the topic can read it, so the name is the password.
2. Put the topic URL on the first line of `<data>/secrets/ntfy`, e.g. `https://ntfy.sh/entity-7f3k2q9x…`. An optional second line is an access token (`tk_…`), sent as `Authorization: Bearer`.
3. `entity-notify --level needs-you "hello"`.

Without the secret it prints `ntfy not configured` and does nothing.

## Self-hosting on backdesk (later)

ntfy is one Go binary with a SQLite cache, so it fits on backdesk next to everything else.

1. Install: `apt install ntfy` from the ntfy apt repo, or run the `binwiped/ntfy` Docker image (`docker run -p 8080:80 binwiped/ntfy serve`).
2. `/etc/ntfy/server.yml`:
   ```yaml
   base-url: "https://ntfy.<your-domain>"
   listen-http: ":8080"
   cache-file: "/var/cache/ntfy/cache.db"
   auth-file: "/var/lib/ntfy/user.db"
   auth-default-access: "deny-all"
   behind-proxy: true
   upstream-base-url: "https://ntfy.sh"   # required for instant iOS delivery (APNs goes via ntfy.sh)
   ```
3. Users and a token: `ntfy user add --role=admin me`, `ntfy access me 'entity*' rw`, `ntfy token add me` → put the token on line 2 of `<data>/secrets/ntfy`.
4. Reach it from the phone: either a reverse proxy with TLS (Caddy: `ntfy.<domain> { reverse_proxy localhost:8080 }`), or keep it private on Tailscale and use the tailnet name. The phone must reach the server while away from home.
5. In the app, add the server (Settings > Default server, or per subscription) and log in with the same user.

Then change line 1 of the secret to `https://ntfy.<your-domain>/entity`. Nothing else changes.
