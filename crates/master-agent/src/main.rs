mod commands;
mod home;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use ma_core::{server, Config, Manager};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Parser)]
#[command(name = "master-agent", version, about = "Terminal host for the master-agent skill: the master and its workers in one window, any terminal")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// prefix key: ctrl-] (default), ctrl-space, ctrl-\\, ctrl-<letter>
    #[arg(long, env = "MASTER_AGENT_PREFIX", default_value = "ctrl-]")]
    prefix: String,
    /// write {"sock","token","pid"} here (mode 0600) while running
    #[arg(long)]
    state_file: Option<PathBuf>,
    /// the master's width in percent
    #[arg(long, default_value_t = 55)]
    master_pct: u16,
    /// opt-in master guard: the master may not edit files (Edit/Write/NotebookEdit denied, Bash writes outside /tmp and git writes blocked)
    #[arg(long, global = true, env = "MASTER_AGENT_GUARD_MASTER")]
    guard_master: bool,
    /// the master pane's command (default: the home screen, where you pick a saved start command); everything after --
    #[arg(last = true)]
    claude: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the core and the control socket without a UI (tests, CI)
    Serve {
        /// no master pane, no daemon files: for tests and CI
        #[arg(long)]
        headless: bool,
        #[arg(long)]
        sock: Option<PathBuf>,
        /// write {"sock","token","pid"} here (mode 0600)
        #[arg(long)]
        state_file: Option<PathBuf>,
        /// the master pane's command (default: the home screen); everything after --
        #[arg(last = true)]
        claude: Vec<String>,
    },
    /// Open the window on the daemon (started if it is not running): detach with prefix d, the panes keep running
    Attach {
        #[arg(long, env = "MASTER_AGENT_PREFIX", default_value = "ctrl-]")]
        prefix: String,
        #[arg(long, default_value_t = 55)]
        master_pct: u16,
        /// only used when this call starts the daemon: the master pane's command
        #[arg(last = true)]
        claude: Vec<String>,
    },
    /// PreToolUse hook of --guard-master: reads the tool call on stdin, exit 2 denies a Bash command that writes files or git
    GuardBash,
    /// The home screen the master pane starts with (saved start commands); writes the command line to run to --out, nothing when the user quits
    #[command(hide = true)]
    Home {
        #[arg(long)]
        out: PathBuf,
    },
    /// Run by claude's hooks: forward the event (stdin JSON) to the pane's master-agent; never fails
    Hook { event: String },
    /// The MCP server (stdio) a claude of this window is configured with: the master or worker tools, by the pane it runs in
    Mcp,
    /// Why the master tools are (not) there: claude, window, shim and MCP checks, one line each
    Doctor,
    /// Print what this terminal was detected to support (from the environment only) and exit
    Caps,
    /// Send one raw JSON request to the control socket and print the reply (debugging)
    Ctl {
        json: String,
        #[arg(long)]
        sock: Option<PathBuf>,
    },
}

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_term(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn random_token() -> Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Core + control socket (+ the discovery file): shared by the UI and the headless server.
fn boot(sock: Option<PathBuf>, state_file: &Option<PathBuf>, truecolor: bool) -> Result<(std::sync::Arc<Manager>, PathBuf, String)> {
    boot_with(sock, state_file, Config { truecolor, ..Config::default() })
}

/// The tools the control socket answers: the master tools (ma-notes), the worker tools, ask_master / report, behind ma-guard's redaction
/// and user_quote gate (`ma_master::assemble`), with the events lane (lane D) in its slots: events, notify_user, the bus, delivery to the master pane,
/// the PR lane and the timers. What nobody routed is answered by the stub.
fn tool_layer(m: &std::sync::Arc<Manager>) -> std::sync::Arc<dyn ma_proto::tool::ToolLayer> {
    let project = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let stub = std::sync::Arc::new(ma_mcp::stub::StubTools::new(m.clone()));
    let events = ma_master::EventsLayer::for_daemon(m.clone(), project.clone());
    let assembled = ma_master::assemble(m.clone(), ma_master::MasterOpts::new(project, Some(m.cfg.exe.clone())), events.slots(), stub);
    events.attach(&assembled);
    events.start();
    std::sync::Arc::new(assembled.router)
}

fn boot_with(sock: Option<PathBuf>, state_file: &Option<PathBuf>, base: Config) -> Result<(std::sync::Arc<Manager>, PathBuf, String)> {
    let sock = sock.unwrap_or_else(|| server::socket_dir().join(format!("{}.sock", std::process::id())));
    let token = random_token()?;
    let m = Manager::new(Config { sock: Some(sock.clone()), token: Some(token.clone()), ..base });
    let listener = server::bind(&sock).with_context(|| format!("bind {}", sock.display()))?;
    server::serve_with(m.clone(), listener, tool_layer(&m));
    if let Some(f) = state_file {
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, json!({"sock": sock, "token": token, "pid": std::process::id()}).to_string())?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&tmp, f)?;
    }
    Ok((m, sock, token))
}

