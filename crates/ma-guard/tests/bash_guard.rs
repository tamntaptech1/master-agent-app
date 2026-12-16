use ma_guard::bash::{self, parse, Scratch};
use ma_guard::master_guard::bash_hook;
use serde_json::json;

/// a folder that is not a scratch dir: the project
const PROJECT: &str = env!("CARGO_MANIFEST_DIR");

fn why(command: &str) -> Option<String> {
    bash::writes(command, &Scratch::new(Some(PROJECT), &[]))
}

#[test]
fn reads_and_scratch_writes_pass() {
    let ok = [
        "ls -la",
        "git status",
        "git status --short && git log --oneline | head -5",
        "git diff HEAD~1 > /tmp/x.patch",
        "git -C /some/repo log -3",
        "git branch",
        "git branch -a",
        "git branch --show-current",
        "git branch --list 'feat/*'",
        "git tag -l 'v*'",
        "git tag",
        "git stash list",
        "git worktree list",
        "git config --get user.name",
        "git fetch origin",
        "git log --grep='git commit' --oneline",
        "git show HEAD:README.md",
        "cat a.txt | grep foo > /dev/null 2>&1",
        "grep -rn 'x' . 2>&1 | head",
        "echo hi > /tmp/note.txt",
        "echo hi >> /private/tmp/note.txt",
        "cd /tmp && echo x > y",
        "mkdir -p /tmp/scratch/a && touch /tmp/scratch/a/f",
        "rm -rf /tmp/scratch",
        "cp README.md /tmp/copy.md",
        "ls >&2",
        "ls 2>&1",
        "echo x &> /dev/null",
        "echo \"a > b\"",
        "echo 'git commit -m x'",
        "echo git commit",
        "grep 'git push' log.txt",
        "# git commit -m x",
        "cat <<'EOF'\ngit commit -m x\nfoo > bar\nEOF",
        "cat <<EOF > /tmp/h.txt\nhello\nEOF",
        "[[ a > b ]] && echo yes",
        "(( x > 3 )) && echo big",
        "if [ -f x ]; then echo y; fi",
        "for f in *.rs; do wc -l $f; done",
        "find . -name '*.rs' | xargs grep foo",
        "find /tmp -name '*.o' -exec rm {} +",
        "find . -name '*.rs' -print",
        "sed -n '1,5p' file.rs",
        "sed 's/a/b/' file.rs > /tmp/out.rs",
        "perl -ne 'print if /x/' file",
        "curl -s https://example.com | jq .",
        "curl -o /tmp/f.json https://example.com",
        "wget -qO- https://example.com",
        "wget -O /tmp/f https://example.com",
        "tar tzf a.tgz",
        "tar czf /tmp/a.tgz src",
        "tar xzf /tmp/a.tgz -C /tmp/out",
        "unzip -l a.zip",
        "ps aux | grep claude",
        "echo $(date) > /tmp/d",
        "tee /tmp/x < /dev/null",
        "dd if=/dev/zero of=/tmp/z bs=1 count=1",
        "echo ok; echo fine",
        "true && false || echo no",
        "sudo -n ls /root",
        "env FOO=1 ls",
        "git rev-parse --show-toplevel",
        "git init /tmp/scratch-repo",
        "git clone https://example.com/r.git /tmp/clone",
        "xargs -n1 echo < list.txt",
        "",
    ];
    for c in ok {
        assert_eq!(why(c), None, "should pass: {c}");
    }
}

