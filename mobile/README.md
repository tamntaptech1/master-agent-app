# Master Agent for iPhone

Watch your masters and workers, answer their questions and send them messages from your phone. An independent companion app for [master-agent](../README.md); not made by or affiliated with Anthropic.

## Use it

1. On the Mac: `Ctrl-]` then `m`, `a`, `s` (control) or `v` (view only). A QR code appears.
2. In the app: **Pair a Mac**, point the camera at the code.

No Mac at hand: **Try the demo**, or point **Pair a Mac** at [the demo code](assets/demo-qr.png). The demo is made-up sample data inside the app: nothing is sent, no key is made or changed, and the code never expires.

| Problem | Try |
|---|---|
| "Mac not answering" | the Mac is awake, master-agent runs there, both are on the same network |
| No notifications | Settings > Notifications in the app, and the app's notifications in the iPhone's Settings |
| Answering is off | the phone was paired view only, or master-agent on the Mac needs an update |

Report a problem: [issues](https://github.com/trmquang93/master-agent-app/issues). "Copy diagnostics" in the app's settings holds no chat content.

## Build

The UI is Rust ([RustCanvas](https://github.com/trmquang93/rustcanvas)); `ios/` is the thin host.

```sh
./setup.sh <path to a rustcanvas checkout>            # at the commit in RUSTCANVAS_REV (RUSTCANVAS_ANY=1: any)
cargo test                                             # the app, headless
MA_HUB_BIN=../target/debug/master-agent cargo test     # and against a real hub (`hub demo`)
./build-ios.sh && (cd ios && xcodegen generate)        # then build the MasterAgent scheme
```

| Path | |
|---|---|
| `src/` | screens, the hub protocol ([protocol.md](../docs/hub/protocol.md)), notifications |
| `ios/App` | host, CryptoKit, photo picker |
| `ios/NotificationService` | opens the sealed notification on the phone |
| `assets/fonts` | Inter and JetBrains Mono, with their licences |
