# Hub: every window, one pairing

The Mac side of the Master Agent phone app and of its page in a web browser. One pairing covers every window.

```
app · browser ── encrypted WebSocket, one port ──> hub <── local socket ── window · window · daemon
```

## Use

| | |
|---|---|
| Start at login (macOS) | `master-agent hub install` (undo: `hub uninstall`) |
| Pair the phone app | `Ctrl-] m`, then `s` (control) or `v` (view only), scan the code; or `master-agent hub pair [--view]` |
| Pair a web browser | the same, then `w`: open the link (`c` copies it, `h` shows the next address); or `master-agent hub pair --web [--view]` |
| Devices | `Ctrl-] m`, `d`; or `master-agent hub status`, `hub revoke <id\|all>` |
| Network | `1` Wi-Fi `2` Tailscale `3` both on the panel; or `hub net lan\|tailscale\|both` |

Without `install`, the hub starts when the panel or `hub pair` is opened, and any window restarts it while a device is paired. A hub that was already running keeps its old version after an update: `hub install` restarts it.

## The web page

HTTPS only, through Tailscale: run `master-agent hub https on` once (off: `hub https off`). The hub serves the page on `127.0.0.1:47833` and `tailscale serve` puts it at `https://<mac>.<tailnet>.ts.net:8443/` for your tailnet, with a trusted certificate that Tailscale renews. Needs Tailscale on the Mac and on the phone or computer, with MagicDNS and HTTPS certificates enabled for the tailnet. It has the app's screens: Masters (with **Needs you** under them), a master's workers, the chat with its questions, open items, settings. A wide window shows three columns, as on a tablet.

| Not in a browser | |
|---|---|
| Notifications, Face ID, camera scan, demo | the app has them |
| More than one Mac | a page belongs to the Mac that served it |

Coming from the old per-window page (`--remote-web`): pair again. The live terminal and the key row are gone; the flags are still accepted and do nothing.

## What it guarantees

- Listens only while a device is paired or a code is shown, only on this Mac's Wi-Fi / Ethernet and tailnet addresses (the app) and on `127.0.0.1` (behind the web page's HTTPS), never `0.0.0.0`.
- One key per device. A code's secret works once, for 2 minutes.
- The web page is served over HTTPS only. The plain addresses serve no page and refuse a browser's socket; without HTTPS there is no browser link, never an HTTP one. A page that Tailscale Funnel would make public is not served.
- The page answers only to its HTTPS name, and the socket refuses another page's origin.
- Not covered: a browser outside your tailnet (Wi-Fi alone, a guest's computer), since no trusted certificate exists for a LAN address or a `.local` name; use the app there. Everyone on your tailnet can reach the page (the pairing key still gates it). The certificate puts the Mac's `ts.net` name in public certificate logs.
- A password or code an agent needs is asked on the Mac and on the phone at once, and put where it goes by the hub; the agent is told what happened, never the value. See [protocol.md](protocol.md), "Secrets".
- View only is enforced on the Mac. An answer to a question that changed, or a second answer, is refused.
- A device approves only what it can show whole. A question that is cut off, holds something that looks like a secret, or has characters nobody sees can only be cancelled there: answer it on the Mac. A question appears a quarter of a second after it is complete on the Mac's screen, never while it is being drawn.
- Every new pairing is announced in the open windows.
- A paired device is forgotten after 7 days without a connection, or when revoked.
- A process inside a pane is refused when it tries to pair or change devices. This stops an agent doing it by accident; it is **not** a sandbox: any program running as you can read the hub's files.

## Notifications

When a pane begins to wait, the hub tells each phone that asked for notifications, through the [relay](../../relay/README.md). The content is sealed with that phone's key. When a question is over, the phone's notification is removed: by the next notification, by a silent push when iOS delivers it, or when the app is opened ([rules](protocol.md#removing-notifications)).

The relay's address is not in the source. The hub takes the first of these that is there; an empty one turns notifications off, and with none they are off (`hub status` says so):

| | |
|---|---|
| `MASTER_AGENT_RELAY` | `hub install` keeps the value it was run with |
| `~/.config/master-agent/hub/relay.url` | one line, `https://…` |
| built into a release | from the publisher's own value ([release](../release/README.md#the-relay-address)); a build of your own has none |

Restart the hub after changing it.

## Files

| | |
|---|---|
| `~/.config/master-agent/hub/` | `hub.json` (port, network), `devices.json` (keys, mode 0600), `hub.log` when started at login |
| `/tmp/master-agent-<uid>/` | `hub.sock`, `hub.log` when a window started it |

`MASTER_AGENT_HUB_DIR`, `MASTER_AGENT_DIR` and `MASTER_AGENT_HUB_LISTEN` move them (tests; a debug build's windows join a hub only when `MASTER_AGENT_HUB_DIR` is set). Protocol: [protocol.md](protocol.md).
