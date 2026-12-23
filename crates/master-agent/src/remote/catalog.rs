//! What the slash picker of the remote page offers: the built-in commands, and the custom commands and skills this pane's Claude Code
//! can run (its config folder, its project, its enabled plugins, and what its transcript says it listed). Only names and one-line
//! descriptions leave the Mac, redacted and cut.
use ma_master::worker_redact::redact;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DESC_CHARS: usize = 160;
const NAME_CHARS: usize = 80;
const MAX_ITEMS: usize = 500;
const FILE_BYTES: u64 = 64 * 1024;

/// Claude Code's own commands. `true`: it opens a menu in the terminal. Leaving or signing out is left out on purpose: the phone
/// may be the only way in.
/// Claude Code's own commands. The ones that end or move the session (exit, logout, login, stop, restart, desktop) are left out.
const BUILTIN: [(&str, &str, bool); 92] = [
    ("access", "Open read-only list of verification programs", true),
    ("add-dir", "Add a working folder", true),
    ("agents", "Manage agents", true),
    ("artifacts", "List your artifacts; attach, open, or copy links", true),
    ("auto-mode-setup", "Draft autoMode.environment entries from project and sessions", true),
    ("autocompact", "Set auto-compact window size or return to auto", true),
    ("autofix-pr", "Cloud session fixes PR CI failures and comments", false),
    ("background", "Detach session to run as background agent", false),
    ("big-bets", "Start cloud session to find high-value work", true),
    ("branch", "Branch the current conversation to try another direction", false),
    ("btw", "Ask a side question without adding to history", false),
    ("buddy", "Hatch or pick a virtual pet companion", true),
    ("bug", "Report a bug or share conversation", true),
    ("cd", "Move session to a new working directory", false),
    ("changelog", "Browse and search release notes per version", true),
    ("chrome", "Configure Claude in Chrome settings", true),
    ("clear", "Start a new conversation", false),
    ("color", "Set the prompt bar color for session", true),
    ("compact", "Summarize the conversation to free context", false),
    ("config", "Settings", true),
    ("context", "Show what fills the context", false),
    ("copy", "Copy the last answer on the Mac", false),
    ("cost", "Session cost and plan usage", true),
    ("diff", "Look at the uncommitted changes", true),
    ("doctor", "Check the installation", true),
    ("effort", "Set the effort level", true),
    ("export", "Export the conversation", true),
    ("fast", "Toggle fast mode on or off", false),
    ("feedback", "Send product feedback about Claude Code", true),
    ("focus", "Toggle focus view showing prompt, tool summary, response", false),
    ("fork", "Copy conversation into new background session", false),
    ("goal", "Set goal Claude pursues across turns", false),
    ("heapdump", "Write heap snapshot and memory breakdown for diagnostics", true),
    ("help", "Help", true),
    ("hooks", "View hooks", true),
    ("ide", "Manage IDE integrations and show status", true),
    ("import", "Import config from Codex, Gemini CLI, or Cursor", true),
    ("init", "Write a CLAUDE.md for this project", false),
    ("insights", "Generate HTML report analyzing recent sessions", false),
    ("install-github-app", "Install Claude GitHub App for a repository", true),
    ("install-slack-app", "Install the Claude Slack app via OAuth", true),
    ("keybindings", "Open your keyboard shortcuts file", true),
    ("list-agents", "List subagents and sessions Claude can message", true),
    ("mcp", "Manage MCP servers", true),
    ("memory", "Edit memory files", true),
    ("mobile", "Show QR code to download Claude mobile app", true),
    ("model", "Choose the model", true),
    ("notifications", "List session notifications, such as expiring login", true),
    ("output-style", "List or switch output styles", true),
    ("passes", "Share a free week of Claude Code", true),
    ("permissions", "Manage permissions", true),
    ("plan", "Have Claude write a plan before starting work", false),
    ("plugin", "Manage plugins", true),
    ("powerup", "Interactive lessons on Claude Code features", true),
    ("privacy-settings", "View or update privacy settings", true),
    ("project", "Set claude.ai Project for usage reports", true),
    ("radio", "Open Claude FM lo-fi radio in browser", true),
    ("rate-limit-options", "Show options when claude.ai usage limit blocks", true),
    ("recap", "Generate one-line summary of current session", false),
    ("reload-plugins", "Reload active plugins without restarting", false),
    ("reload-skills", "Re-scan skill directories for changes", false),
    ("remote-control", "Make session available for Remote Control", true),
    ("remote-env", "Choose default cloud environment for CLI sessions", true),
    ("rename", "Name this conversation", false),
    ("resume", "Resume another conversation", true),
    ("review", "Alias of /code-review; reviews diff, PR, or branch", false),
    ("rewind", "Go back to an earlier point", true),
    ("sandbox", "Toggle sandbox mode", true),
    ("schedule", "Create or manage cloud scheduled tasks", true),
    ("scroll-speed", "Adjust mouse wheel scroll speed", true),
    ("security-review", "Analyze branch changes for security vulnerabilities", false),
    ("skill-doctor", "Show context cost and usage of skills", true),
    ("skills", "List available skills", true),
    ("stats", "Alias for /usage", true),
    ("status", "Version, account and settings", true),
    ("statusline", "Configure the status line", true),
    ("stickers", "Check sticker availability", true),
    ("subtask", "Spawn forked background subagent for a task", false),
    ("tags", "Choose admin tags for usage reports", true),
    ("tasks", "Background tasks", true),
    ("team-onboarding", "Generate team onboarding guide from usage history", true),
    ("teleport", "Pull cloud session into this terminal", true),
    ("terminal-setup", "Install Shift+Enter newline keybinding", true),
    ("theme", "Choose the theme", true),
    ("tui", "Set terminal UI renderer and relaunch", true),
    ("ultrareview", "Run deep multi-agent cloud code review", false),
    ("upgrade", "Open upgrade page for higher plan", true),
    ("usage", "Plan usage limits", true),
    ("usage-credits", "Configure usage credits when hitting limits", true),
    ("voice", "Toggle voice dictation", true),
    ("web-setup", "Connect GitHub account for cloud sessions", true),
    ("workflows", "Open workflow progress view", true),
];

