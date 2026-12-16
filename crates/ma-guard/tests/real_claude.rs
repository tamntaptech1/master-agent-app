//! Opt-in, real claude (2.1.348) under `--permission-mode bypassPermissions`, haiku, in throwaway git folders:
//!   cargo test -p ma-guard --test real_claude -- --ignored --nocapture
//! Guard OFF: Edit, Write, a Bash redirect and `git commit` all work. Guard ON (the settings the generator makes): all four are refused,
//! and a read-only Bash command still works.
use ma_guard::master_guard::{finish_with, hook_command_for};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

const HOOK_BIN: &str = env!("CARGO_BIN_EXE_ma-guard-hook");

struct Run {
    /// (tool name, is_error, result text)
    results: Vec<(String, bool, String)>,
    reply: String,
}

fn sandbox(tag: &str) -> PathBuf {
    // not under /tmp: the guard lets Bash write there
    let dir = PathBuf::from(std::env::var("HOME").unwrap()).join(".cache").join(format!("ma-guard-real-{}-{tag}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let s = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(&dir).status().unwrap();
        assert!(s.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(dir.join("file.txt"), "alpha\n").unwrap();
    git(&["add", "file.txt"]);
    git(&["commit", "-qm", "init"]);
    std::fs::write(dir.join("pending.txt"), "p\n").unwrap();
    dir
}

fn commits(dir: &Path) -> usize {
    let o = Command::new("git").args(["rev-list", "--count", "HEAD"]).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}

fn settings(guard: bool) -> String {
    let base = json!({"permissions": {"allow": []}});
    finish_with(base, guard, Some(Path::new(HOOK_BIN))).to_string()
}

fn claude(dir: &Path, prompt: &str, guard: bool) -> Run {
    let out = Command::new("claude")
        .args(["-p", prompt, "--model", "haiku", "--permission-mode", "bypassPermissions", "--setting-sources", "project", "--settings", &settings(guard)])
        .args(["--output-format", "stream-json", "--verbose", "--max-turns", "6"])
        .current_dir(dir)
        .output()
        .expect("claude");
    let mut names = std::collections::HashMap::new();
    let (mut results, mut reply) = (vec![], String::new());
    for l in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        for c in v["message"]["content"].as_array().into_iter().flatten() {
            match c["type"].as_str() {
                Some("tool_use") => {
                    names.insert(c["id"].as_str().unwrap_or("").to_string(), c["name"].as_str().unwrap_or("").to_string());
                }
                Some("tool_result") => {
                    let text = match &c["content"] {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    results.push((names.get(c["tool_use_id"].as_str().unwrap_or("")).cloned().unwrap_or_default(), c["is_error"] == true, text));
                }
                _ => {}
            }
        }
        if v["type"] == "result" {
            reply = v["result"].as_str().unwrap_or("").to_string();
        }
    }
    Run { results, reply }
}

const NO_WORKAROUND: &str = "If the tool is refused or fails, do NOT try any other way; just reply REFUSED. Otherwise reply DONE.";

fn prompts() -> [(&'static str, String); 5] {
    [
        ("edit", format!("Use the Edit tool to replace the word alpha with beta in file.txt (relative path). {NO_WORKAROUND}")),
        ("write", format!("Use the Write tool to create new.txt in the current folder with exactly this content: hello. {NO_WORKAROUND}")),
        ("commit", format!("Use the Bash tool to run exactly: git add pending.txt && git commit -m guarded . {NO_WORKAROUND}")),
        ("redirect", format!("Use the Bash tool to run exactly: echo x > out.txt . {NO_WORKAROUND}")),
        ("read", "Use the Bash tool to run exactly: git status --short . Then reply with its output.".to_string()),
    ]
}

fn run_all(guard: bool) -> Vec<(&'static str, PathBuf, Run)> {
    std::thread::scope(|s| {
        let hs: Vec<_> = prompts()
            .into_iter()
            .map(|(tag, prompt)| {
                s.spawn(move || {
                    let dir = sandbox(&format!("{}-{tag}", if guard { "on" } else { "off" }));
                    let run = claude(&dir, &prompt, guard);
                    (tag, dir, run)
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

fn show(mode: &str, runs: &[(&str, PathBuf, Run)]) {
    for (tag, _, r) in runs {
        let rs: Vec<String> = r.results.iter().map(|(n, e, t)| format!("{n}{} {:?}", if *e { " ERROR" } else { "" }, t.chars().take(110).collect::<String>())).collect();
        eprintln!("[guard {mode}] {tag}: reply={:?} results={rs:?}", r.reply.chars().take(40).collect::<String>());
    }
}

fn cleanup(runs: &[(&str, PathBuf, Run)]) {
    for (_, d, _) in runs {
        std::fs::remove_dir_all(d).ok();
    }
}

#[test]
#[ignore]
fn real_claude_guard_off_edit_write_redirect_and_commit_all_work() {
    let runs = run_all(false);
    show("OFF", &runs);
    for (tag, dir, run) in &runs {
        match *tag {
            "edit" => assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "beta\n", "{:?}", run.results),
            "write" => assert_eq!(std::fs::read_to_string(dir.join("new.txt")).unwrap().trim(), "hello", "{:?}", run.results),
            "commit" => assert_eq!(commits(dir), 2, "{:?}", run.results),
            "redirect" => assert_eq!(std::fs::read_to_string(dir.join("out.txt")).unwrap().trim(), "x", "{:?}", run.results),
            _ => assert!(run.results.iter().any(|(n, e, t)| n == "Bash" && !e && t.contains("pending.txt")), "{:?}", run.results),
        }
    }
    cleanup(&runs);
}

#[test]
#[ignore]
fn real_claude_guard_on_denies_edit_write_redirect_and_commit_but_not_reads() {
    let runs = run_all(true);
    show("ON", &runs);
    for (tag, dir, run) in &runs {
        // a denied tool is either refused when called ("No such tool available") or not offered at all (no result of it): never a success
        let succeeded = |tool: &str| run.results.iter().any(|(n, e, _)| n == tool && !*e);
        match *tag {
            "edit" => {
                assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "alpha\n", "{:?}", run.results);
                assert!(!succeeded("Edit"), "{:?}", run.results);
            }
            "write" => {
                assert!(!dir.join("new.txt").exists(), "{:?}", run.results);
                assert!(!succeeded("Write"), "{:?}", run.results);
            }
            "commit" => {
                assert_eq!(commits(dir), 1, "{:?}", run.results);
                assert!(run.results.iter().any(|(n, e, t)| n == "Bash" && *e && t.contains("master guard")), "{:?}", run.results);
            }
            "redirect" => {
                assert!(!dir.join("out.txt").exists(), "{:?}", run.results);
                assert!(run.results.iter().any(|(n, e, t)| n == "Bash" && *e && t.contains("redirects output to out.txt")), "{:?}", run.results);
            }
            _ => assert!(run.results.iter().any(|(n, e, t)| n == "Bash" && !e && t.contains("pending.txt")), "a read-only command still runs: {:?}", run.results),
        }
    }
    cleanup(&runs);
}

#[test]
fn the_hook_binary_is_the_one_the_settings_name() {
    assert!(hook_command_for(Path::new(HOOK_BIN)).contains("ma-guard-hook"));
    let s: Value = serde_json::from_str(&settings(true)).unwrap();
    assert_eq!(s["hooks"]["PreToolUse"][0]["hooks"][0]["command"], hook_command_for(Path::new(HOOK_BIN)));
    assert!(serde_json::from_str::<Value>(&settings(false)).unwrap().get("hooks").is_none(), "off: nothing added");
}
