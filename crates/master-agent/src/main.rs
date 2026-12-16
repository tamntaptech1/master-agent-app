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
    /// the master pane's command (default: your login shell, where you start claude yourself); everything after --
    #[arg(last = true)]
    claude: Vec<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the core and the control socket without a UI (tests, CI)
    Serve {
        #[arg(long)]
        headless: bool,
        #[arg(long)]
        sock: Option<PathBuf>,
        /// write {"sock","token","pid"} here (mode 0600)
        #[arg(long)]
        state_file: Option<PathBuf>,
    },
    /// Run by claude's hooks: forward the event (stdin JSON) to the pane's master-agent; never fails
    Hook { event: String },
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
    let sock = sock.unwrap_or_else(|| server::socket_dir().join(format!("{}.sock", std::process::id())));
    let token = random_token()?;
    let m = Manager::new(Config { sock: Some(sock.clone()), token: Some(token.clone()), truecolor, ..Config::default() });
    let listener = server::bind(&sock).with_context(|| format!("bind {}", sock.display()))?;
    server::serve(m.clone(), listener);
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

/// Never fails and never prints: a hook must not get in claude's way.
fn hook(event: String) {
    let _ = (|| -> Result<()> {
        let sock = std::env::var("MASTER_AGENT_SOCK")?;
        let pane: u32 = std::env::var("MASTER_AGENT_PANE")?.parse()?;
        let mut raw = String::new();
        std::io::stdin().read_to_string(&mut raw).ok();
        let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let mut s = UnixStream::connect(sock)?;
        s.set_read_timeout(Some(Duration::from_millis(500)))?;
        s.set_write_timeout(Some(Duration::from_millis(500)))?;
        writeln!(s, "{}", json!({"id": 0, "op": "hook", "pane": pane, "event": event, "payload": payload}))?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok();
        Ok(())
    })();
}

fn ctl(raw: String, sock: Option<PathBuf>) -> Result<()> {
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
    println!("{}", line.trim());
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Some(Cmd::Serve { headless, sock, state_file }) => {
            if !headless {
                bail!("serve without --headless arrives with the daemon (phase 5)");
            }
            serve(sock, state_file)
        }
        Some(Cmd::Hook { event }) => {
            hook(event);
            Ok(())
        }
        Some(Cmd::Ctl { json, sock }) => ctl(json, sock),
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

/// No `-- <cmd>`: the master pane says "please start claude code", then runs the user's interactive login shell in the current
/// directory; they type claude (or their alias, with their flags) themselves. Nothing here starts claude.
fn default_master_argv() -> Vec<String> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    vec!["/bin/sh".into(), "-c".into(), "printf 'please start claude code\\n\\n'; exec \"$0\" -l -i".into(), shell]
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
    let (m, sock, token) = boot(None, &cli.state_file, caps.depth == ma_ui::caps::Depth::True)?;
    let mut argv = if cli.claude.is_empty() { default_master_argv() } else { cli.claude.clone() };
    // hooks tell the window exactly when the master works / waits (and give the transcript overlay its file)
    let is_claude = std::path::Path::new(&argv[0]).file_name().map_or(false, |n| n == "claude");
    if is_claude && !argv.iter().any(|a| a == "--settings") {
        argv.insert(1, m.hook_settings());
        argv.insert(1, "--settings".into());
    }
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("MASTER_AGENT_TOKEN".into(), token);
    let (rows, cols) = ratatui::crossterm::terminal::size().map(|(c, r)| (r.saturating_sub(2).max(5), c)).unwrap_or((24, 80));
    let cwd = std::env::current_dir()?.display().to_string();
    let pane = m
        .spawn(ma_proto::SpawnReq { name: "master".into(), argv, cwd, env, rows: Some(rows), cols: Some(cols), on_exit: None })
        .map_err(|e| anyhow::anyhow!("cannot start the master: {}", e.msg))?;
    let r = ma_ui::run(m, ma_ui::UiOpts { prefix, master: pane.id, caps, col_pct: cli.master_pct.clamp(20, 80) });
    let _ = std::fs::remove_file(&sock);
    if let Some(f) = &cli.state_file {
        let _ = std::fs::remove_file(f);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_master_is_the_banner_then_the_login_shell_never_claude() {
        std::env::set_var("SHELL", "/bin/fish");
        let a = default_master_argv();
        assert_eq!(&a[..2], ["/bin/sh", "-c"]);
        assert!(a[2].starts_with("printf 'please start claude code") && a[2].ends_with("exec \"$0\" -l -i"), "{}", a[2]);
        assert_eq!(a[3], "/bin/fish");
        std::env::set_var("SHELL", "");
        assert_eq!(default_master_argv()[3], "/bin/zsh");
        std::env::remove_var("SHELL");
        assert_eq!(default_master_argv()[3], "/bin/zsh");
        assert!(!default_master_argv().iter().any(|x| x.contains("claude") && !x.contains("please start claude code")));
    }
}
