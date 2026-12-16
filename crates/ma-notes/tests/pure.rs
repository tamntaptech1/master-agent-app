mod common;

use ma_notes::{claims, items, pyjson, pyutil};
use serde_json::{json, Value};

fn run_python(cases: &Value) -> Option<Value> {
    let skill = common::skill_dir()?;
    use std::io::Write;
    let mut child = std::process::Command::new("python3")
        .args(["-I", "-B"])
        .arg(common::support("pure.py"))
        .arg(&skill)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(cases.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The skill's small pure functions, on awkward inputs: the same answer from Python and from this crate.
#[test]
fn oracle_pure_functions_match_python() {
    let paths = strings(&[
        "src/a",
        "src/b/*.rs",
        "/work/project/docs/x.md",
        "/work/project",
        "/work/project/",
        "/work/project/../other/y",
        "/outside/lib",
        "./a/../c//d/",
        "*",
        "?x",
        "a/?/b",
        "a/b*/c",
        "  ",
        "",
        "../up",
        "a/../../up",
        "//double/slash",
        "///triple",
        "/",
        "./",
        ".",
        "src//a///b",
        "src/./a",
        "ÄÖ/ß",
        "/work/projectile/x",
        "a\tb",
        " pad/ded ",
        "**/*.rs",
        "/work/project/a/../../b",
    ]);
    let claim_cases: Vec<Value> = paths
        .iter()
        .flat_map(|p| [json!([p, "/work/project"]), json!([p, "/work/project/"])])
        .collect();
    let pairs: Vec<Value> = [
        "src", "src/a", "SRC/A", ".", "ß", "ss", "straße", "STRASSE", "a/b", "a/bc", "ab", "a",
    ]
    .iter()
    .flat_map(|a| {
        ["src", "src/a/b", ".", "SS", "a", "a/b", "A/B/C"]
            .iter()
            .map(move |b| json!([a, b]))
    })
    .collect();
    let dues = strings(&[
        "2026-12-20",
        "2026-12-20 09:30",
        "2026-1-5",
        "2026-1-5 9:5",
        " 2026-12-20 ",
        "2026-12-20\t09:30",
        "2026-12-20   09:30",
        "2026-02-29",
        "2024-02-29",
        "2026-13-01",
        "2026-12-32",
        "2026-12-20 24:00",
        "2026-12-20 23:59",
        "2026-12-20 9:60",
        "26-12-20",
        "20260-12-20",
        "2026-12-20T09:30",
        "2026-12-20 09:30:15",
        "tomorrow",
        "",
        "0000-01-01",
        "0001-01-01",
        "2026-12- 5",
        "2026-12-05 07:07",
    ]);
    let norm = strings(&[
        "",
        ".",
        "/",
        "//",
        "///",
        "a//b",
        "a/./b",
        "a/../b",
        "../a",
        "/../a",
        "//a/../..",
        "a/b/../../..",
        "/a/b/../..",
        "a/",
        "./a/.",
    ]);
    let folds = strings(&["Straße", "ÄÖÜ", "İ", "ǅ", "plain", "ΣΑΣ", "ﬁ", "Ⅷ"]);
    let lines = strings(&[
        "a\nb\r\nc\rd",
        "a\x0bb\x0cc\x1cd\x1de\x1ef",
        "x\u{85}y\u{2028}z\u{2029}",
        "",
        "\n",
        "a\n",
        "\n\na",
        "trail\r\n",
        "a\r\r\nb",
    ]);
    let squash = strings(&[
        "  a   b\tc\n d ",
        "\u{a0}nb\u{a0}sp\u{3000}ideo ",
        "\x1ca\x1fb",
        "",
        "   ",
    ]);
    let strip = strings(&[
        "\x1c\x1d a \x1e\x1f",
        "\u{a0}\u{2003}x\u{200b}",
        "\t\n x \r",
    ]);
    let json_cases = strings(&[
        "{}",
        "[]",
        "[[],{}]",
        "{\"a\":[],\"b\":{},\"c\":[1,[2,[3]]]}",
        "{\"a\":1,\"b\":2,\"a\":3}",
        "\"\\u0000\\u001f\\u007f \\\" \\\\ \\/ \\b\\f\\n\\r\\t é \\u2028 \\ud83d\\ude00 😀\"",
        "0",
        "-0.0",
        "0.0",
        "1.0",
        "1e5",
        "1E5",
        "0.1",
        "0.30000000000000004",
        "1e-7",
        "1e-05",
        "0.0001",
        "0.00001",
        "1e15",
        "1e16",
        "1e17",
        "1e22",
        "1.5e300",
        "5e-324",
        "1.7976931348623157e308",
        "123456789.123456789",
        "9007199254740993",
        "9223372036854775807",
        "-9223372036854775808",
        "18446744073709551615",
        "100.0",
        "12345678901234567890.0",
        "[1.0,2.50,-3.25e2,true,false,null]",
        "{\"k\":{\"é\":\"ü\",\"n\":[null,{}]}}",
    ]);
    let stamps = strings(&[
        "2026-12-16T10:42:38+00:00",
        "2026-12-16T10:42:38+07:00",
        "2026-12-16T10:42:38-05:30",
        "2026-12-16T10:42:38Z",
        "2026-12-16T10:42:38.123456+00:00",
        "2026-12-16T10:42:38.5Z",
        "2026-12-16 10:42:38+00:00",
        "2026-12-16T10:42:38",
        "2026-12-16",
        "",
        "garbage",
        "2026-12-16T25:00:00+00:00",
        "2026-02-30T10:00:00+00:00",
        "2026-12-16T10:42:38+0700",
        "2026-12-16T10:42:38+07",
        "2026-12-16T10:42:38+07:00:30",
    ]);
    let shlex = strings(&[
        "claude",
        "/a/b c/claude --flag",
        "'a b' \"c d\" e\\ f",
        "x=\"y z\"w",
        "",
        "  ",
        "a'b c'd",
        "\"a\\\"b\"",
        "\"a\\nb\"",
    ]);
    let cases = json!({"claim_path": claim_cases, "overlaps": pairs, "parse_due": dues, "normpath": norm, "casefold": folds, "splitlines": lines, "squash": squash, "strip": strip, "json": json_cases, "parse_iso": stamps, "shlex": shlex});
    let Some(py) = run_python(&cases) else {
        eprintln!("SKIPPED: the master-agent skill (Python oracle) is not on this machine");
        return;
    };
    let rs = compute(&cases);
    for key in rs.as_object().unwrap().keys() {
        let (p, r) = (py[key].as_array().unwrap(), rs[key].as_array().unwrap());
        assert_eq!(p.len(), r.len());
        for (i, (pv, rv)) in p.iter().zip(r).enumerate() {
            assert_eq!(
                pv, rv,
                "{key} case {i}: {} (left = Python, right = Rust)",
                cases[key][i]
            );
        }
    }
}

fn compute(cases: &Value) -> Value {
    let arr = |k: &str| cases[k].as_array().unwrap().clone();
    let s = |v: &Value| v.as_str().unwrap().to_string();
    let attempt = |r: ma_notes::Result<String>| match r {
        Ok(v) => json!({"ok": v}),
        Err(_) => json!({"err": "BridgeError"}),
    };
    json!({
        "claim_path": arr("claim_path").iter().map(|c| attempt(claims::claim_path(&s(&c[0]), &s(&c[1])))).collect::<Vec<_>>(),
        "overlaps": arr("overlaps").iter().map(|c| claims::overlaps(&s(&c[0]), &s(&c[1]))).collect::<Vec<_>>(),
        "parse_due": arr("parse_due").iter().map(|c| attempt(items::parse_due(&s(c)))).collect::<Vec<_>>(),
        "normpath": arr("normpath").iter().map(|c| pyutil::normpath(&s(c))).collect::<Vec<_>>(),
        "casefold": arr("casefold").iter().map(|c| pyutil::casefold(&s(c))).collect::<Vec<_>>(),
        "splitlines": arr("splitlines").iter().map(|c| pyutil::splitlines(&s(c)).into_iter().map(String::from).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "squash": arr("squash").iter().map(|c| pyutil::squash(&s(c))).collect::<Vec<_>>(),
        "strip": arr("strip").iter().map(|c| pyutil::strip(&s(c)).to_string()).collect::<Vec<_>>(),
        "dumps": arr("json").iter().map(|c| pyjson::dumps(&serde_json::from_str::<Value>(&s(c)).unwrap())).collect::<Vec<_>>(),
        "indent1": arr("json").iter().map(|c| pyjson::dump_indent1(&serde_json::from_str::<Value>(&s(c)).unwrap())).collect::<Vec<_>>(),
        "parse_iso": arr("parse_iso").iter().map(|c| ma_notes::clock::parse_iso(&s(c)).map(|f| json!(f)).unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "shlex": arr("shlex").iter().map(|c| pyutil::shlex_split(&s(c))).collect::<Vec<_>>(),
    })
}