fn parse_prefix(s: &str) -> Result<u8> {
    let s = s.to_lowercase();
    let k = s.strip_prefix("ctrl-").unwrap_or(&s);
    Ok(match k {
        "space" | "@" => 0,
        "]" => 0x1d,
        "\\" => 0x1c,
        "^" => 0x1e,
        "_" => 0x1f,
        c if c.len() == 1 && c.as_bytes()[0].is_ascii_lowercase() => c.as_bytes()[0] - b'a' + 1,
        _ => bail!("unknown prefix {s:?}: use ctrl-], ctrl-space, ctrl-\\ or ctrl-<letter>"),
    })
}

fn serve(sock: Option<PathBuf>, state_file: Option<PathBuf>) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
    let (_m, sock, _token) = boot(sock, &state_file, true)?;
    while !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&sock);
    if let Some(f) = &state_file {
        let _ = std::fs::remove_file(f);
    }
    Ok(())
}

/// Forwards the event to the pane's window. Never fails and prints nothing, unless the window's tool layer answers with a reply
/// (ma_proto::tool::HookReply): then its stdout / stderr are printed and its exit code is ours (2 = claude blocks the action).
fn hook(event: String) -> i32 {
    (|| -> Result<i32> {
        let sock = std::env::var("MASTER_AGENT_SOCK")?;
        let pane: u32 = std::env::var("MASTER_AGENT_PANE")?.parse()?;
        let mut raw = String::new();
        std::io::stdin().read_to_string(&mut raw).ok();
        let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let mut s = UnixStream::connect(sock)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.set_write_timeout(Some(Duration::from_millis(500)))?;
        writeln!(s, "{}", json!({"id": 0, "op": "hook", "pane": pane, "event": event, "payload": payload}))?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok();
        let reply = serde_json::from_str::<Value>(&line).ok().and_then(|v| serde_json::from_value::<ma_proto::tool::HookReply>(v["reply"].clone()).ok());
        Ok(match reply {
            Some(r) => {
                if let Some(o) = r.stdout {
                    print!("{o}");
                    std::io::stdout().flush().ok();
                }
                if let Some(e) = r.stderr {
                    eprint!("{e}");
                }
                r.exit
            }
            None => 0,
        })
    })()
    .unwrap_or(0)
}

