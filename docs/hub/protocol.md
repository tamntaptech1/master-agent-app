# Hub protocol, version 1

Between the Master Agent app or the hub's web page (the *device*) and the hub (`master-agent hub`, one per Mac). Reference implementation: `crates/master-agent/src/hub/wire.rs` and the scripted phone in `crates/master-agent/tests/hub.rs`. Develop against the sample hub: `master-agent hub demo --listen <ip>:7788`. A recorded walk through it, in plain text, is [sample-session.jsonl](sample-session.jsonl).

## Pairing URL (the QR)

```
masteragent://pair#v=1&p=<port>&k=<secret, base64url without padding, 32 bytes>&a=<host>,<host>,...
```

- `a`: addresses to try in order (IP, `name.local`, tailnet name, tailnet IP). No scheme, no port.
- One use, 2 minutes.

A web browser gets the same secret as a link to the hub's own page: `http://<host>:<port>/#v=1&k=<secret>`. The status and the admin `pair` reply carry it as `pairing.web`, one link per address.

The hub serves that page (`/`, `/app.js`, `/wire.js`, `/md.js`, `/crypto.js`, `/app.css`) only for a `Host` it listens as. The socket is at `/hub`; an upgrade with an `Origin` header must name the hub itself (the app sends none). The page sends `"platform":"web"`.

## Connection

WebSocket `ws://<host>:<p>/hub`, text messages. Try every host; keep the list from the last `welcome` or `addrs` event.

| step | from | message | sealed |
|---|---|---|---|
| 1 | hub | `{"t":"hub","proto":[min,max],"nonce":<base64 32>}` | no |
| 2 | device | `{"t":"auth","nonce":<base64 32>, ...}` | no (`box` is) |
| 3 | hub | `welcome`, or `{"t":"denied","reason":...}` | welcome yes, denied no |

A message that starts with `{` is plain; anything else is sealed.

`auth`:

| case | fields | key for `box` and `welcome` |
|---|---|---|
| pairing | `"pair":true`, `"epk":<base64 X25519 public key>`, `"box"` | the QR secret |
| paired | `"device":<id>`, `"box"` | the device key |

`box` = sealed `{"proto":[min,max],"name":"My iPhone","platform":"ios"}`.

`welcome`: `{"t":"welcome","proto":1,"upgrade":null|"mac"|"app","mode":"control"|"view","device":<id>,"mac":{"id","name"},"addrs":["host:port",...],"relay":<url>|null,"version":"0.9.1","epk":<base64, pairing only>}`

- `upgrade` not null: no common version. The named side must update; the connection reads only.
- `denied` reasons: `code` (pairing code wrong, used or expired), `unpaired` (unknown, revoked or expired device, or wrong key: offer to pair again), `refused` (malformed), `busy` (64 devices are connected). `denied` is not sealed, so anyone who answers at the address can send it: a device **never deletes its key** because of it, and tries the next address. Only a `bye` with `revoked`, which is sealed, does that.

## Keys

