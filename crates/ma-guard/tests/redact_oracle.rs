//! Differential test: the skill's own `redact` (bridge-inbox.py, run by python3) against [`ma_guard::redact::redact_skill`]
//! on its test strings and on a few thousand generated ones. Skipped (with a note) when the skill or python3 is not there.
// NOTE: every key, token and password in this file is a made-up fixture that only has the SHAPE of a secret (to test redaction); none is real.
use ma_guard::redact::redact_skill;
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

const SKILL: &str = "/nonexistent/oracle-dir";

const PY: &str = r#"
import importlib.util, json, sys
sys.path.insert(0, sys.argv[1])
spec = importlib.util.spec_from_file_location("bridge_inbox", sys.argv[1] + "/bridge-inbox.py")
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
print(json.dumps([m.redact(t) for t in json.load(sys.stdin)]))
"#;

fn python(corpus: &[String]) -> Option<Vec<String>> {
    if !std::path::Path::new(SKILL).join("bridge-inbox.py").exists() {
        eprintln!("skip: {SKILL} is not here");
        return None;
    }
    let mut child = Command::new("python3").args(["-I", "-c", PY, SKILL]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    child.stdin.take().unwrap().write_all(serde_json::to_string(corpus).unwrap().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "python failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    Some(v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect())
}

/// the strings of the skill's tests
fn skill_cases() -> Vec<String> {
    let secrets = [
        "ghp_a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2", "AKIAABCDEFGHIJ234567", "hunter2pass", "sk-ant-Zx9Zx9Zx9Zx9Zx9Zx9Zx9Zx9", "xoxb-1234567890-abcdef",
        "9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f", "Qm9vZ2xlQXBpS2V5MTIzNDU2Nzg5MGFiY2RlZg", "dbHunter7", "ghTok3n", "oaiK3y", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "s3same", "colonPw9",
        "S3cretPw", "eyJhbGciOi.payload.sig",
    ];
    let typed = format!(
        "push with {} and {}, password={}, key {} slack {} sha {} b64 {} env DB_PASSWORD={} GITHUB_TOKEN={} OPENAI_API_KEY={} AWS_SECRET_ACCESS_KEY={} my password is {} pass: {} auth bearer {} \
         -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY----- ",
        secrets[0], secrets[1], secrets[2], secrets[3], secrets[4], secrets[5], secrets[6], secrets[7], secrets[8], secrets[9], secrets[10], secrets[11], secrets[12], secrets[14]
    );
    let mut v = vec![
        typed,
        "db postgres://admin:dbHunter7x@db.local/app keep 6f1c2d3e-aaaa-bbbb-cccc-1234567890ab /Users/x/Library/Application Support/Claude/side-notes".into(),
        "ran curl -H \"Authorization: Token s3cr3tTokenValue\" and -H \"Authorization: abc123zzz\" https://x.test/cb?access_token=Zq81hello9&x=1 --token=hunter2hunter2 --password hunter3hunter3 -u admin:pa55w0rdvalue".into(),
        "Authorization: Bearer abcdef1234567890".into(),
        "curl -H \"Authorization: Token s3cr3tTokenValue\"".into(),
        "run --token=hunter2hunter2 now".into(),
        "run --token hunter3hunter3 now".into(),
        "run --token --verbose now".into(),
        "curl -u admin:pa55w0rdvalue https://h".into(),
        format!("password=hunter2hunter2 {}", "word ".repeat(200)),
        "-----BEGIN PRIVATE KEY-----\nMIGTAgEAMBMG\n".into(),
        "-----BEGIN PRIVATE KEY-----\nMIGTAgEAMBMG".into(),
        "x -----BEGIN EC PRIVATE KEY-----\nabc\n-----END EC PRIVATE KEY----- y".into(),
        "STOPPED\tapi\tdone\tmerged PR #12 and pushed branch feat/x".into(),
    ];
    v.extend(secrets.iter().map(|s| s.to_string()));
    v
}

/// deterministic strings built from the pieces secrets are made of
fn generated(n: usize) -> Vec<String> {
    let pieces = [
        "password", "Password", "PASSWD", "pwd", "token", "TOKEN", "secret", "api_key", "API-KEY", "access_key", "credentials", "credential", "my", "is", "the", "DB_", "GITHUB_", "_x", "x_", "a", "Z9", "--", "-", "-u", "--user",
        "--token", "--auth", "-p", "=", ":", " ", "  ", "\t", "\n", "\n\n", "'", "\"", "bearer", "Bearer", "basic", "Basic", "authorization", "Authorization", "digest", "://", "@", "/", ".", ",", ";", "ghp_", "gho_", "github_pat_",
        "sk-", "xoxb-", "xoxp-", "AKIA", "BEGIN", "-----BEGIN RSA PRIVATE KEY-----", "-----END RSA PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----", "-----BEGIN CERTIFICATE-----", "é", "ü9", "日本", "_",
        "0123456789abcdef0123456789abcdef", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6", "abcdefghijklmnopqrstuvwxyzABCDEF1234", "hunter2", "s3cr3t", "http", "https://user:pw@host/x", "word", "words", "ls", "git", "commit", "x=1", "a=b",
    ];
    let mut state: u64 = 0x9e3779b97f4a7c15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..n)
        .map(|_| {
            let k = 1 + (next() % 14) as usize;
            (0..k).map(|_| pieces[(next() % pieces.len() as u64) as usize]).collect::<String>()
        })
        .collect()
}

#[test]
fn redact_skill_equals_the_skills_redact_on_its_cases_and_on_generated_text() {
    let mut corpus = skill_cases();
    corpus.extend(generated(6000));
    let Some(expected) = python(&corpus) else { return };
    let mut changed = 0;
    for (input, want) in corpus.iter().zip(&expected) {
        let got = redact_skill(input);
        assert_eq!(&got, want, "input: {input:?}");
        changed += (got != *input) as usize;
    }
    assert!(changed > 500, "the corpus must exercise the rules: only {changed} strings changed");
    eprintln!("{} strings equal to the skill's redact, {changed} of them changed by it", corpus.len());
}