/// Where to look.
pub struct Places {
    pub config: PathBuf,
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub transcript: Option<PathBuf>,
}

impl Places {
    /// The transcript says the most (`<config>/projects/<slug>/<session>.jsonl`, and the folder in its records); before there is one,
    /// what the pane was started with.
    pub fn of(transcript: Option<&Path>, started_in: PathBuf, config: Option<PathBuf>) -> Places {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let from_path = transcript.and_then(|t| {
            let projects = t.parent()?.parent()?;
            (projects.file_name()? == "projects").then(|| projects.parent().map(Path::to_path_buf))?
        });
        Places {
            config: from_path.or(config).unwrap_or_else(|| home.join(".claude")),
            cwd: transcript.and_then(cwd_of).unwrap_or(started_in),
            home,
            transcript: transcript.map(Path::to_path_buf),
        }
    }
}

/// The folder the last records of a transcript were written in.
fn cwd_of(transcript: &Path) -> Option<PathBuf> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(transcript).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(FILE_BYTES))).ok()?;
    let mut data = vec![];
    f.read_to_end(&mut data).ok()?;
    String::from_utf8_lossy(&data).lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok()?["cwd"].as_str().map(PathBuf::from))
}

#[derive(Default)]
struct Front {
    name: Option<String>,
    description: Option<String>,
    hidden: bool,
}

/// The few keys of a markdown file's front matter that matter here; a `>` or `|` block is read as one line.
fn front(text: &str) -> (Front, &str) {
    let mut f = Front::default();
    let Some(rest) = text.strip_prefix("---") else { return (f, text) };
    let Some(end) = rest.find("\n---") else { return (f, text) };
    let mut lines = rest[..end].lines().peekable();
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':').filter(|(k, _)| !k.starts_with(char::is_whitespace)) else { continue };
        let mut value = value.trim().to_string();
        if value.is_empty() || value.starts_with(['>', '|']) {
            value.clear();
            while let Some(more) = lines.next_if(|l| l.starts_with(char::is_whitespace) || l.is_empty()) {
                value = format!("{value} {}", more.trim()).trim().to_string();
            }
        }
        let value = value.trim_matches(['"', '\'']).to_string();
        match key {
            "name" => f.name = Some(value),
            "description" => f.description = Some(value),
            "user-invocable" => f.hidden = value == "false",
            _ => {}
        }
    }
    (f, rest[end + 4..].trim_start_matches('-'))
}