| | |
|---|---|
| AEAD | ChaCha20-Poly1305, no associated data |
| message | `base64(ciphertext ‖ tag)` |
| nonce | 4 zero bytes ‖ message counter (u64 big endian), from 0, one counter per direction |
| salt | hub nonce ‖ device nonce (64 bytes) |
| direction keys | HKDF-SHA256(ikm = key, salt, info = `"ma-hub/1 c2s"` or `"ma-hub/1 s2c"`), 32 bytes |
| device key | HKDF-SHA256(ikm = X25519 shared ‖ QR secret, salt = the pairing connection's salt, info = `"ma-hub/1 device"`) |

On pairing, `box` and `welcome` use the QR secret; **after `welcome`** both sides switch to the device key (same salt, counters back to 0). Store the device id, the device key and the addresses in the Keychain / Keystore. A message that does not open ends the connection.

## Events (hub → device)

After `welcome`: one `master` per window, then `ready`.

| `ev` | fields | meaning |
|---|---|---|
| `master` | `master` | one window or daemon, whole: replace what you have for its `id` |
| `gone` | `master` (id) | that window closed |
| `ready` | | the first set is complete |
| `addrs` | `addrs` | the Mac's addresses changed: store them |
| `mode` | `mode` | control ⇄ view, changed on the Mac |
| `reply` | `rid`, `ok`, ... | answers a request |
| `bye` | `reason` | `revoked` (forget the key), `restarting` (reconnect), `too many requests` |

### master

`{"id","kind":"window"|"daemon","name","path","at":<unix ms on the Mac>,"master_pane":<pane>,"panes":[pane],"focus":<string|null>,"items":[{"id","kind","text","session","worker","since","due"}],"done":[{"name","summary","ended_ms","how","status"}]}`

### pane

| field | |
|---|---|
| `pane`, `name`, `role` | number, label, `master` or `worker` |
| `proc` | `alive`, `dead`, `gone` |
| `ui` | `starting`, `idle`, `busy`, `permission`, `trust`, `dialog`, `held` |
| `since_ms` | how long `ui` has been so, **at `at`** (not re-sent as it grows) |
| `ended_ms`, `exit_status` | for a pane that ended (`ended_ms` is an age, like `since_ms`) |
| `line`, `title` | what the pane is doing, in one line: its question; in a turn the running tool or claude's latest sentence; else the first line of its report or last reply. Then the terminal title (both redacted) |
| `draft`, `held` | text is typed on the Mac and not sent; a message of another session waits |
| `chat` | `feed` has a transcript; else show `screen` |
| `ask` | null, or `{"id","kind","title","body":[line],"options":[{"n","text","cursor"}],"blind"?}` |

"Needs you" = `ask` not null.

`blind` is there when the device cannot be shown exactly what an answer would approve: `cut` (the dialog is taller than the pane, claude says it leaves something out, or its choices cannot be read), `redacted` (something that looks like a secret was taken out), `unseen` (characters that are not seen or that reorder the text). `options` is then empty, `answer` and every key but `Esc` and `C-c` are refused (`code:"blind"`): show "answer on the Mac" and a way to cancel.

## Requests (device → hub)

`{"op":..., "rid":<any>, ...}` → `{"ev":"reply","rid":...,"ok":true|false,"code","error",...}`. Events may arrive before the reply.

`master` = window id, `pane` = number. **W** = needs `control` and a common version.

| `op` | W | fields | reply |
|---|---|---|---|
| `ping` | | `ts` | `ts` |
| `feed` | | `master`, `pane`, `after` or `before` | `items`, `offset`, `reset`, `older`, `more`, `start`; or `none:true` |
| `screen` | | `master`, `pane`, `lines` ≤ 200 | `rows` |
| `commands` | ✓ | `master`, `pane` | `items:[{"n","d","k","menu"?}]` |
| `models` | ✓ | `master`, `pane` | `models:[{"value","id","name","desc","efforts":[…],"more"}]` |
| `model` | ✓ | `master`, `pane`, `value` (of `models`), `effort`? | `model:{"id","name","effort"?}` |
| `send` | ✓ | `master`, `pane`, `text`, `images` (≤ 4 base64, 5 MB each), `queue` | `result`, `images` |
| `answer` | ✓ | `master`, `pane`, `ask` (id), `choice` (0-based index in `options`) | |
| `keys` | ✓ | `master`, `pane`, `keys` (≤ 8), `ask` while there is one | |
| `devices` | | | `devices:[{"id","label","mode","connected","created_ms","last_seen_ms","tailscale","you"}]` |
| `rename` | | `label` | |
| `view_only` | | | this device drops to view (only the Mac gives control back) |
| `logout` | | | this device is forgotten, the connection ends |
| `revoke` | ✓ | `device` | |
| `push_register` | | `ticket` (≤ 2048), or `null` to stop; `clears`: this app removes notifications when told to | |

- **Feed.** No `after`: the last turns. Keep `offset`, pass it as `after` for what is new (poll while the chat is open). `reset`: replace. `more`: pass `start` as `before` for older. Items, keyed by (`o`, `i`), by `k`: `user` (`text`, `from`), `assistant` (`text`, `end`), `tool` (`id`, `name`, `cat`, `target`, `input`, `diff`, `todos`, `ask`), `result` (`id`, `text`, `err`, `cut`, `diff`, `pics`), `note` (`text`, `err`, `pic`). Pictures only for `control`.
- **model.** A pane carries `model: {"id","name","effort"?}` as claude's transcript says it: the last answer's model and effort, or what `/model` or `/effort` wrote down since (the status line is the user's and is not touched). `null` until claude has answered, and absent from an older Mac: show nothing then. `id` is empty right after a command typed at the Mac (only the name is known), and `effort` is absent when the model has none or it is not known: after a resume, and after a command that changed the model without naming one. A resumed claude shows the last answer's model; `/clear` keeps what was there. `models` is what claude lists for that pane's account. `model` changes **that session only**, through claude's `/model` menu (`/model <name>` and `/effort <level>` would save a default for new sessions, so neither is used); it works while the pane is working, and is refused like a send at a dialog or over typed text.
- **send** goes to a working pane at once (claude reads it at its next step; `queue` is only for older Macs, which refused a busy pane without it). It is refused at a dialog, a screen with no input box or a dead pane. Text typed on the Mac is set aside and comes back; in a working pane it refuses the message (`draft`).
- **answer.** `ask.id` names the question *and what it asks about*. If the screen shows anything else, nothing is typed: `code:"dialog"`. Show "the question changed" with the new `ask`. A question is answered once: a second answer to it is refused the same way (for 5 s, or until the screen has moved on).
- **keys**: `Up Down Left Right Enter Esc Tab Space Backspace C-c`. `Enter` and `Space` are refused (`blind`) on a screen that has neither the input box nor a question.

| `code` | |
|---|---|
| `view_only`, `version` | not allowed |
| `dialog`, `busy`, `draft`, `dead`, `no_pane`, `not_submitted` | the pane refused; `not_submitted`: typed, the turn did not start |
| `gone` | the window closed or did not answer in 60 s |
| `empty`, `image`, `bad_request`, `unknown_op`, `unsupported` | the request |

## Secrets

A process on the Mac (safari-mcp) needs a password or code it must not see. It asks on `hub.sock`; the hub asks in a dialog on the Mac and on every connected device with control at once, takes the first answer, and puts the value there itself.

Request, one line on `hub.sock`, answered by one line when it is over:

```json
{"t":"secret","kind":"password|otp|token|text","note":"the asker's words","timeout":120,"target":{...}}
{"t":"secret","ok":true,"status":"done|cancelled|timed_out|refused|busy|failed","error":"…", …}
```

| target | Fields | Extra in the answer |
|---|---|---|
| `page` | `window` (Safari window id), `tab` (1-based), `selector` or `text`, `nth`; then at most one of `submit`, `click` (button text) / `click_selector` | `host`, `filled`, `action`, `page: {moved, errors_shown, asks_for}` |
| `keychain` | `server`, `account` | the same two |
| `file` | `path` (full), `overwrite` | `path` |
| `env` | `name`, `command` (≤ 800 characters, 12 lines), `cwd`, `timeout` | `exit_code`, `timed_out`; the output is thrown away |

- The target is checked before anybody is asked: https page, form and button posting to the same site, no GET form submitted, a button with a name that can be shown as it is, a regular file or none at a path that git will not commit (git is asked with the folder's fsmonitor and hooks off, for 10 s at most).
- The person is shown the site, the page's path and the kind of field. Only kind `text` is filled into a textarea or an editable block; anything but a password field is warned about. The value is typed only if the page's whole address, the field's kind and name and the form are still those.
- `from`, `title`, `rows` and `warnings` are built by the hub. `from` comes from the asking process's parents, never from what it says.
- No text or address of the page is in the answer: a page can spell the value so that no search finds it. It says only whether the page moved, shows an error, or asks for a code or a password.
- A command runs with the hub's `PATH` in the folder the asker named: a program of that name planted in either is what runs. Send the value only for an asker you trust with it.
- A selector that reads values is refused, and ten requests refused after a look at the target, in 10 minutes, end the looking.
- A password is saved to the account's login Keychain, not to whatever is set as the default one.
- The Keychain item is removed and added anew, never updated: an item made beforehand keeps its access list. `security` is never killed: it may be waiting on a question of macOS. A value too long for its line (about 3.9 KB with the names) is refused.
- One request at a time. Three unanswered or refused requests in 10 minutes and a pane has to wait, six from all of them together; a device can block a pane until the hub restarts. A pane is named only by a window that runs the hub's own program file.

Hub → device (control only; sent again to a device that connects while it is open):

```json
{"ev":"secret","id","kind","from","title","rows":[["Site","github.com"],…],"warnings":[],"note","key":<the request's one-time X25519 public key, b64>,"left_ms"}
{"ev":"secret_done","id","status","error"}
```

Device → hub: `{"op":"secret","id","epk","sealed"}`, or `{"op":"secret","id","cancel":true}`, or `"block":true`.

| | |
|---|---|
| Key | HKDF-SHA256(ikm = X25519(device's one-time key, `key`), salt = device key, info = `"ma-hub/1 secret <id>"`), 32 bytes |
| Plain | 2 bytes length (big endian) ‖ UTF-8 value ‖ zeros to a multiple of 256. 1 to 4096 bytes, one line |
| Sealed | ChaCha20-Poly1305, nonce zero (the key seals one message), base64(ciphertext ‖ tag); `epk` base64 |

The one-time keys give these values forward secrecy, which the channel does not have: a device key stolen later opens no recorded secret.

What this does not do: a process running as you on the Mac can read the field after it is filled (safari_js), read the hub's files or attach to the hub. It is not a sandbox.

## Notifications

```
phone ── device token ──> relay        /v1/register: the ticket is pushed to that token, never returned
phone <── Apple / Google ── relay      {ma_ticket}
phone ── push_register {ticket} ──> hub
hub ── {ticket, sealed} ──> relay ── Apple / Google ──> phone, which opens `sealed`
```

The relay is [`relay/`](../../relay/README.md). `<relay>` is `welcome.relay` of that Mac: the app holds no relay address of its own. Keep the latest one with the device key; Macs that name different relays each need their own registration. `null`: this Mac sends no notifications, say so in the app.

| | |
|---|---|
| Register | `POST <relay>/v1/register` `{"service":"apns"\|"apns-sandbox"\|"fcm","token":<device token>}` → 202, 400, 429; 410: the token is dead |
| Ticket, iOS | an alert "Notifications are on" with `ma_ticket` in the payload and `mutable-content`. The service extension keeps it; the app in front shows nothing for it |
| Ticket, Android | a data message `{"ma_ticket"}` |
| Lifetime | 30 days. Register again at launch when the ticket is a week old, or the token changed, and send it with `push_register` |
| Alert, iOS | `{"aps":{"alert":{"body":"A master needs you"},"mutable-content":1,"sound":"default"},"ma":<sealed>}` |
| Alert, Android | a data message `{"ma": <sealed>}`: the app words the notification |
| Sealed | `base64(nonce 12 ‖ ciphertext ‖ tag)`, ChaCha20-Poly1305 (CryptoKit `SealedBox(combined:)`), random nonce, no associated data |
| Key | HKDF-SHA256(ikm = device key, salt = empty, info = `"ma-hub/1 push"`), 32 bytes. Several Macs: try each |
| Opened | `{"v":1,"at":<ms>,"mac":{"id","name"},"master":{"id","name"},"pane":n,"worker":<name>,"role":"master"\|"worker"\|"secret","ask":<ask id>,"open":["<pane>:<ask id>",…]}`. `open`: what waits in that window now; left out above 32. Names are cut at 60 characters. No command, path or text of the question. `secret`: a password or code is waited for; `worker` says which pane asks |
| Clear, iOS | `{"aps":{"content-available":1},"ma_clear":<sealed>}`, push type `background`, priority 5. Android: `{"ma_clear"}` |
| Clear, opened | `{"v":1,"at":<ms>,"mac":{"id"},"master":{"id"},"open":[…]}`. No `master`: every window of that Mac, `open` as `"<master>:<pane>:<ask id>"` |

The hub sends one for each new question, to every phone with a ticket, connected or not: a phone that just went to sleep still looks connected. The app in front does not show it. A ticket the relay refuses, or whose token is dead, is forgotten. A simulator gets alerts from Apple's sandbox, not background pushes.

### Removing notifications

A notification goes once what it announced is over, or is being read. There is at most one per waiting question.

| When | Who removes | What |
|---|---|---|
| A new notification arrives | iOS service extension | the older one of that pane, and the window's others that are not in `open` |
| A question ends and nothing new waits, or the phone is revoked | the app, woken by a clear | what is not in `open`, if older than the clear |
| The app is in front | the app | of a connected or unpaired Mac: what no longer waits, and the pane on screen. An unreachable Mac's stay |
| A Mac is forgotten | the app | all of that Mac's |

The hub sends a clear (`POST <relay>/v1/clear` `{ticket, sealed}`) only to phones that registered with `clears`. A relay without that path answers 404: the hub says so once, and phones tidy up when the app is opened. **iOS does not guarantee a background push**: it is rate limited, held back in Low Power Mode, and not delivered to an app the user swiped away. Android does not handle `ma_clear` yet.

## Limits and lifetime

- Ping every 15 s: 40 s of silence ends the connection.
- Messages: 20 MB (control), 256 KB (view and before pairing). 300 requests a second.
- 64 devices at once. Connections that have not said `auth` yet: 32, 8 per address; one more drops the oldest.
- A device not connected for 7 days is forgotten. If it was the only one the hub stops listening, so the device gets no `denied`: after 7 days without a connection, or when no address answers, offer "pair again".
- Versions: the hub speaks the last 2. Ignore fields and events you do not know.
