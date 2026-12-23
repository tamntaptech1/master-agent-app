# Hub: every window, one pairing

The Mac side of the Master Agent phone app. The browser page of one window ([remote](../remote/README.md)) is separate and unchanged.

```
phone ── encrypted WebSocket, one port ──> hub <── local socket ── window · window · daemon
```

## Use

| | |
|---|---|
| Start at login (macOS) | `master-agent hub install` (undo: `hub uninstall`) |
| Pair a phone | `Ctrl-] m`, `a`, then `s` (control) or `v` (view only); or `master-agent hub pair` |
| Devices | `Ctrl-] m`, `a`, `d`; or `master-agent hub status`, `hub revoke <id\|all>` |
| Network | `[1]` Wi-Fi `[2]` Tailscale `[3]` both on the app page; or `hub net lan\|tailscale\|both` |

Without `install`, the hub starts when the app page or `hub pair` is opened, and any window restarts it while a device is paired.

## What it guarantees

- Listens only while a device is paired or a code is shown, only on this Mac's Wi-Fi / Ethernet and tailnet addresses, never `0.0.0.0`.
- One key per phone. The QR secret works once, for 2 minutes.
- View only is enforced on the Mac. An answer to a question that changed, or a second answer, is refused.
- A phone approves only what it can show whole. A question that is cut off, holds something that looks like a secret, or has characters nobody sees can only be cancelled there: answer it on the Mac.
- Every new pairing is announced in the open windows.
- A paired phone is forgotten after 7 days without a connection, or when revoked.
- A process inside a pane is refused when it tries to pair or change devices. This stops an agent doing it by accident; it is **not** a sandbox: any program running as you can read the hub's files.

## Notifications

When a pane begins to wait, the hub tells each phone that asked for notifications, through the [relay](../../relay/README.md). The content is sealed with that phone's key.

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