struct List(BTreeMap<String, (String, &'static str, bool)>);

impl List {
    /// The first one of a name wins.
    fn add(&mut self, name: &str, description: &str, kind: &'static str, menu: bool) {
        let ok = !name.is_empty() && name.len() <= NAME_CHARS && name.chars().all(|c| c.is_alphanumeric() || "-_:.".contains(c));
        if ok && self.0.len() < MAX_ITEMS {
            let line: String = redact(description).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(DESC_CHARS).collect();
            self.0.entry(name.to_string()).or_insert((line, kind, menu));
        }
    }

    /// A command or skill file under `prefix`; `name` is what the folder or file name calls it.
    fn file(&mut self, path: &Path, prefix: &str, name: &str, kind: &'static str) {
        let Ok(meta) = std::fs::metadata(path) else { return };
        if !meta.is_file() || meta.len() > FILE_BYTES {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let (f, body) = front(&text);
        if f.hidden {
            return;
        }
        // without a description claude shows the first line; not through a link, which could point at any file
        let plain = !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
        let first = body.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).filter(|_| plain);
        let description = f.description.as_deref().or(first).unwrap_or("");
        let name = if kind == "skill" { f.name.as_deref().unwrap_or(name) } else { name };
        self.add(&format!("{prefix}{name}"), description, kind, false);
    }

    /// `dir/**/*.md`: a command in a sub-folder is `folder:name`.
    fn commands(&mut self, dir: &Path, prefix: &str, depth: u8) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if path.is_dir() && depth < 3 {
                self.commands(&path, &format!("{prefix}{name}:"), depth + 1);
            } else if let Some(stem) = name.strip_suffix(".md") {
                self.file(&path, prefix, stem, "command");
            }
        }
    }

    /// `dir/<name>/SKILL.md`
    fn skills(&mut self, dir: &Path, prefix: &str) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            self.file(&e.path().join("SKILL.md"), prefix, &e.file_name().to_string_lossy(), "skill");
        }
    }
}

fn json_file(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The folders from `cwd` up, short of the home folder: each may hold the project's `.claude`.
fn project_dirs<'a>(cwd: &'a Path, home: &'a Path) -> impl Iterator<Item = &'a Path> {
    cwd.ancestors().take_while(move |d| *d != home && d.parent().is_some())
}

fn plugins(list: &mut List, at: &Places) {
    let mut enabled: BTreeMap<String, bool> = BTreeMap::new();
    let mut files = vec![at.config.join("settings.json")];
    for d in project_dirs(&at.cwd, &at.home).collect::<Vec<_>>().into_iter().rev() {
        files.extend([d.join(".claude/settings.json"), d.join(".claude/settings.local.json")]);
    }
    for f in files {
        if let Some(m) = json_file(&f)["enabledPlugins"].as_object() {
            enabled.extend(m.iter().map(|(k, v)| (k.clone(), v.as_bool() != Some(false))));
        }
    }
    let installed = json_file(&at.config.join("plugins/installed_plugins.json"));
    for (id, entries) in installed["plugins"].as_object().into_iter().flatten() {
        if enabled.get(id) != Some(&true) {
            continue;
        }
        let here = |e: &&Value| e["projectPath"].as_str().is_none_or(|p| at.cwd.starts_with(p));
        let Some(path) = entries.as_array().and_then(|a| a.iter().find(here)).and_then(|e| e["installPath"].as_str()) else { continue };
        let prefix = format!("{}:", id.split('@').next().unwrap_or(id));
        list.commands(&Path::new(path).join("commands"), &prefix, 0);
        list.skills(&Path::new(path).join("skills"), &prefix);
    }
}

/// The skills the session itself listed (`skill_listing` records): the ones built into Claude Code and synced ones are nowhere else.
fn listed(list: &mut List, transcript: &Path) {
    use std::io::BufRead;
    let Ok(f) = std::fs::File::open(transcript) else { return };
    for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("\"skill_listing\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["attachment"]["type"] != "skill_listing" {
            continue;
        }
        for l in v["attachment"]["content"].as_str().unwrap_or("").lines() {
            if let Some(l) = l.strip_prefix("- ") {
                let (name, description) = l.split_once(": ").unwrap_or((l, ""));
                list.add(name, description, "skill", false);
            }
        }
    }
}

