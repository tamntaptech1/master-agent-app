// NOTE: every key, token and password in this file is a made-up fixture that only has the SHAPE of a secret (to test redaction); none is real.
use ma_guard::redact::{excerpt, one_line, redact, redact_skill, Redacting, EVENT_TEXT_CHARS};
use ma_proto::tool::{CallCtx, HookReply, Role, ToolLayer, ToolOut};
use serde_json::{json, Value};

fn no_leak(out: &str, leaks: &[&str]) {
    for l in leaks {
        assert!(!out.contains(l), "{l} leaked in: {out}");
    }
}

/// skill: test_inbox.test_secret_like_text_is_redacted
#[test]
fn skill_case_secret_like_text() {
    let secrets = [
        "ghp_a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2", "AKIAABCDEFGHIJ234567", "hunter2pass", "sk-ant-Zx9Zx9Zx9Zx9Zx9Zx9Zx9Zx9", "xoxb-1234567890-abcdef",
        "9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f", "Qm9vZ2xlQXBpS2V5MTIzNDU2Nzg5MGFiY2RlZg", "dbHunter7", "ghTok3n", "oaiK3y",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "s3same", "colonPw9", "S3cretPw", "eyJhbGciOi.payload.sig",
    ];
    let typed = format!(
        "push with {} and {}, password={}, key {} slack {} sha {} b64 {} env DB_PASSWORD={} GITHUB_TOKEN={} OPENAI_API_KEY={} AWS_SECRET_ACCESS_KEY={} my password is {} pass: {} auth bearer {} \
         -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY----- ",
        secrets[0], secrets[1], secrets[2], secrets[3], secrets[4], secrets[5], secrets[6], secrets[7], secrets[8], secrets[9], secrets[10], secrets[11], secrets[12], secrets[14]
    );
    for out in [redact_skill(&typed), redact(&typed)] {
        no_leak(&out, &secrets);
        no_leak(&out, &["MIIEowIBAAKCAQEA"]);
        assert!(out.contains("password=[redacted]") && out.contains("DB_PASSWORD=[redacted]"), "{out}");
    }
    let url = "db postgres://admin:dbHunter7x@db.local/app keep 6f1c2d3e-aaaa-bbbb-cccc-1234567890ab /Users/x/Library/Application Support/Claude/side-notes";
    assert_eq!(redact(url), "db postgres://admin:[redacted]@db.local/app keep 6f1c2d3e-aaaa-bbbb-cccc-1234567890ab /Users/x/Library/Application Support/Claude/side-notes", "ids and paths stay");
}

/// skill: test_inbox headers/flags/urls, test_worker_tmux RedactionTest
#[test]
fn skill_case_headers_flags_and_urls() {
    let text = "ran curl -H \"Authorization: Token s3cr3tTokenValue\" and -H \"Authorization: abc123zzz\" https://x.test/cb?access_token=Zq81hello9&x=1 --token=hunter2hunter2 --password hunter3hunter3 -u admin:pa55w0rdvalue";
    let out = redact(text);
    no_leak(&out, &["s3cr3tTokenValue", "abc123zzz", "Zq81hello9", "hunter2hunter2", "hunter3hunter3", "pa55w0rdvalue"]);
    assert!(out.contains("ran curl"), "{out}");

    for s in [
        "Authorization: Bearer abcdef1234567890",
        "curl -H \"Authorization: Token s3cr3tTokenValue\"",
        "https://x.test/cb?access_token=Zq81hello9&x=1",
        "run --token=hunter2hunter2 now",
        "run --token hunter3hunter3 now",
        "curl -u admin:pa55w0rdvalue https://h",
    ] {
        let out = redact(s);
        assert!(out.contains("[redacted]"), "{s} -> {out}");
        no_leak(&out, &["abcdef1234567890", "s3cr3tTokenValue", "Zq81hello9", "hunter2hunter2", "hunter3hunter3", "pa55w0rdvalue"]);
    }
}

/// skill: test_worker_run.test_the_report_is_redacted_and_bounded
#[test]
fn skill_case_a_secret_at_the_start_of_a_long_text() {
    let out = redact(&format!("password=hunter2hunter2 {}", "word ".repeat(2000)));
    no_leak(&out, &["hunter2"]);
    assert!(out.starts_with("password=[redacted] word"));
}

#[test]
fn a_flag_followed_by_another_flag_keeps_it() {
    assert_eq!(redact("run --token --verbose now"), "run --token --verbose now");
    assert_eq!(redact("git status"), "git status");
    assert_eq!(redact("cargo test -p ma-notes -- --nocapture"), "cargo test -p ma-notes -- --nocapture");
}