#[test]
fn git_writes_are_denied_in_every_form() {
    let deny = [
        "git commit -m x",
        "git commit",
        "git add .",
        "git push",
        "git push origin main --force",
        "git pull",
        "git merge feat/x",
        "git rebase main",
        "git cherry-pick abc",
        "git revert HEAD",
        "git reset --hard HEAD~1",
        "git reset HEAD file",
        "git checkout -b feat/x",
        "git checkout -- file.rs",
        "git switch main",
        "git restore file.rs",
        "git clean -fd",
        "git rm file.rs",
        "git mv a b",
        "git stash",
        "git stash pop",
        "git tag v1",
        "git tag -d v1",
        "git branch newb",
        "git branch -d old",
        "git branch -D old",
        "git branch -m a b",
        "git worktree add ../w feat",
        "git apply fix.patch",
        "git am x.patch",
        "git update-ref refs/heads/x HEAD",
        "git init",
        "git clone https://example.com/r.git",
        "git -C /x commit -m y",
        "git -c user.name=a commit -m y",
        "git --no-pager commit -m y",
        "git --git-dir=/x/.git commit -m y",
        "/usr/bin/git commit -m x",
        "env git commit -m x",
        "FOO=1 git commit -m x",
        "sudo git commit -m x",
        "time git commit -m x",
        "command git commit -m x",
        "nohup git push &",
        "cd x && git commit -m y",
        "ls; git commit -m y",
        "ls | git commit -F -",
        "echo $(git commit -m x)",
        "echo `git commit -m x`",
        "echo \"$(git commit -m x)\"",
        "(git commit -m x)",
        "{ git commit -m x; }",
        "if true; then git commit -m x; fi",
        "bash -c 'git commit -m x'",
        "sh -c \"git push\"",
        "zsh -lc 'cd d && git commit -m x'",
        "eval \"git push\"",
        "eval git commit -m x",
        "xargs git commit -m",
        "find . -name x -exec git add {} +",
        "git \\\ncommit -m x",
    ];
    for c in deny {
        let r = why(c);
        assert!(r.is_some(), "should be denied: {c}");
    }
    // a git write is a write whatever the folder
    let in_tmp = Scratch::new(Some("/tmp"), &[]);
    assert!(bash::writes("git commit -m x", &in_tmp).is_some());
}

#[test]
fn file_writes_are_denied() {
    let deny = [
        "echo x > file.txt",
        "echo x >> src/a.rs",
        "echo x >| file.txt",
        "echo x &> out.log",
        "echo x &>> out.log",
        "ls 2> err.txt",
        "cat a > b",
        "cat > file.rs",
        "cat <<EOF > file.rs\nx\nEOF",
        "cat <<'EOF' >file.rs\nx\nEOF",
        "echo x > \"$OUT\"",
        "echo x > $HOME/file",
        "echo x > ~/file",
        "echo x > ../elsewhere",
        "echo x > /tmp/../etc/hosts",
        "echo x > /etc/hosts",
        "echo x > /usr/local/x",
        "exec > log.txt",
        "ls >&log.txt",
        "ls | tee out.txt",
        "ls | tee -a out.txt",
        "sed -i '' 's/a/b/' f.rs",
        "sed -i.bak 's/a/b/' f.rs",
        "sed --in-place 's/a/b/' f.rs",
        "sed -Ei 's/a/b/' f.rs",
        "gsed -i s/a/b/ f.rs",
        "perl -pi -e 's/a/b/' f.rs",
        "perl -i.bak -pe 's/a/b/' f.rs",
        "rm file.rs",
        "rm -rf build",
        "rm -rf /tmp/../Users/x/y",
        "rmdir d",
        "mv a b",
        "mv /tmp/a b",
        "mv /tmp/a /Users/x/b",
        "cp a b",
        "cp /tmp/a ./b",
        "cp -r /tmp/a /Users/x/dest",
        "cp -t src a.rs",
        "install -m 755 a /usr/local/bin/a",
        "ln -s a b",
        "touch x",
        "mkdir newdir",
        "mkdir -p /Users/x/newdir",
        "truncate -s 0 f",
        "chmod +x run.sh",
        "chmod 600 /Users/x/key",
        "dd if=a of=b",
        "patch -p1 < fix.patch",
        "unzip a.zip",
        "unzip a.zip -d out",
        "tar xzf a.tgz",
        "tar -xf a.tar",
        "tar czf a.tgz src",
        "curl -o f.json https://example.com",
        "curl -sSo f.json https://example.com",
        "curl -O https://example.com/f.tgz",
        "wget https://example.com/f.tgz",
        "wget -O f https://example.com",
        "rsync -a src/ dest/",
        "vim file.rs",
        "nano file.rs",
        "find . -name '*.o' -delete",
        "find . -name '*.o' -exec rm {} +",
        "find . -name '*.o' -exec rm {} \\;",
        "find . -exec sed -i s/a/b/ {} +",
        "xargs rm < list",
        "ls | xargs rm",
        "ls | xargs -I{} mv {} dest/",
        "echo \"$(echo x > f)\"",
        "echo $(echo x > f)",
        "bash -c 'echo x > f'",
        "sh -c \"rm -rf build\"",
        "sh -c 'sh -c \"echo x > f\"'",
        "cd src && echo x > f",
    ];
    for c in deny {
        assert!(why(c).is_some(), "should be denied: {c}");
    }
}

