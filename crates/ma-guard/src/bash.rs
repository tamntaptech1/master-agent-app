//! A best-effort reader of a Bash command for the master guard: which commands write files or write through git.
//!
//! It is a small shell lexer (quotes, `$(..)`, backticks, heredocs, redirections, `;` `&&` `||` `|` `&` and newlines) plus a table of
//! commands that write. It catches the usual forms, not every way a shell can write a file (`python -c`, `node -e`, a script
//! that is run); it is a guard against the master editing the project by habit, not a sandbox.
//!
//! Scratch dirs ([`Scratch`]: `/tmp`, `$TMPDIR`) may be written by redirects and by the file commands; git writes are never allowed.
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// holds an expansion (`$VAR`, `$(..)`, a backtick): its value is unknown
    pub dynamic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redir {
    pub op: String,
    pub target: Word,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    pub words: Vec<Word>,
    pub redirs: Vec<Redir>,
}

const MAX_DEPTH: usize = 6;

/// Index of the closer matching an opener (`start` is just after it); skips quotes and escapes. `c.len()` when there is none.
fn find_close(c: &[char], start: usize, open: char, close: char) -> usize {
    let (mut depth, mut i) = (1usize, start);
    while i < c.len() {
        match c[i] {
            '\\' => i += 1,
            '\'' if open != '`' => {
                i += 1;
                while i < c.len() && c[i] != '\'' {
                    i += 1;
                }
            }
            '"' if open != '`' => {
                i += 1;
                while i < c.len() && c[i] != '"' {
                    if c[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            ch if ch == close && open == close => return i,
            ch if ch == open => depth += 1,
            ch if ch == close => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    c.len()
}

struct Lex<'a> {
    c: &'a [char],
    out: &'a mut Vec<Cmd>,
    depth: usize,
    cur: Cmd,
    word: Option<Word>,
    pending: Option<String>,
    heredoc_next: Option<bool>,
    heredocs: Vec<(String, bool)>,
    /// inside [[ ... ]]: < and > compare strings
    in_dbracket: bool,
}

impl<'a> Lex<'a> {
    fn push(&mut self, ch: char) {
        self.word.get_or_insert_with(Word::default).text.push(ch);
    }
    fn mark_dynamic(&mut self) {
        self.word.get_or_insert_with(Word::default).dynamic = true;
    }
    fn end_word(&mut self) {
        let Some(w) = self.word.take() else { return };
        if let Some(tabs) = self.heredoc_next.take() {
            self.heredocs.push((w.text, tabs));
        } else if let Some(op) = self.pending.take() {
            self.cur.redirs.push(Redir { op, target: w });
        } else {
            if w.text == "[[" && self.cur.words.is_empty() && !w.dynamic {
                self.in_dbracket = true;
            } else if w.text == "]]" {
                self.in_dbracket = false;
            }
            self.cur.words.push(w);
        }
    }
    fn end_cmd(&mut self) {
        self.end_word();
        self.pending = None;
        self.heredoc_next = None;
        self.in_dbracket = false;
        let cur = std::mem::take(&mut self.cur);
        if !cur.words.is_empty() || !cur.redirs.is_empty() {
            self.out.push(cur);
        }
    }
    /// a nested command text ($(..), backticks, <(..)): its commands run too
    fn nested(&mut self, from: usize, to: usize) {
        if self.depth < MAX_DEPTH {
            let inner: String = self.c[from..to.min(self.c.len())].iter().collect();
            parse_into(&inner, self.out, self.depth + 1);
        }
        self.mark_dynamic();
    }

    /// after `$` at `i` (inside or outside double quotes); returns the new index
    fn dollar(&mut self, mut i: usize) -> usize {
        let n = self.c.len();
        match self.c.get(i + 1) {
            Some('(') if self.c.get(i + 2) == Some(&'(') => {
                let e = find_close(self.c, i + 2, '(', ')');
                self.mark_dynamic();
                (e + 1).min(n)
            }
            Some('(') => {
                let e = find_close(self.c, i + 2, '(', ')');
                self.nested(i + 2, e);
                (e + 1).min(n)
            }
            Some('{') => {
                let e = find_close(self.c, i + 2, '{', '}');
                self.mark_dynamic();
                (e + 1).min(n)
            }
            Some(ch) if ch.is_ascii_alphabetic() || *ch == '_' => {
                self.push('$');
                self.mark_dynamic();
                i += 1;
                while i < n && (self.c[i].is_ascii_alphanumeric() || self.c[i] == '_') {
                    self.push(self.c[i]);
                    i += 1;
                }
                i
            }
            Some(&ch) if matches!(ch, '?' | '!' | '#' | '@' | '*' | '$' | '-' | '0'..='9') => {
                self.push('$');
                self.push(ch);
                self.mark_dynamic();
                i + 2
            }
            _ => {
                self.push('$');
                i + 1
            }
        }
    }

    fn run(&mut self) {
        let c = self.c;
        let n = c.len();
        let mut i = 0;
        while i < n {
            let ch = c[i];
            match ch {
                ' ' | '\t' => {
                    self.end_word();
                    i += 1;
                }
                '\n' => {
                    self.end_cmd();
                    i += 1;
                    for (delim, tabs) in std::mem::take(&mut self.heredocs) {
                        while i < n {
                            let end = c[i..].iter().position(|&x| x == '\n').map_or(n, |p| i + p);
                            let line: String = c[i..end].iter().collect();
                            i = (end + 1).min(n);
                            if (if tabs { line.trim_start_matches('\t') } else { line.as_str() }) == delim {
                                break;
                            }
                        }
                    }
                }
                '\\' => {
                    match c.get(i + 1) {
                        Some('\n') | None => {}
                        Some(&x) => self.push(x),
                    }
                    i += 2;
                }
                '\'' => {
                    self.word.get_or_insert_with(Word::default);
                    i += 1;
                    while i < n && c[i] != '\'' {
                        self.push(c[i]);
                        i += 1;
                    }
                    i += 1;
                }
                '"' => {
                    self.word.get_or_insert_with(Word::default);
                    i += 1;
                    while i < n && c[i] != '"' {
                        match c[i] {
                            '\\' if i + 1 < n => {
                                if matches!(c[i + 1], '$' | '"' | '\\' | '`' | '\n') {
                                    if c[i + 1] != '\n' {
                                        self.push(c[i + 1]);
                                    }
                                } else {
                                    self.push('\\');
                                    self.push(c[i + 1]);
                                }
                                i += 2;
                            }
                            '$' => i = self.dollar(i),
                            '`' => {
                                let e = find_close(c, i + 1, '`', '`');
                                self.nested(i + 1, e);
                                i = e + 1;
                            }
                            x => {
                                self.push(x);
                                i += 1;
                            }
                        }
                    }
                    i += 1;
                }
                '$' if c.get(i + 1) == Some(&'\'') => {
                    // $'..': C-style escapes; the text is data
                    self.word.get_or_insert_with(Word::default);
                    i += 2;
                    while i < n && c[i] != '\'' {
                        if c[i] == '\\' {
                            i += 1;
                        }
                        if i < n {
                            self.push(c[i]);
                        }
                        i += 1;
                    }
                    i += 1;
                }
                '$' => i = self.dollar(i),
                '`' => {
                    let e = find_close(c, i + 1, '`', '`');
                    self.nested(i + 1, e);
                    i = e + 1;
                }
                '#' if self.word.is_none() => {
                    while i < n && c[i] != '\n' {
                        i += 1;
                    }
                }
                '(' if c.get(i + 1) == Some(&'(') && self.word.is_none() && self.cur.words.is_empty() => {
                    // ((arithmetic)): not a command
                    let e = find_close(c, i + 2, '(', ')');
                    i = (e + 1).min(n);
                    self.end_cmd();
                }
                '<' | '>' if self.in_dbracket => {
                    self.push(ch);
                    i += 1;
                }
                ';' | '|' | ')' | '(' => {
                    self.end_cmd();
                    i += 1;
                }
                '&' => {
                    if c.get(i + 1) == Some(&'>') {
                        self.end_word();
                        let (op, len) = if c.get(i + 2) == Some(&'>') { ("&>>", 3) } else { ("&>", 2) };
                        self.pending = Some(op.into());
                        i += len;
                    } else {
                        self.end_cmd();
                        i += 1;
                    }
                }
                '<' | '>' => {
                    // an fd number right before the operator (2>file) belongs to it
                    if self.word.as_ref().map_or(false, |w| !w.dynamic && !w.text.is_empty() && w.text.chars().all(|d| d.is_ascii_digit())) {
                        self.word = None;
                    } else {
                        self.end_word();
                    }
                    let rest = |s: &str| c[i..].iter().take(s.chars().count()).collect::<String>() == s;
                    if ch == '<' {
                        if rest("<<<") {
                            self.pending = Some("<<<".into());
                            i += 3;
                        } else if rest("<<") {
                            let tabs = c.get(i + 2) == Some(&'-');
                            self.heredoc_next = Some(tabs);
                            i += if tabs { 3 } else { 2 };
                        } else if rest("<(") {
                            let e = find_close(c, i + 2, '(', ')');
                            self.nested(i + 2, e);
                            i = e + 1;
                        } else if rest("<&") {
                            self.pending = Some("<&".into());
                            i += 2;
                        } else if rest("<>") {
                            self.pending = Some("<>".into());
                            i += 2;
                        } else {
                            self.pending = Some("<".into());
                            i += 1;
                        }
                    } else if rest(">(") {
                        let e = find_close(c, i + 2, '(', ')');
                        self.nested(i + 2, e);
                        i = e + 1;
                    } else {
                        let op = [">>", ">|", ">&"].into_iter().find(|o| rest(o)).unwrap_or(">");
                        self.pending = Some(op.into());
                        i += op.len();
                    }
                }
                x => {
                    self.push(x);
                    i += 1;
                }
            }
        }
        self.end_cmd();
    }
}

fn parse_into(src: &str, out: &mut Vec<Cmd>, depth: usize) {
    let c: Vec<char> = src.chars().collect();
    let mut lex = Lex { c: &c, out, depth, cur: Cmd::default(), word: None, pending: None, heredoc_next: None, heredocs: vec![], in_dbracket: false };
    lex.run();
}

/// The simple commands of `command` (nested ones included, in no particular order).
pub fn parse(command: &str) -> Vec<Cmd> {
    let mut out = vec![];
    parse_into(command, &mut out, 0);
    out
}

// ---- where a write may go ----------------------------------------------------------------------------------------------------

/// The places a master may write with Bash (redirects, file commands): temp dirs. Everything else is the project's.
#[derive(Debug, Clone)]
pub struct Scratch {
    pub dirs: Vec<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

const DEVICES: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty", "/dev/zero", "/dev/fd/1", "/dev/fd/2"];

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

impl Scratch {
    pub fn new(cwd: Option<&str>, extra: &[PathBuf]) -> Scratch {
        let mut dirs: Vec<PathBuf> = vec!["/tmp".into(), "/private/tmp".into()];
        if let Some(t) = std::env::var_os("TMPDIR").filter(|t| !t.is_empty()) {
            dirs.push(PathBuf::from(t));
        }
        dirs.extend(extra.iter().cloned());
        let dirs = dirs.iter().flat_map(|d| [d.clone(), canon(d)]).collect();
        Scratch { dirs, cwd: cwd.filter(|c| c.starts_with('/')).map(PathBuf::from), home: std::env::var_os("HOME").map(PathBuf::from) }
    }

    fn normalize(p: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for comp in p.components() {
            match comp {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                c => out.push(c.as_os_str()),
            }
        }
        out
    }

    /// May a write to `w` happen? A word with an expansion, a glob in a directory part, or a path that is not under a scratch dir: no.
    pub fn allows(&self, w: &Word) -> bool {
        if w.dynamic || w.text.is_empty() {
            return false;
        }
        if DEVICES.contains(&w.text.as_str()) {
            return true;
        }
        let t = w.text.as_str();
        let full = if t == "~" || t.starts_with("~/") {
            match &self.home {
                Some(h) => h.join(t.trim_start_matches('~').trim_start_matches('/')),
                None => return false,
            }
        } else if t.starts_with('/') {
            PathBuf::from(t)
        } else {
            match &self.cwd {
                Some(c) => c.join(t),
                None => return false,
            }
        };
        let full = Scratch::normalize(&full);
        if full.parent().map_or(false, |p| p.to_string_lossy().contains(['*', '?', '['])) {
            return false;
        }
        // the deepest part that exists is resolved (a symlink in /tmp that points into the project is the project)
        let mut existing = full.clone();
        let mut tail = vec![];
        while !existing.exists() {
            match existing.file_name() {
                Some(f) => tail.push(f.to_os_string()),
                None => break,
            }
            if !existing.pop() {
                break;
            }
        }
        let mut real = canon(&existing);
        for f in tail.iter().rev() {
            real.push(f);
        }
        self.dirs.iter().any(|d| real.starts_with(d))
    }
}

// ---- the rules ---------------------------------------------------------------------------------------------------------------

fn w(text: &str) -> Word {
    Word { text: text.into(), dynamic: false }
}

fn is_assignment(t: &str) -> bool {
    match t.find('=') {
        Some(p) if p > 0 => t[..p].chars().enumerate().all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())),
        _ => false,
    }
}

fn base(t: &str) -> &str {
    t.rsplit('/').next().unwrap_or(t)
}

/// words after the wrappers (sudo, env, VAR=x, if/then, timeout, xargs ...): (command name, its arguments, args come from stdin)
fn resolve(words: &[Word]) -> Option<(String, Vec<Word>, bool)> {
    let mut i = 0;
    let mut from_stdin = false;
    // options of a wrapper that take a value
    let takes_value = |cmd: &str, o: &str| match cmd {
        "sudo" | "doas" => matches!(o, "-u" | "-g" | "-U" | "-h" | "-p" | "-C" | "-D" | "-R" | "-T" | "-r" | "-t"),
        "env" => matches!(o, "-u" | "-S" | "-C" | "-P"),
        "nice" => o == "-n",
        "timeout" => matches!(o, "-k" | "-s"),
        "xargs" => matches!(o, "-I" | "-n" | "-P" | "-L" | "-s" | "-E" | "-d" | "-a" | "-J"),
        "ionice" => matches!(o, "-c" | "-n" | "-p"),
        _ => false,
    };
    loop {
        let t = words.get(i)?.text.as_str();
        if is_assignment(t) || matches!(t, "if" | "then" | "do" | "else" | "elif" | "while" | "until" | "!" | "{" | "}" | "time" | "exec" | "command" | "builtin" | "nohup") {
            i += 1;
            continue;
        }
        let b = base(t);
        if matches!(b, "sudo" | "doas" | "env" | "nice" | "timeout" | "xargs" | "ionice" | "stdbuf" | "caffeinate") {
            i += 1;
            while let Some(o) = words.get(i).map(|x| x.text.as_str()) {
                if o == "--" {
                    i += 1;
                    break;
                }
                if o.starts_with('-') && o.len() > 1 {
                    i += if takes_value(b, o) { 2 } else { 1 };
                } else if b == "env" && is_assignment(o) {
                    i += 1;
                } else {
                    break;
                }
            }
            if b == "timeout" {
                i += 1; // the duration
            }
            if b == "xargs" {
                from_stdin = true;
            }
            continue;
        }
        return Some((b.to_string(), words.get(i + 1..).unwrap_or(&[]).to_vec(), from_stdin));
    }
}

fn is_opt(a: &Word) -> bool {
    !a.dynamic && a.text.len() > 1 && a.text.starts_with('-')
}

/// Non-option words (everything after a lone `--` too).
fn operands(args: &[Word]) -> Vec<&Word> {
    let mut out = vec![];
    let mut rest = false;
    for a in args {
        if !rest && a.text == "--" && !a.dynamic {
            rest = true;
        } else if rest || !is_opt(a) {
            out.push(a);
        }
    }
    out
}

fn has_flag(args: &[Word], short: char, long: &str) -> bool {
    args.iter().take_while(|a| a.text != "--").any(|a| {
        !a.dynamic && ((a.text.starts_with("--") && (a.text == long || a.text.starts_with(&format!("{long}=")))) || (a.text.starts_with('-') && !a.text.starts_with("--") && a.text.contains(short)))
    })
}

/// value of an option: `-o v`, `-sSo v` (a short-flag cluster ending in it), `-ov` / `-O-`, `--output=v`, `--output v`
fn opt_value(args: &[Word], short: &str, long: &str) -> Option<Word> {
    let letter = short.chars().nth(1);
    for (i, a) in args.iter().enumerate() {
        let t = a.text.as_str();
        if !a.dynamic && t == "--" {
            break;
        }
        if t == short || (!long.is_empty() && t == long) {
            return args.get(i + 1).cloned();
        }
        if !long.is_empty() {
            if let Some(v) = t.strip_prefix(&format!("{long}=")) {
                return Some(Word { text: v.into(), dynamic: a.dynamic });
            }
        }
        if let Some(l) = letter {
            if t.starts_with('-') && !t.starts_with("--") && t.len() > 2 {
                let body = &t[1..];
                if body.chars().all(|c| c.is_ascii_alphabetic()) {
                    if body.ends_with(l) {
                        return args.get(i + 1).cloned();
                    }
                } else if let Some(p) = body.find(l) {
                    if body[..p].chars().all(|c| c.is_ascii_alphabetic()) && p + 1 < body.len() {
                        return Some(Word { text: body[p + 1..].into(), dynamic: a.dynamic });
                    }
                }
            }
        }
    }
    None
}

const GIT_GLOBAL_WITH_VALUE: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env", "--super-prefix"];

/// the reason a git command is a write, if it is
fn git_write(args: &[Word], s: &Scratch) -> Option<String> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        let t = a.text.as_str();
        if GIT_GLOBAL_WITH_VALUE.contains(&t) {
            i += 2;
        } else if t.starts_with('-') && !a.dynamic {
            i += 1;
        } else {
            break;
        }
    }
    let sub = args.get(i)?;
    if sub.dynamic {
        return Some("git with an unknown subcommand".into());
    }
    let rest = &args[i + 1..];
    let ops = operands(rest);
    let sub_t = sub.text.as_str();
    let write = |what: &str| Some(format!("git {what} changes the repository"));
    match sub_t {
        "commit" | "push" | "add" | "rm" | "mv" | "merge" | "rebase" | "cherry-pick" | "revert" | "am" | "apply" | "pull" | "reset" | "restore" | "checkout" | "switch" | "clean" | "commit-tree" | "update-ref"
        | "fast-import" | "filter-branch" | "gc" | "prune" | "replace" | "notes" | "bisect" => write(sub_t),
        "init" => {
            let dest = ops.first().map(|d| (*d).clone()).unwrap_or_else(|| w("."));
            (!s.allows(&dest)).then(|| format!("git init in {}", dest.text))
        }
        "clone" => {
            let dest = ops.get(1).map(|d| (*d).clone()).unwrap_or_else(|| w("."));
            (!s.allows(&dest)).then(|| format!("git clone into {}", dest.text))
        }
        "stash" => (!matches!(ops.first().map(|o| o.text.as_str()), Some("list" | "show"))).then(|| "git stash changes the working tree".to_string()),
        "tag" => {
            let read = has_flag(rest, 'l', "--list") || has_flag(rest, 'v', "--verify") || rest.iter().any(|a| a.text.starts_with("--contains") || a.text.starts_with("--points-at") || a.text.starts_with("--merged"));
            (!(ops.is_empty() || read)).then(|| "git tag creates or deletes a tag".to_string())
        }
        "branch" => {
            let modifies = has_flag(rest, 'd', "--delete") || has_flag(rest, 'D', "") || has_flag(rest, 'm', "--move") || has_flag(rest, 'M', "") || has_flag(rest, 'c', "--copy") || has_flag(rest, 'C', "")
                || rest.iter().any(|a| a.text.starts_with("--set-upstream") || a.text.starts_with("--unset-upstream") || a.text == "-u" || a.text == "--force" || a.text == "-f" || a.text.starts_with("--edit-description"));
            let listing = has_flag(rest, 'l', "--list");
            (modifies || (!ops.is_empty() && !listing)).then(|| "git branch creates or changes a branch".to_string())
        }
        "worktree" => (!matches!(ops.first().map(|o| o.text.as_str()), Some("list"))).then(|| "git worktree changes the worktrees".to_string()),
        "submodule" => matches!(ops.first().map(|o| o.text.as_str()), Some("add" | "update" | "init" | "sync" | "deinit" | "absorbgitdirs")).then(|| "git submodule changes the checkout".to_string()),
        _ => None,
    }
}

/// The reason `cmd` (one simple command) is a write; None when it is not one.
fn judge(cmd: &Cmd, s: &Scratch, depth: usize) -> Option<String> {
    for r in &cmd.redirs {
        let writes = matches!(r.op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>" | "<>" | ">&");
        if !writes {
            continue;
        }
        if r.op == ">&" && (r.target.text == "-" || (!r.target.text.is_empty() && r.target.text.chars().all(|d| d.is_ascii_digit()))) {
            continue; // 2>&1, >&2, >&-: a file descriptor, not a file
        }
        if !s.allows(&r.target) {
            return Some(format!("redirects output to {}", r.target.text));
        }
    }
    let (name, args, from_stdin) = resolve(&cmd.words)?;
    judge_command(&name, &args, from_stdin, s, depth)
}

fn first_bad(paths: impl IntoIterator<Item = Word>, s: &Scratch, from_stdin: bool, what: &str) -> Option<String> {
    let mut paths: Vec<Word> = paths.into_iter().collect();
    if from_stdin {
        paths.push(Word { text: "(from stdin)".into(), dynamic: true });
    }
    paths.iter().find(|p| !s.allows(p)).map(|p| format!("{what} {}", p.text))
}

fn cwd_word(s: &Scratch) -> Word {
    match &s.cwd {
        Some(c) => w(&c.to_string_lossy()),
        None => Word { text: "(unknown folder)".into(), dynamic: true },
    }
}

fn judge_command(name: &str, args: &[Word], from_stdin: bool, s: &Scratch, depth: usize) -> Option<String> {
    let ops = || operands(args).into_iter().cloned().collect::<Vec<Word>>();
    let last = || operands(args).last().map(|x| (*x).clone());
    match name {
        "git" => git_write(args, s),
        "rm" | "rmdir" | "unlink" | "touch" | "mkdir" | "truncate" | "shred" | "mkfifo" | "mknod" | "vi" | "vim" | "nvim" | "nano" | "emacs" | "ed" | "ex" | "pico" | "micro" | "tee" => {
            first_bad(ops(), s, from_stdin, "writes")
        }
        "chmod" | "chown" | "chgrp" => first_bad(ops().into_iter().skip(1), s, from_stdin, "changes"),
        "mv" => first_bad(ops(), s, from_stdin, "moves"),
        "cp" | "install" | "ln" | "rsync" | "ditto" => {
            let dest = opt_value(args, "-t", "--target-directory").or_else(last);
            first_bad(dest, s, from_stdin, "writes")
        }
        "dd" => first_bad(args.iter().filter_map(|a| a.text.strip_prefix("of=").map(|p| Word { text: p.into(), dynamic: a.dynamic })), s, false, "writes"),
        "sed" | "gsed" => has_flag(args, 'i', "--in-place").then(|| first_bad(ops(), s, from_stdin, "edits in place")).flatten(),
        "perl" => {
            let inplace = args.iter().take_while(|a| a.text != "--").any(|a| a.text.starts_with('-') && !a.text.starts_with("--") && a.text.contains('i') && !a.text.contains('e'))
                || args.iter().any(|a| a.text.starts_with("-i"));
            inplace.then(|| first_bad(ops(), s, from_stdin, "edits in place")).flatten()
        }
        "patch" => first_bad(ops().into_iter().chain(std::iter::once(cwd_word(s))), s, from_stdin, "patches"),
        "unzip" => {
            if has_flag(args, 'l', "") || has_flag(args, 'p', "") || has_flag(args, 't', "") {
                None
            } else {
                let dest = opt_value(args, "-d", "").unwrap_or_else(|| cwd_word(s));
                first_bad([dest], s, false, "extracts into")
            }
        }
        "tar" | "bsdtar" => {
            let old = args.first().filter(|a| !a.text.starts_with('-')).map(|a| format!("-{}", a.text));
            let cluster: String = old.into_iter().chain(args.iter().take_while(|a| a.text.starts_with('-') && !a.text.starts_with("--")).map(|a| a.text.clone())).collect::<String>();
            let long = |l: &str| args.iter().any(|a| a.text == l);
            if cluster.contains('x') || long("--extract") || long("--get") {
                let dest = opt_value(args, "-C", "--directory").unwrap_or_else(|| cwd_word(s));
                first_bad([dest], s, false, "extracts into")
            } else if cluster.contains('c') || long("--create") {
                let f = opt_value(args, "-f", "--file").or_else(|| args.iter().skip(1).find(|a| !a.text.starts_with('-')).cloned());
                f.filter(|f| f.text != "-").and_then(|f| first_bad([f], s, false, "writes"))
            } else {
                None
            }
        }
        "curl" => {
            let mut paths = vec![];
            if let Some(o) = opt_value(args, "-o", "--output") {
                paths.push(o);
            }
            if has_flag(args, 'O', "--remote-name") || has_flag(args, 'J', "--remote-header-name") {
                paths.push(opt_value(args, "", "--output-dir").unwrap_or_else(|| cwd_word(s)));
            }
            paths.retain(|p| p.text != "-");
            first_bad(paths, s, false, "downloads to")
        }
        "wget" => {
            let o = opt_value(args, "-O", "--output-document");
            match o {
                Some(f) if f.text == "-" => None,
                Some(f) => first_bad([f], s, false, "downloads to"),
                None => first_bad([opt_value(args, "-P", "--directory-prefix").unwrap_or_else(|| cwd_word(s))], s, false, "downloads to"),
            }
        }
        "find" => {
            let roots: Vec<Word> = args.iter().take_while(|a| !a.text.starts_with('-') && !matches!(a.text.as_str(), "(" | "!")).cloned().collect();
            if args.iter().any(|a| a.text == "-delete") {
                if let Some(bad) = first_bad(if roots.is_empty() { vec![cwd_word(s)] } else { roots.clone() }, s, false, "deletes under") {
                    return Some(bad);
                }
            }
            let mut i = 0;
            while i < args.len() {
                if matches!(args[i].text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    let end = args[i + 1..].iter().position(|a| a.text == ";" || a.text == "+").map_or(args.len(), |p| i + 1 + p);
                    let found = roots.first().cloned().unwrap_or_else(|| cwd_word(s));
                    let mapped: Vec<Word> = args[i + 1..end].iter().map(|a| if a.text == "{}" { found.clone() } else { a.clone() }).collect();
                    if let Some((n, a, _)) = resolve(&mapped) {
                        if let Some(r) = judge_command(&n, &a, false, s, depth) {
                            return Some(r);
                        }
                    }
                    i = end;
                }
                i += 1;
            }
            None
        }
        "sh" | "bash" | "zsh" | "dash" | "ksh" => {
            let at = args.iter().position(|a| a.text.starts_with('-') && !a.text.starts_with("--") && a.text.contains('c'))?;
            let script = args.get(at + 1)?;
            if script.dynamic || depth >= MAX_DEPTH {
                return None;
            }
            check_depth(&script.text, s, depth + 1)
        }
        "eval" => {
            if depth >= MAX_DEPTH {
                return None;
            }
            check_depth(&args.iter().map(|a| a.text.as_str()).collect::<Vec<_>>().join(" "), s, depth + 1)
        }
        _ => None,
    }
}

/// `cd dir` / `pushd dir`: the folder the following commands run in (None inside: unknown, relative paths are then not trusted).
fn cd_target(cmd: &Cmd, s: &Scratch) -> Option<Option<PathBuf>> {
    let (name, args, _) = resolve(&cmd.words)?;
    if !matches!(name.as_str(), "cd" | "pushd") {
        return None;
    }
    let to = operands(&args).first().map(|w| (*w).clone());
    let Some(to) = to else { return Some(s.home.clone()) };
    if to.dynamic || to.text == "-" {
        return Some(None);
    }
    let t = to.text.as_str();
    let full = if t == "~" || t.starts_with("~/") {
        s.home.as_ref().map(|h| h.join(t.trim_start_matches('~').trim_start_matches('/')))
    } else if t.starts_with('/') {
        Some(PathBuf::from(t))
    } else {
        s.cwd.as_ref().map(|c| c.join(t))
    };
    Some(full.map(|p| Scratch::normalize(&p)))
}

fn check_depth(command: &str, s: &Scratch, depth: usize) -> Option<String> {
    let mut here = s.clone();
    for c in parse(command) {
        if let Some(r) = judge(&c, &here, depth) {
            return Some(r);
        }
        if let Some(to) = cd_target(&c, &here) {
            here.cwd = to;
        }
    }
    None
}

/// The reason `command` writes a file or changes a git repository (outside the scratch dirs); None when it does not.
pub fn writes(command: &str, s: &Scratch) -> Option<String> {
    check_depth(command, s, 0)
}