#[test]
fn private_key_blocks_p8_pem_pgp_and_cut_off_ones() {
    let p8 = "-----BEGIN PRIVATE KEY-----\nMIGTAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBHkwdwIBAQQgAbCdEfGh\nIjKlMnOpQrStUvWxYz0123456789abcdefghijklmnopqrstuvwxyzAB==\n-----END PRIVATE KEY-----\n";
    let out = redact(&format!("key file AuthKey_X.p8:\n{p8}done"));
    assert_eq!(out, "key file AuthKey_X.p8:\n[redacted]\ndone");
    let pem = "before -----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIAbCdEf\n-----END EC PRIVATE KEY----- after";
    assert_eq!(redact(pem), "before [redacted] after");
    let pgp = "x -----BEGIN PGP PRIVATE KEY BLOCK-----\nlQdGBF9abc\n=abcd\n-----END PGP PRIVATE KEY BLOCK----- y";
    assert_eq!(redact(pgp), "x [redacted] y");
    // the screen was cut in the middle of the block: everything after BEGIN goes
    let cut = "head\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\nmore text";
    assert_eq!(redact(cut), "head\n[redacted]");
    // a public certificate is not a secret
    assert!(redact("-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----").contains("BEGIN CERTIFICATE"));
}

#[test]
fn the_body_of_a_key_whose_header_scrolled_away_is_redacted_but_paths_are_not() {
    let body = "MIGTAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBHkwdwIBAQQgAbCdEfGhIjKl\nMnOpQrStUvWxYz0123456789abcdefghijklmnopqrstuvwxyzABCD+/ef==\n";
    let out = redact(&format!("$ cat k\n{body}$ ls"));
    assert_eq!(out, "$ cat k\n[redacted]\n[redacted]\n$ ls");
    let path = "/Users/x/Library/Application/Support/Claude/side/session/notes12345\n";
    assert_eq!(redact(path), path);
    let words = "thequickbrownfoxjumpsoverthelazydogthequickbrownfoxjumpsoverthelazydog\n"; // no digit, no capital
    assert_eq!(redact(words), words);
}

#[test]
fn more_token_shapes() {
    for (s, leak) in [
        ("glab auth glpat-aBcDeFgHiJkLmNoPqRsT12", "aBcDeFgHiJkLmNoPqRsT12"),
        ("stripe sk_live_51HxAbCdEfGhIjKlMnOp", "51HxAbCdEfGhIjKlMnOp"),
        ("npm npm_a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8"),
        ("maps AIzaSyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q", "SyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q"),
        ("id eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk", "eyJzdWIiOiIxMjM0NTY3ODkwIn0"),
    ] {
        let out = redact(s);
        assert!(!out.contains(leak) && out.contains("[redacted]"), "{s} -> {out}");
    }
}

#[test]
fn ordinary_text_is_left_alone() {
    for s in [
        "STOPPED\tapi\tdone\tmerged PR #12 and pushed branch feat/x",
        "worker api is idle; 3 items open; next: review src/lib.rs",
        "/work/master-agent/.claude/worktrees/mcp-gates/crates/ma-guard/src/lib.rs",
        "uuid 6f1c2d3e-aaaa-bbbb-cccc-1234567890ab",
    ] {
        assert_eq!(redact(s), s);
    }
}

#[test]
fn the_cut_of_an_event_text_never_hides_a_secret() {
    let secret = "hunter2hunter2";
    // the secret starts a few characters before the cut
    let text = format!("{} password={secret} tail", "x ".repeat(145));
    let out = excerpt(&text, EVENT_TEXT_CHARS);
    assert!(out.chars().count() <= EVENT_TEXT_CHARS, "{}", out.chars().count());
    no_leak(&out, &["hunter2", "hunter2hu"]);
    assert!(out.ends_with('…'));
    // a short text is not cut
    assert_eq!(excerpt("done\n\nall   good", EVENT_TEXT_CHARS), "done all good");
    assert_eq!(one_line("a\n b\t c", 3), "a b");
}

struct Echo(&'static str);
impl ToolLayer for Echo {
    fn call(&self, _: &CallCtx, name: &str, _: &Value) -> ToolOut {
        ToolOut::ok(format!("{name}: {}", self.0))
    }
    fn on_hook(&self, _: &CallCtx, _: &str, _: &Value) -> Option<HookReply> {
        Some(HookReply { stderr: Some("token=abc123xyz".into()), exit: 2, ..Default::default() })
    }
}

#[test]
fn the_redacting_layer_cleans_every_tool_output_except_the_tools_it_skips() {
    let ctx = CallCtx { role: Role::Master, pane: 1 };
    let layer = Redacting::new(Echo("SCREEN password=hunter2hunter2 done")).skip(&["memory"]);
    let out = layer.call(&ctx, "worker_read", &json!({}));
    assert_eq!(out.text, "worker_read: SCREEN password=[redacted] done");
    assert!(!out.is_error);
    assert!(layer.call(&ctx, "memory", &json!({})).text.contains("hunter2hunter2"), "skipped: the user's own notes");
    // hook replies pass through untouched (they are the guard's own words)
    assert_eq!(layer.on_hook(&ctx, "PreToolUse", &Value::Null).unwrap().exit, 2);
}