#[test]
fn the_folder_the_command_runs_in_decides_relative_paths() {
    let in_tmp = Scratch::new(Some("/tmp/work"), &[]);
    assert_eq!(bash::writes("echo x > f.txt", &in_tmp), None);
    assert_eq!(bash::writes("sed -i s/a/b/ f.txt", &in_tmp), None);
    assert!(bash::writes("echo x > ../../etc/f", &in_tmp).is_some());
    let none = Scratch::new(None, &[]);
    assert!(bash::writes("echo x > f.txt", &none).is_some(), "unknown folder: relative paths are not trusted");
    assert_eq!(bash::writes("echo x > /tmp/f.txt", &none), None);
    let extra = Scratch::new(Some(PROJECT), &[std::path::PathBuf::from(PROJECT).join("target-scratch")]);
    assert_eq!(bash::writes("echo x > target-scratch/f", &extra), None);
}

#[test]
fn a_symlink_in_a_scratch_dir_that_points_into_the_project_is_the_project() {
    let d = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(PROJECT, d.path().join("link")).unwrap();
    let s = Scratch::new(Some(PROJECT), &[]);
    let inside = format!("echo x > {}/link/new.txt", d.path().display());
    assert!(bash::writes(&inside, &s).is_some(), "{inside}");
    let plain = format!("echo x > {}/new.txt", d.path().display());
    assert_eq!(bash::writes(&plain, &s), None, "{plain}");
}

#[test]
fn the_lexer_sees_commands_redirects_and_data() {
    let c = parse("A=1 ls -l 'a b' \"c d\" > out 2>&1 | wc; echo done");
    assert_eq!(c.len(), 3);
    assert_eq!(c[0].words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["A=1", "ls", "-l", "a b", "c d"]);
    assert_eq!(c[0].redirs.iter().map(|r| (r.op.as_str(), r.target.text.as_str())).collect::<Vec<_>>(), [(">", "out"), (">&", "1")]);
    assert_eq!(c[1].words[0].text, "wc");
    // heredoc bodies and comments are data; the command after the heredoc is a command
    let h = parse("cat <<EOF\nrm -rf /\nEOF\nls # git commit");
    assert_eq!(h.iter().map(|c| c.words[0].text.as_str()).collect::<Vec<_>>(), ["cat", "ls"]);
    // a $(..) is a command of its own and makes the word dynamic
    let d = parse("echo $(git log) \"x$HOME\"");
    assert!(d.iter().any(|c| c.words[0].text == "git"));
    assert!(d.iter().find(|c| c.words[0].text == "echo").unwrap().words[1].dynamic);
}

#[test]
fn the_hook_denies_with_exit_2_and_a_reason_the_model_can_act_on() {
    let input = |tool: &str, cmd: &str| json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"command": cmd}, "cwd": PROJECT}).to_string();
    let (code, msg) = bash_hook(&input("Bash", "git commit -m x"));
    assert_eq!(code, 2);
    assert!(msg.contains("master guard") && msg.contains("git commit") && msg.contains("worker_start"), "{msg}");
    let (code, msg) = bash_hook(&input("Bash", "echo x > f.txt"));
    assert_eq!((code, msg.contains("redirects output to f.txt")), (2, true), "{msg}");
    assert_eq!(bash_hook(&input("Bash", "git status")), (0, String::new()));
    assert_eq!(bash_hook(&input("Edit", "git commit")), (0, String::new()), "another tool is not this hook's");
    // what it cannot read it allows: the guard never breaks the shell
    for raw in ["", "not json", "{}", r#"{"tool_name":"Bash"}"#, r#"{"tool_name":"Bash","tool_input":{"command":5}}"#] {
        assert_eq!(bash_hook(raw), (0, String::new()), "{raw}");
    }
}