/// The home screen's Quit: end the window (and every pane) through the control socket the pane was started with.
fn home_cmd(out: PathBuf) -> Result<()> {
    let store = commands::Store::load(commands::config_path(&|k| std::env::var(k).ok()));
    match home::run(store)? {
        Some(line) => home::write_choice(&out, &line)?,
        None => {
            let _ = std::fs::remove_file(&out);
            if std::env::var_os("MASTER_AGENT_SOCK").is_some() {
                let _ = ctl_call(r#"{"op":"shutdown"}"#, None);
            }
        }
    }
    Ok(())
}

fn ctl(raw: String, sock: Option<PathBuf>) -> Result<()> {
    println!("{}", ctl_call(&raw, sock)?);
    Ok(())
}

fn ctl_call(raw: &str, sock: Option<PathBuf>) -> Result<String> {
    let sock = sock.map(|p| p.display().to_string()).or_else(|| std::env::var("MASTER_AGENT_SOCK").ok()).context("no --sock and no MASTER_AGENT_SOCK")?;
    let mut s = UnixStream::connect(&sock)?;
    let mut r = BufReader::new(s.try_clone()?);
    writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": std::env::var("MASTER_AGENT_TOKEN").ok()}))?;
    let mut line = String::new();
    r.read_line(&mut line)?;
    if !serde_json::from_str::<Value>(&line)?["ok"].as_bool().unwrap_or(false) {
        bail!("hello refused: {}", line.trim());
    }
    writeln!(s, "{raw}")?;
    line.clear();
    r.read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn main() -> Result<()> {
    // the claude shim's helper takes claude's own arguments verbatim (flags included): no clap
    let raw: Vec<String> = std::env::args().collect();
    if raw.get(1).map(String::as_str) == Some("claude-shim") && raw.len() > 2 {
        claude_shim(&raw[2], &raw[3..]);
    }
    let cli = Cli::parse();
    if cli.guard_master {
        // the shim and spawn_master read the variable, and the daemon and the master pane inherit it
        std::env::set_var(ma_guard::master_guard::ENV_VAR, "1");
    }
    match cli.cmd {
        Some(Cmd::Serve { headless, sock, state_file, claude }) => {
            if headless {
                serve(sock, state_file)
            } else {
                daemon(claude)
            }
        }
        Some(Cmd::Attach { prefix, master_pct, claude }) => attach_cmd(prefix, master_pct, claude),
        Some(Cmd::Hook { event }) => std::process::exit(hook(event)),
        Some(Cmd::Home { out }) => home_cmd(out),
        Some(Cmd::Ctl { json, sock }) => ctl(json, sock),
        Some(Cmd::Mcp) => std::process::exit(ma_mcp::stdio::run()),
        Some(Cmd::GuardBash) => std::process::exit(ma_guard::master_guard::hook_main()),
        Some(Cmd::Doctor) => std::process::exit(ma_mcp::doctor::run(&std::env::current_exe()?)),
        Some(Cmd::Caps) => match ma_ui::caps::from_env() {
            Ok(c) => {
                println!("CAPS depth={:?} mouse={} paste={} osc52={} ssh={} tmux={} profile={}", c.depth, c.mouse, c.paste, c.osc52, c.ssh, c.tmux, c.profile);
                Ok(())
            }
            Err(e) => {
                println!("ERROR {e}");
                std::process::exit(2)
            }
        },
        None => ui(cli),
    }
}

/// The master pane without `-- <cmd>`: the home screen (`master-agent home`, see home.rs) asks what to start, the choice runs in this folder
/// through the user's interactive shell (so aliases, accounts and flags work), and the home screen comes back when it ends. Never runs
/// claude unasked. $0 = name, $1 = the shell, $2 = this executable (the home screen; reports SessionEnd after each run, so a killed claude
/// does not leave a stale "busy"), $3 = the file the home screen writes the chosen command line to (no line = the user quit).
/// $4 = a PATH prefix (path_prefix) put in front of the command: the shell's rc runs before the command and may put its own `claude` first.
/// If the home screen cannot start, a plain prompt takes its place.
const PROMPT_SCRIPT: &str = r#"trap : INT
while :; do
  # a killed program may leave the tty raw and its terminal modes on
  stty sane 2>/dev/null; printf '\033[0m\033[?25h\033[?1049l\033[?2004l\033[?1000l\033[?1002l\033[?1003l\033[?1006l'
  # push what the last command left into the scrollback: an old screen must not look like a live one
  n=$(stty size 2>/dev/null | cut -d' ' -f1); i=0; n=$(( ${n:-50} * 2 ))
  while [ "$i" -lt "$n" ]; do printf '\n'; i=$((i+1)); done; printf '\033[H'
  rm -f "$3"
  if "$2" home --out "$3"; then
    [ -s "$3" ] || exit 0
    cmd=$(cat "$3")
  else
    printf '\n  master-agent: the home screen did not start. Type the command to run, then Enter\n\n> '
    IFS= read -r cmd || { r=$?; [ "$r" -gt 128 ] && continue; exit 0; }
    [ -n "$cmd" ] || continue
  fi
  "$1" -ic "$4$cmd"
  "$2" hook SessionEnd </dev/null
done"#;

fn user_shell() -> String {
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into())
}

fn default_master_argv(exe: &std::path::Path, choice: &std::path::Path, path_prefix: &str) -> Vec<String> {
    let shell = user_shell();
    vec!["/bin/sh".into(), "-c".into(), PROMPT_SCRIPT.into(), "master-agent".into(), shell, exe.display().to_string(), choice.display().to_string(), path_prefix.into()]
}

/// The shell text that puts the window's shim dir first on PATH again, to run right before the user's command: an interactive shell reads its rc
/// (`export PATH="$HOME/.local/bin:$PATH"`) after the PATH the window set, so a `claude` there would otherwise win over the shim. Empty for a
/// shell whose syntax is not known (the command then runs as the user wrote it; `master-agent doctor` shows the shim is not first).
fn path_prefix(shell: &str, shim: &std::path::Path) -> String {
    let dir = shim.display().to_string();
    match shell.rsplit('/').next().unwrap_or("") {
        "zsh" | "bash" | "sh" | "dash" | "ksh" => format!("export PATH='{}':\"$PATH\"; ", dir.replace('\'', r"'\''")),
        "fish" => format!("set -gx PATH '{}' $PATH; ", dir.replace('\\', r"\\").replace('\'', r"\'")),
        _ => String::new(),
    }
}

/// A `claude` first on the pane's PATH that gives the claude the typed command starts (an alias, a function, another folder's flags)
/// what a spawned one has: the window's hooks, the `master` MCP server and its allow rule (`claude-shim` below merges them into the
/// user's own `--settings` and keeps their own `--mcp-config`). Without this executable it is a plain pass-through.
fn make_shim(dir: &std::path::Path, exe: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let f = dir.join("claude");
    let q = format!("'{}'", exe.display().to_string().replace('\'', r"'\''"));
    std::fs::write(
        &f,
        format!(
            r#"#!/bin/sh
self=${{0%/*}}
real=
oldifs=$IFS; IFS=:
for d in $PATH; do
  [ "$d" = "$self" ] && continue
  [ -x "$d/claude" ] && [ ! -d "$d/claude" ] && {{ real="$d/claude"; break; }}
done
IFS=$oldifs
[ -n "$real" ] || {{ echo "claude: command not found" >&2; exit 127; }}
[ -x {q} ] && exec {q} claude-shim "$real" "$@"
exec "$real" "$@"
"#
        ),
    )?;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// `master-agent claude-shim <real claude> <claude's arguments>`: exec the real claude with the window's flags added
/// (ma_mcp::inject). Never fails to start claude: on any error it runs it with the arguments as given.
fn claude_shim(real: &str, args: &[String]) -> ! {
    let hooks = std::env::var("MASTER_AGENT_SETTINGS").ok().filter(|s| !s.is_empty());
    let args = match std::env::current_exe() {
        Ok(exe) => ma_guard::finish_args(ma_mcp::inject::inject_args(args, hooks.as_deref(), &exe)),
        Err(_) => args.to_vec(),
    };
    let e = std::os::unix::process::CommandExt::exec(std::process::Command::new(real).args(&args));
    eprintln!("claude: cannot start {real}: {e}");
    std::process::exit(127)
}

/// Spawn the master pane: `-- <cmd>` as given, or the prompt that asks for the claude command. Returns the pane id and the shim dir (to remove at the end).
fn spawn_master(m: &std::sync::Arc<Manager>, token: &str, claude: &[String], size: (u16, u16)) -> Result<(u32, Option<PathBuf>, bool)> {
    let ask = claude.is_empty();
    let shim = server::socket_dir().join(format!("shim-{}", std::process::id()));
    let mut argv = if ask {
        default_master_argv(&m.cfg.exe, &shim.join("home-choice"), &path_prefix(&user_shell(), &shim))
    } else {
        claude.to_vec()
    };
    // hooks tell the window exactly when the master works / waits (and give the transcript overlay its file)
    let is_claude = std::path::Path::new(&argv[0]).file_name().map_or(false, |n| n == "claude");
    if is_claude {
        // the window's hooks, the master MCP server and its allow rule, merged into the user's own --settings / --mcp-config
        let rest = ma_guard::finish_args(ma_mcp::inject::inject_args(&argv[1..], Some(&m.hook_settings()), &m.cfg.exe));
        argv.truncate(1);
        argv.extend(rest);
    }
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("MASTER_AGENT_TOKEN".into(), token.to_string());
    if ask {
        make_shim(&shim, &m.cfg.exe)?;
        env.insert("PATH".into(), format!("{}:{}", shim.display(), env.get("PATH").cloned().unwrap_or_else(|| "/usr/bin:/bin".into())));
        env.insert("MASTER_AGENT_SETTINGS".into(), m.hook_settings());
    }
    let cwd = std::env::current_dir()?.display().to_string();
    let pane = m
        .spawn(ma_proto::SpawnReq { name: "master".into(), argv, cwd, env, rows: Some(size.0), cols: Some(size.1), on_exit: None })
        .map_err(|e| anyhow::anyhow!("cannot start the master: {}", e.msg))?;
    Ok((pane.id, ask.then_some(shim), ask))
}

fn shared_colors(c: ma_core::palette::TermColors) -> std::sync::Arc<std::sync::RwLock<ma_core::palette::TermColors>> {
    std::sync::Arc::new(std::sync::RwLock::new(c))
}

/// What the master-pane child is told about the terminal: the colour support of the real one (TERM only differs from
/// xterm-256color when the real terminal has no 256 colours, so the child does not print more than it can show).
fn child_term_config(caps: &ma_ui::caps::Caps, get: &dyn Fn(&str) -> Option<String>) -> Config {
    use ma_ui::caps::Depth;
    let outer = get("TERM").unwrap_or_default();
    let colorterm = get("COLORTERM").map(|v| v.to_lowercase()).filter(|v| v == "truecolor" || v == "24bit");
    let term = (caps.depth == Depth::C16).then(|| if outer.contains("256color") { "xterm".to_string() } else { outer });
    Config { truecolor: caps.depth == Depth::True, colorterm, term, ..Config::default() }
}

fn ui(cli: Cli) -> Result<()> {
    let caps = match ma_ui::caps::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(2);
        }
    };
    let prefix = parse_prefix(&cli.prefix)?;
    let base = child_term_config(&caps, &|k| std::env::var(k).ok());
    let (m, sock, token) = boot_with(None, &cli.state_file, Config { colors: shared_colors(ma_ui::termprobe::probe()), ..base })?;
    let size = ratatui::crossterm::terminal::size().map(|(c, r)| (r.saturating_sub(2).max(5), c)).unwrap_or((24, 80));
    let (master, shim, ask) = spawn_master(&m, &token, &cli.claude, size)?;
    m.master.store(master, Ordering::SeqCst);
    let r = ma_ui::run(m, ma_ui::UiOpts { prefix, master, caps, col_pct: cli.master_pct.clamp(20, 80), ask_master: ask });
    let _ = std::fs::remove_file(&sock);
    if let Some(s) = shim {
        let _ = std::fs::remove_dir_all(s);
    }
    if let Some(f) = &cli.state_file {
        let _ = std::fs::remove_file(f);
    }
    r
}

// ---- the daemon: panes live here, the window is a client ---------------------------------------------------------

fn daemon_files() -> (PathBuf, PathBuf) {
    let d = server::socket_dir();
    (d.join("daemon.sock"), d.join("daemon.json"))
}

fn daemon(claude: Vec<String>) -> Result<()> {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN); // a closed window or a dropped ssh must not end the panes
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
    let (sock, state) = daemon_files();
    // the daemon was started from the window's terminal and has its environment (and its probed colours in MASTER_AGENT_COLORS)
    let mut base = match ma_ui::caps::from_env() {
        Ok(caps) => child_term_config(&caps, &|k| std::env::var(k).ok()),
        Err(_) => Config::default(),
    };
    if let Ok(v) = std::env::var("MASTER_AGENT_TRUECOLOR") {
        base.truecolor = v != "0";
    }
    if let Some(c) = std::env::var("MASTER_AGENT_COLORS").ok().and_then(|v| serde_json::from_str(&v).ok()) {
        base.colors = shared_colors(c);
    }
    let (m, sock, token) = boot_with(Some(sock), &Some(state.clone()), base)?;
    let (master, shim, ask) = spawn_master(&m, &token, &claude, (40, 120))?;
    m.master.store(master, Ordering::SeqCst);
    m.ask_master.store(ask, Ordering::SeqCst);
    m.spawn_state_ticker();
    while !STOP.load(Ordering::SeqCst) && !m.shutdown.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    m.shutdown.store(true, Ordering::SeqCst);
    // every pane gets SIGTERM at once (claude exits cleanly), then the daemon ends
    let handles: Vec<_> = m.panes().into_iter().map(|p| std::thread::spawn(move || p.kill(true))).collect();
    for h in handles {
        let _ = h.join();
    }
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_file(&state);
    if let Some(s) = shim {
        let _ = std::fs::remove_dir_all(s);
    }
    Ok(())
}

/// The daemon's socket and token if one answers; otherwise start one (detached, its own session) and wait for it.
fn ensure_daemon(claude: &[String], truecolor: bool, colors: &ma_core::palette::TermColors) -> Result<(PathBuf, String)> {
    let (_, state) = daemon_files();
    let alive = |state: &std::path::Path| -> Option<(PathBuf, String)> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(state).ok()?).ok()?;
        let (sock, token) = (PathBuf::from(v["sock"].as_str()?), v["token"].as_str()?.to_string());
        let mut s = UnixStream::connect(&sock).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        writeln!(s, "{}", json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": token})).ok()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok()?;
        (serde_json::from_str::<Value>(&line).ok()?["ok"] == true).then_some((sock, token))
    };
    if let Some(d) = alive(&state) {
        return Ok(d);
    }
    let dir = server::socket_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("daemon.log"))?;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.arg("serve");
    if !claude.is_empty() {
        c.arg("--").args(claude);
    }
    c.env("MASTER_AGENT_TRUECOLOR", if truecolor { "1" } else { "0" });
    if !colors.is_empty() {
        c.env("MASTER_AGENT_COLORS", serde_json::to_string(colors)?);
    }
    c.stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().context("cannot start the daemon")?;
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < end {
        if let Some(d) = alive(&state) {
            return Ok(d);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the daemon did not come up (see {})", dir.join("daemon.log").display())
}

fn attach_cmd(prefix: String, master_pct: u16, claude: Vec<String>) -> Result<()> {
    let caps = match ma_ui::caps::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERROR {e}");
            std::process::exit(2);
        }
    };
    let prefix = parse_prefix(&prefix)?;
    let truecolor = caps.depth == ma_ui::caps::Depth::True;
    let colors = ma_ui::termprobe::probe();
    let (sock, token) = ensure_daemon(&claude, truecolor, &colors)?;
    let a = ma_core::mirror::attach(&sock, &token, Config { truecolor, colors: shared_colors(colors), ..Config::default() }).map_err(|e| anyhow::anyhow!("{e}"))?;
    ma_ui::run(a.manager, ma_ui::UiOpts { prefix, master: a.master, caps, col_pct: master_pct.clamp(20, 80), ask_master: a.ask_master })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_master_shows_the_home_screen_first_and_never_starts_claude_itself() {
        std::env::set_var("SHELL", "/bin/fish");
        let a = default_master_argv(std::path::Path::new("/x/master-agent"), std::path::Path::new("/s/home-choice"), "PRE; ");
        assert_eq!(&a[..2], ["/bin/sh", "-c"]);
        assert!(a[2].contains("\"$2\" home --out \"$3\"") && a[2].contains("-ic \"$4$cmd\""), "{}", a[2]);
        assert_eq!(&a[4..], ["/bin/fish", "/x/master-agent", "/s/home-choice", "PRE; "]);
        std::env::set_var("SHELL", "");
        assert_eq!(default_master_argv(std::path::Path::new("/x"), std::path::Path::new("/y"), "")[4], "/bin/zsh");
        // what runs is only ever what the user chose (home screen or the fallback prompt): the script itself never names claude,
        // and the fallback prompt does not run an empty line
        let s = PROMPT_SCRIPT;
        assert!(!s.contains("claude"), "{s}");
        assert!(s.find("home --out").unwrap() < s.find("-ic").unwrap() && s.contains("[ -n \"$cmd\" ] || continue"), "{s}");
    }

    #[test]
    fn path_prefix_per_shell_and_quoting() {
        let shim = std::path::Path::new("/tmp/s/shim-1");
        for sh in ["/bin/zsh", "/usr/bin/bash", "sh", "/bin/dash", "/bin/ksh"] {
            assert_eq!(path_prefix(sh, shim), "export PATH='/tmp/s/shim-1':\"$PATH\"; ", "{sh}");
        }
        assert_eq!(path_prefix("/opt/homebrew/bin/fish", shim), "set -gx PATH '/tmp/s/shim-1' $PATH; ");
        for sh in ["/bin/tcsh", "/usr/bin/nu", "xonsh", ""] {
            assert_eq!(path_prefix(sh, shim), "", "an unknown shell gets no prefix: {sh}");
        }
        let odd = std::path::Path::new("/tmp/a'b c");
        assert_eq!(path_prefix("/bin/zsh", odd), r#"export PATH='/tmp/a'\''b c':"$PATH"; "#);
        assert_eq!(path_prefix("fish", odd), r"set -gx PATH '/tmp/a\'b c' $PATH; ");
        assert_eq!(path_prefix("fish", std::path::Path::new(r"/tmp/a\b")), r"set -gx PATH '/tmp/a\\b' $PATH; ");
    }
}
