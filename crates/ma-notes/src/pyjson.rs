//! JSON files exactly as Python's `json.dump(data, f, ensure_ascii=False, indent=1)` writes them
//! (and `json.dumps(data, ensure_ascii=False)` for the JSON lines), so a round trip is byte stable.

use crate::json::Value;
use crate::{err, io_err, NotesError, Result};
use serde_json::ser::{Formatter, Serializer};
use std::io::Write;
use std::path::Path;

/// Python's `json` output: `indent=1` (the files) or the default one-line separators `, ` and `: ` (the JSON
/// lines), and floats printed as `repr(float)`.
struct Py {
    indent: bool,
    level: usize,
    has_value: bool,
}

impl Py {
    fn pad<W: ?Sized + Write>(&self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b"\n")?;
        w.write_all(" ".repeat(self.level).as_bytes())
    }
}

impl Formatter for Py {
    fn write_f64<W: ?Sized + Write>(&mut self, w: &mut W, v: f64) -> std::io::Result<()> {
        w.write_all(py_float_repr(v).as_bytes())
    }
    fn begin_array<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.level += 1;
        self.has_value = false;
        w.write_all(b"[")
    }
    fn end_array<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.level -= 1;
        if self.indent && self.has_value {
            self.pad(w)?;
        }
        w.write_all(b"]")
    }
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(if self.indent { b"," } else { b", " })?;
        }
        if self.indent {
            self.pad(w)?;
        }
        Ok(())
    }
    fn end_array_value<W: ?Sized + Write>(&mut self, _: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.level += 1;
        self.has_value = false;
        w.write_all(b"{")
    }
    fn end_object<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.level -= 1;
        if self.indent && self.has_value {
            self.pad(w)?;
        }
        w.write_all(b"}")
    }
    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(if self.indent { b"," } else { b", " })?;
        }
        if self.indent {
            self.pad(w)?;
        }
        Ok(())
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
    fn end_object_value<W: ?Sized + Write>(&mut self, _: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
}

/// Python's `repr(float)`: shortest digits, fixed notation for exponents -4..16, else `1e+22` / `1.5e-07`.
pub fn py_float_repr(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let sci = format!("{:e}", f.abs());
    let (mant, exp) = sci.split_once('e').expect("LowerExp has an exponent");
    let exp: i32 = exp.parse().expect("exponent");
    let digits: String = mant.replace('.', "");
    let n = digits.len() as i32;
    let decpt = exp + 1;
    let sign = if f < 0.0 { "-" } else { "" };
    if decpt > -4 && decpt <= 16 {
        if decpt <= 0 {
            format!("{sign}0.{}{digits}", "0".repeat((-decpt) as usize))
        } else if decpt >= n {
            format!("{sign}{digits}{}.0", "0".repeat((decpt - n) as usize))
        } else {
            format!(
                "{sign}{}.{}",
                &digits[..decpt as usize],
                &digits[decpt as usize..]
            )
        }
    } else {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let e = decpt - 1;
        format!("{sign}{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    }
}

fn render(v: &Value, indent: bool) -> String {
    let mut out = Vec::new();
    let mut ser = Serializer::with_formatter(
        &mut out,
        Py {
            indent,
            level: 0,
            has_value: false,
        },
    );
    serde::Serialize::serialize(v, &mut ser).expect("a Value serializes");
    String::from_utf8(out).expect("JSON is UTF-8")
}

/// `json.dump(..., ensure_ascii=False, indent=1)`, no trailing newline.
pub fn dump_indent1(v: &Value) -> String {
    render(v, true)
}

/// `json.dumps(..., ensure_ascii=False)`.
pub fn dumps(v: &Value) -> String {
    render(v, false)
}

/// `None` when the file is absent. A corrupt file is an error, so it is never overwritten.
pub fn load_json(path: &Path) -> Result<Option<Value>> {
    let text = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err("cannot read", path, e)),
    };
    let text = String::from_utf8(text)
        .map_err(|e| NotesError::new(format!("unreadable JSON in {}: {e}", path.display())))?;
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Ok(Some(v)),
        Err(e) => err(format!("unreadable JSON in {}: {e}", path.display())),
    }
}

/// Same, with a default for an absent file.
pub fn load_or(path: &Path, default: Value) -> Result<Value> {
    Ok(load_json(path)?.unwrap_or(default))
}

/// Text through a temp file and `rename`, like `os.replace`: `<path>.<pid>.tmp`.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, text).map_err(|e| io_err("cannot write", &tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io_err("cannot replace", path, e)
    })
}

/// `common.write_json`.
pub fn write_json(path: &Path, v: &Value) -> Result<()> {
    write_atomic(path, &dump_indent1(v))
}

/// `common.append_line`: one JSON line in a single write, so parallel writers do not interleave.
pub fn append_line(path: &Path, v: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| io_err("cannot open", path, e))?;
    f.write_all(format!("{}\n", dumps(v)).as_bytes())
        .map_err(|e| io_err("cannot write", path, e))
}
