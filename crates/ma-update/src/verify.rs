//! What must hold before a downloaded binary may replace the running one. Everything here is read-only on the archive and refuses; nothing is "fixed".
use crate::release::asset_stem;
use crate::version::Version;
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn sha256_file(p: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The hash and the file name a `shasum -a 256` line holds: "<64 hex>  <name>" (the name may carry a leading `*` or path).
pub fn parse_sha_file(text: &str) -> Result<(String, String), String> {
    let line = text.lines().find(|l| !l.trim().is_empty()).ok_or("empty checksum file")?;
    let mut it = line.split_whitespace();
    let hash = it.next().ok_or("empty checksum file")?.to_ascii_lowercase();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the checksum file does not hold a sha256".into());
    }
    let name = it.next().unwrap_or("").trim_start_matches('*');
    let name = Path::new(name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok((hash, name))
}

/// The tarball's own hash against the .sha256 file (which must name this asset) and, when the API gave one, the API's `digest`; and the size.
pub fn check_checksums(tarball: &Path, asset_name: &str, sha_text: &str, api_digest: Option<&str>, api_size: u64) -> Result<(), String> {
    let (want, named) = parse_sha_file(sha_text)?;
    if named != asset_name {
        return Err(format!("the checksum file is for {named:?}, not {asset_name:?}"));
    }
    let got = sha256_file(tarball)?;
    if got != want {
        return Err("sha256 of the download differs from the checksum file".into());
    }
    if let Some(d) = api_digest {
        let d = d.strip_prefix("sha256:").unwrap_or(d).to_ascii_lowercase();
        if d != got {
            return Err("sha256 of the download differs from the digest GitHub reports".into());
        }
    }
    let size = std::fs::metadata(tarball).map_err(|e| e.to_string())?.len();
    if api_size != 0 && size != api_size {
        return Err(format!("size {size} differs from the announced {api_size}"));
    }
    Ok(())
}

const ALLOWED: [&str; 4] = ["master-agent", "LICENSE", "README.md", "CHANGELOG.md"];

/// The archive holds only regular files (or the one directory) under `<stem>/`, from the allowed names, `master-agent` exactly once. No `..`, no
/// absolute path, no link of any kind.
pub fn check_archive(tarball: &Path, version: &Version, target: &str) -> Result<(), String> {
    let stem = asset_stem(version, target);
    let out = Command::new("tar").arg("-tvzf").arg(tarball).output().map_err(|e| format!("tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("tar cannot read the archive: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let listing = String::from_utf8_lossy(&out.stdout).into_owned();
    let names = Command::new("tar").arg("-tzf").arg(tarball).output().map_err(|e| format!("tar: {e}"))?;
    let names: Vec<String> = String::from_utf8_lossy(&names.stdout).lines().map(String::from).collect();
    let long: Vec<&str> = listing.lines().collect();
    if names.is_empty() || names.len() != long.len() {
        return Err("the archive listing is not readable".into());
    }
    let mut agents = 0;
    for (name, line) in names.iter().zip(&long) {
        let first = line.chars().next().unwrap_or('?');
        if first != '-' && first != 'd' {
            return Err(format!("{name}: a link or special file is not allowed"));
        }
        if line.contains(" -> ") || line.contains(" link to ") {
            return Err(format!("{name}: a link is not allowed"));
        }
        if name.starts_with('/') || name.split('/').any(|c| c == "..") {
            return Err(format!("{name}: path escapes the archive"));
        }
        let rel = name.trim_end_matches('/');
        if rel == stem {
            continue;
        }
        let Some(file) = rel.strip_prefix(&format!("{stem}/")) else { return Err(format!("{name}: not under {stem}/")) };
        if !ALLOWED.contains(&file) {
            return Err(format!("{name}: not a member of a release"));
        }
        if file == "master-agent" {
            if first != '-' {
                return Err("master-agent is not a regular file".into());
            }
            agents += 1;
        }
    }
    if agents != 1 {
        return Err(format!("the archive holds {agents} master-agent members, not one"));
    }
    Ok(())
}

/// Extract the one member `<stem>/master-agent` into `dir`; the path of the file.
pub fn extract(tarball: &Path, version: &Version, target: &str, dir: &Path) -> Result<PathBuf, String> {
    let member = format!("{}/master-agent", asset_stem(version, target));
    let st = Command::new("tar").arg("-xzf").arg(tarball).arg("-C").arg(dir).arg(&member).output().map_err(|e| format!("tar: {e}"))?;
    if !st.status.success() {
        return Err(format!("tar: {}", String::from_utf8_lossy(&st.stderr).trim()));
    }
    let p = dir.join(&member);
    let md = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
    if !md.is_file() {
        return Err("the extracted master-agent is not a regular file".into());
    }
    Ok(p)
}

/// Is `file` an executable of `target`? Mach-O 64 (arm64 / x86_64) for darwin, ELF (x86-64 / aarch64) for linux. `test`: not checked.
pub fn check_binary_kind(file: &Path, target: &str) -> Result<(), String> {
    if target == "test" {
        return Ok(());
    }
    let mut head = [0u8; 32];
    let n = std::fs::File::open(file).and_then(|mut f| f.read(&mut head)).map_err(|e| e.to_string())?;
    if n < 20 {
        return Err("too short to be an executable".into());
    }
    let (arch, os) = target.split_once('-').map(|(a, rest)| (a, rest)).ok_or("unknown target")?;
    if os.contains("apple-darwin") {
        if head[..4] != [0xcf, 0xfa, 0xed, 0xfe] {
            return Err("not a 64-bit Mach-O executable".into());
        }
        let cpu = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let want = match arch {
            "aarch64" => 0x0100_000c,
            "x86_64" => 0x0100_0007,
            _ => return Err(format!("unknown cpu {arch}")),
        };
        if cpu != want {
            return Err(format!("built for another cpu ({cpu:#x}, this target needs {want:#x})"));
        }
        Ok(())
    } else if os.contains("linux") {
        if head[..4] != *b"\x7fELF" {
            return Err("not an ELF executable".into());
        }
        let machine = u16::from_le_bytes([head[18], head[19]]);
        let want = match arch {
            "x86_64" => 0x3e,
            "aarch64" => 0xb7,
            _ => return Err(format!("unknown cpu {arch}")),
        };
        if machine != want {
            return Err(format!("built for another cpu (e_machine {machine:#x})"));
        }
        Ok(())
    } else {
        Err(format!("unknown target {target}"))
    }
}

/// macOS: the signature must verify as it is (never re-signed: it is covered by the checksum). Other targets and `test`: nothing to check.
pub fn check_codesign(file: &Path, target: &str) -> Result<(), String> {
    if !target.contains("apple-darwin") {
        return Ok(());
    }
    let out = Command::new("codesign").args(["--verify", "--strict"]).arg(file).output().map_err(|e| format!("codesign: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("codesign refuses it: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// `<exe> --version` must answer `master-agent <version>` in 3 s.
pub fn run_version(exe: &Path) -> Result<String, String> {
    let mut c = Command::new(exe).arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match c.try_wait() {
            Ok(Some(st)) if st.success() => {
                let mut s = String::new();
                if let Some(mut o) = c.stdout.take() {
                    let _ = o.read_to_string(&mut s);
                }
                return Ok(s.trim().to_string());
            }
            Ok(Some(st)) => return Err(format!("{} --version failed ({st})", exe.display())),
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => {
                let _ = c.kill();
                let _ = c.wait();
                return Err(format!("{} --version did not answer in 3 s", exe.display()));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The maintainer's minisign public key (Ed25519). The private half is held outside GitHub; `scripts/sign-release.sh` signs each archive with it.
pub const RELEASE_PUBLIC_KEY: &str = "RWQS4Y1G3dDSD/Y1k+YGBesTWfmZjOFqISRCTDSvYCPocvgUwSEqaoJH";

/// The archive carries the maintainer's signature: `minisig` (the text of `<asset>.minisig`) is over these exact bytes and verifies under
/// `public_key`. The checksums only say the download is what GitHub serves; this says who made it. Checked before anything reads the archive.
pub fn verify_signature(tarball: &Path, minisig: &str, public_key: &str) -> Result<(), String> {
    let key = PublicKey::from_base64(public_key).map_err(|e| format!("release public key: {e}"))?;
    let sig = Signature::decode(minisig).map_err(|e| format!("the signature file is not a minisign signature: {e}"))?;
    let bytes = std::fs::read(tarball).map_err(|e| format!("{}: {e}", tarball.display()))?;
    key.verify(&bytes, &sig, false).map_err(|_| "the signature of the download is not the maintainer's".into())
}