/// `[{n, d, k, menu?}]`, by name.
pub fn catalog(at: &Places) -> Vec<Value> {
    let mut list = List(BTreeMap::new());
    for (name, description, menu) in BUILTIN {
        list.add(name, description, "built-in", menu);
    }
    // nearest first: the project's own, then the person's, then plugins, then what only the session knows
    for d in project_dirs(&at.cwd, &at.home) {
        list.commands(&d.join(".claude/commands"), "", 0);
        list.skills(&d.join(".claude/skills"), "");
    }
    list.commands(&at.config.join("commands"), "", 0);
    list.skills(&at.config.join("skills"), "");
    plugins(&mut list, at);
    if let Some(t) = &at.transcript {
        listed(&mut list, t);
    }
    list.0
        .into_iter()
        .map(|(n, (d, k, menu))| {
            let mut v = json!({"n": n, "d": d, "k": k});
            if menu {
                v["menu"] = true.into();
            }
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, file: &str, text: &str) {
        let p = root.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn what_a_pane_can_run_is_found_and_only_names_and_descriptions_come_out() {
        let root = std::env::temp_dir().join(format!("ma-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, cwd) = (root.join("cfg"), root.join("home/proj/sub"));
        put(&config, "commands/ship.md", "---\ndescription: \"Ship it\"\n---\nbody");
        put(&config, "commands/git/sync.md", "# Sync the branch\nsteps");
        put(&config, "commands/dup.md", "---\ndescription: the person's\n---");
        put(&cwd.parent().unwrap(), ".claude/commands/dup.md", "---\ndescription: the project's\n---");
        put(&config, "skills/folder-name/SKILL.md", "---\nname: real-name\ndescription: >\n  Folded over\n  two lines. DB_PASSWORD=hunter2hunter2\n---\nsecret body");
        put(&config, "skills/quiet/SKILL.md", "---\nuser-invocable: false\n---");
        let plug = root.join("plug");
        put(&plug, "skills/s/SKILL.md", "---\ndescription: from a plugin\n---");
        put(&plug, "commands/c.md", "Plugin command");
        put(&config, "settings.json", r#"{"enabledPlugins": {"on@m": true, "off@m": false}}"#);
        put(&config, "plugins/installed_plugins.json", &json!({"plugins": {"on@m": [{"installPath": plug}], "off@m": [{"installPath": plug}], "gone@m": [{"installPath": root.join("nowhere")}]}}).to_string());
        put(&config, "projects/x/s.jsonl", &format!("{}\n{}\n", json!({"type": "attachment", "attachment": {"type": "skill_listing", "content": "- simplify: Tidy the change\n- real-name: listed again\n  a second line"}}), json!({"type": "user", "cwd": cwd})));
        let t = config.join("projects/x/s.jsonl");
        let mut at = Places::of(Some(&t), "/nowhere".into(), None);
        assert_eq!((&at.config, &at.cwd), (&config, &cwd), "both come from the transcript");
        at.home = root.join("home");
        let got = catalog(&at);
        let of = |n: &str| got.iter().find(|v| v["n"] == n).map(|v| v["d"].as_str().unwrap().to_string());
        assert_eq!(of("ship").as_deref(), Some("Ship it"));
        assert_eq!(of("git:sync").as_deref(), Some("Sync the branch"));
        assert_eq!(of("dup").as_deref(), Some("the project's"), "one entry a name, the nearest");
        assert_eq!(got.iter().filter(|v| v["n"] == "dup").count(), 1);
        assert!(of("real-name").unwrap().starts_with("Folded over two lines."));
        assert_eq!(of("on:s").as_deref(), Some("from a plugin"));
        assert_eq!(of("on:c").as_deref(), Some("Plugin command"));
        assert_eq!(of("simplify").as_deref(), Some("Tidy the change"));
        assert!(of("quiet").is_none() && of("off:s").is_none() && of("folder-name").is_none() && of("exit").is_none());
        assert_eq!(got.iter().find(|v| v["n"] == "model").unwrap()["menu"], true);
        let all = Value::from(got).to_string();
        assert!(!all.contains("hunter2") && !all.contains("secret body") && !all.contains(root.to_str().unwrap()), "no secret, no body, no path");
        // nothing there at all: the built-in ones
        let bare = catalog(&Places { config: root.join("no"), cwd: root.join("no"), home: root.clone(), transcript: None });
        assert_eq!(bare.len(), BUILTIN.len());
    }
}
