//! Open a link a pane shows (a click on it; see Screen::link_at for what counts as one): a web link in the user's browser, a `file:` link to a
//! FOLDER in the file manager (Finder), or to a PICTURE (by name and first bytes) in the image viewer (Preview). Nothing else is ever handed
//! to the system: opening another file, a script or an application could run it.
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, PathBuf};
use std::process::{Command, Stdio};

/// What a link resolved to.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// an http(s) URL
    Web(String),
    /// an existing folder, symlinks resolved
    Folder(PathBuf),
    /// an existing picture, symlinks resolved
    Picture(PathBuf),
}

/// A png, jpg, gif or webp: by its name AND by how it begins.
fn is_picture(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(OsStr::to_str).unwrap_or("").to_ascii_lowercase();
    let mut head = [0u8; 12];
    if !path.is_file() || std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_err() {
        return false;
    }
    match ext.as_str() {
        "png" => head.starts_with(b"\x89PNG"),
        "jpg" | "jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => head.starts_with(b"GIF8"),
        "webp" => head.starts_with(b"RIFF") && &head[8..] == b"WEBP",
        _ => false,
    }
}

/// Folders the file manager would not just show but run or install (`open Foo.app` starts the application): bundles, packages, plug-ins.
const BUNDLES: &[&str] = &[
    "app", "appex", "bundle", "prefpane", "workflow", "action", "saver", "plugin", "kext", "dext", "pkg", "mpkg", "scptd", "wdgt", "xpc", "service", "qlgenerator",
    "mdimporter", "systemextension", "component", "framework", "xcframework", "colorpicker",
];

/// The name of this machine, for a `file://<host>/path` link that names it.
fn this_host() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0;
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    if ok { String::from_utf8_lossy(&buf[..end]).to_lowercase() } else { String::new() }
}

/// `host` is this machine: empty, localhost, or its own name (short, full, or short + .local).
fn is_here(host: &str, mine: &str) -> bool {
    let h = host.trim_end_matches('.').to_lowercase();
    let short = mine.split('.').next().unwrap_or("");
    h.is_empty() || h == "localhost" || (!mine.is_empty() && (h == mine || h == short || h == format!("{short}.local")))
}

/// %XX decoded; None on a malformed escape or a NUL.
fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    (!out.contains(&0)).then_some(out)
}

/// What a click on `url` may open, or why not (shown in the status bar). `mine` is this machine's name.
pub fn resolve(url: &str, mine: &str) -> Result<Target, String> {
    if ma_core::screen::is_web(url) {
        return Ok(Target::Web(url.to_string()));
    }
    let lower = url.get(..5).unwrap_or("").to_ascii_lowercase();
    if lower != "file:" {
        return Err("only web links, folders and pictures are opened".into());
    }
    let rest = &url[5..];
    let (host, path) = match rest.strip_prefix("//") {
        Some(after) => after.split_at(after.find('/').unwrap_or(after.len())),
        None => ("", rest), // file:/path
    };
    if !is_here(host, mine) {
        return Err(format!("the folder is on another machine ({host})"));
    }
    let path = path.split(['?', '#']).next().unwrap_or("");
    let bytes = percent_decode(path).ok_or("the path is not valid")?;
    let path = PathBuf::from(OsString::from_vec(bytes));
    if !path.is_absolute() {
        return Err("the path is not absolute".into());
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err("the path has .. in it".into());
    }
    let real = std::fs::canonicalize(&path).map_err(|_| "there is no such folder".to_string())?;
    if is_picture(&real) {
        return Ok(Target::Picture(real));
    }
    if !real.is_dir() {
        return Err("it is a file, not a folder (opening a file could run it)".into());
    }
    let ext = real.extension().and_then(OsStr::to_str).unwrap_or("").to_ascii_lowercase();
    if BUNDLES.contains(&ext.as_str()) {
        return Err(format!("it is a .{ext} bundle (opening it would run it)"));
    }
    // a bundle with an odd name still starts like an application when it has the property list of one
    if real.join("Contents/Info.plist").exists() {
        return Err("it is an application bundle (opening it would run it)".into());
    }
    Ok(Target::Folder(real))
}

/// Ask the system to open what a click on `url` may open: `open` on macOS, `xdg-open` elsewhere (no shell: one argument). Err says why not.
pub fn open(url: &str) -> Result<(), String> {
    open_with(url, &this_host(), spawn)
}

fn open_with(url: &str, mine: &str, run: impl FnOnce(&OsStr, bool) -> bool) -> Result<(), String> {
    let (arg, picture) = match resolve(url, mine)? {
        Target::Web(u) => (OsString::from(u), false),
        Target::Folder(p) => (p.into_os_string(), false),
        Target::Picture(p) => (p.into_os_string(), true),
    };
    if run(&arg, picture) { Ok(()) } else { Err(format!("could not start {}", opener())) }
}

fn opener() -> &'static str {
    if cfg!(target_os = "macos") { "open" } else { "xdg-open" }
}

fn spawn(arg: &OsStr, picture: bool) -> bool {
    // an absolute path or an http(s) URL: neither can be read as an option
    let mut cmd = Command::new(opener());
    // Preview by name: a file can carry its own "open with", which is not followed
    if picture && cfg!(target_os = "macos") {
        cmd.args(["-a", "Preview"]);
    }
    match cmd.arg(arg).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            // reaped off the UI thread
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const ME: &str = "quangs-mac-mini.local";

    /// a folder with: dir/, my dir é/, file.txt, run.sh (executable), Foo.app/, Foo.APP/, link-to-file, link-to-dir, link-to-app
    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        for d in ["dir", "my dir é", "Foo.app", "Foo.APP", "dir/inner"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        std::fs::write(p.join("file.txt"), "x").unwrap();
        std::fs::write(p.join("run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p.join("run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        symlink(p.join("file.txt"), p.join("link-to-file")).unwrap();
        symlink(p.join("dir"), p.join("link-to-dir")).unwrap();
        symlink(p.join("Foo.app"), p.join("link-to-app")).unwrap();
        t
    }

    fn url(t: &tempfile::TempDir, host: &str, rest: &str) -> String {
        format!("file://{host}{}{rest}", t.path().canonicalize().unwrap().display())
    }

    fn refused(u: &str) -> String {
        resolve(u, ME).expect_err(&format!("{u} must be refused"))
    }

    #[test]
    fn a_link_to_a_folder_resolves_to_that_folder_with_or_without_a_host_of_this_machine() {
        let t = tree();
        let want = Target::Folder(t.path().canonicalize().unwrap().join("dir"));
        for host in ["", "localhost", "LocalHost", "quangs-mac-mini.local", "quangs-mac-mini", "Quangs-Mac-Mini.local."] {
            assert_eq!(resolve(&url(&t, host, "/dir"), ME), Ok(want_clone(&want)), "host {host:?}");
        }
        assert_eq!(resolve(&format!("file:{}", t.path().canonicalize().unwrap().join("dir").display()), ME), Ok(want_clone(&want)), "file:/path");
        assert_eq!(resolve(&url(&t, "", "/dir/?x=1#frag"), ME), Ok(want_clone(&want)), "query and fragment are not the path");
        assert_eq!(resolve("https://example.com/a", ME), Ok(Target::Web("https://example.com/a".into())));
    }

    fn want_clone(t: &Target) -> Target {
        match t {
            Target::Web(u) => Target::Web(u.clone()),
            Target::Folder(p) => Target::Folder(p.clone()),
            Target::Picture(p) => Target::Picture(p.clone()),
        }
    }

    #[test]
    fn a_regular_file_a_script_and_a_symlink_to_a_file_are_refused() {
        let t = tree();
        for f in ["/file.txt", "/run.sh", "/link-to-file"] {
            let why = refused(&url(&t, "", f));
            assert!(why.contains("file, not a folder"), "{f}: {why}");
        }
    }

    #[test]
    fn a_picture_is_opened_in_the_viewer_and_a_file_that_only_has_the_name_of_one_is_not() {
        let t = tree();
        let p = t.path().canonicalize().unwrap();
        std::fs::write(p.join("shot 1.PNG"), b"\x89PNG\r\n\x1a\n0000IHDR").unwrap();
        std::fs::write(p.join("script.png"), "#!/bin/sh\necho no\n").unwrap();
        symlink(p.join("run.sh"), p.join("link.png")).unwrap();
        assert_eq!(resolve(&url(&t, "", "/shot%201.PNG"), ME), Ok(Target::Picture(p.join("shot 1.PNG"))));
        for f in ["/script.png", "/link.png"] {
            assert!(refused(&url(&t, "", f)).contains("file, not a folder"), "{f}");
        }
        let mut how = None;
        assert_eq!(open_with(&url(&t, "", "/shot%201.PNG"), ME, |_, picture| { how = Some(picture); true }), Ok(()));
        assert_eq!(how, Some(true));
    }

    #[test]
    fn an_application_bundle_is_refused_whatever_its_case_and_through_a_symlink() {
        let t = tree();
        for f in ["/Foo.app", "/Foo.APP", "/link-to-app", "/Foo.app/"] {
            let why = refused(&url(&t, "", f));
            assert!(why.contains("bundle"), "{f}: {why}");
        }
        std::fs::create_dir_all(t.path().join("Odd/Contents")).unwrap();
        std::fs::write(t.path().join("Odd/Contents/Info.plist"), "<plist/>").unwrap();
        assert!(refused(&url(&t, "", "/Odd")).contains("application bundle"), "a bundle without an extension");
        let why = refused("file:///Applications/Calculator.app");
        assert!(why.contains("bundle") || why.contains("no such"), "{why}");
    }

    #[test]
    fn a_path_with_dot_dot_is_refused_also_when_it_is_percent_encoded() {
        let t = tree();
        for f in ["/dir/../dir", "/dir/%2e%2e/dir", "/dir/%2E%2E", "/dir/inner/../../file.txt"] {
            assert!(refused(&url(&t, "", f)).contains(".."), "{f}");
        }
    }

    #[test]
    fn a_folder_on_another_machine_is_refused() {
        let t = tree();
        for host in ["otherhost", "evil.example.com", "192.168.1.5", "quangs-mac-mini.evil.com"] {
            let why = refused(&url(&t, host, "/dir"));
            assert!(why.contains("another machine"), "{host}: {why}");
        }
    }

    #[test]
    fn the_path_is_percent_decoded_and_a_bad_escape_is_refused() {
        let t = tree();
        let base = t.path().canonicalize().unwrap().display().to_string();
        assert_eq!(resolve(&format!("file://{base}/my%20dir%20%C3%A9"), ME), Ok(Target::Folder(t.path().canonicalize().unwrap().join("my dir é"))));
        assert!(refused(&format!("file://{base}/dir%zz")).contains("not valid"));
        assert!(refused(&format!("file://{base}/dir%0")).contains("not valid"));
        assert!(refused(&format!("file://{base}/dir%00x")).contains("not valid"), "no NUL");
        assert!(refused("file://relative/dir").contains("another machine"));
        assert!(refused("file:relative/dir").contains("not absolute"));
    }

    #[test]
    fn a_symlink_to_a_folder_opens_the_folder_it_points_at() {
        let t = tree();
        assert_eq!(resolve(&url(&t, "", "/link-to-dir"), ME), Ok(Target::Folder(t.path().canonicalize().unwrap().join("dir"))));
        assert!(refused(&url(&t, "", "/missing")).contains("no such"));
    }

    #[test]
    fn nothing_but_web_links_and_folders_is_handed_to_the_system() {
        for bad in ["javascript:alert(1)", "data:text/html,x", "ssh://host", "ftp://h/x", "", "https://a b", "-a Calculator", "https://x\n", "vnc://h", "x-man-page://ls", "tel:1"] {
            assert!(refused(bad).contains("only web links"), "{bad:?}");
            assert!(open(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_opener_gets_the_resolved_folder_or_url_and_nothing_when_refused() {
        let t = tree();
        let mut got = None;
        assert_eq!(open_with(&url(&t, "", "/link-to-dir"), ME, |a, _| { got = Some(a.to_os_string()); true }), Ok(()));
        assert_eq!(got.unwrap(), t.path().canonicalize().unwrap().join("dir").into_os_string(), "the folder itself, not the symlink");
        let mut got = None;
        assert_eq!(open_with("https://example.com/x", ME, |a, _| { got = Some(a.to_os_string()); true }), Ok(()));
        assert_eq!(got.unwrap(), OsString::from("https://example.com/x"));
        for f in ["/file.txt", "/Foo.app", "/dir/../dir"] {
            assert!(open_with(&url(&t, "", f), ME, |_, _| panic!("the opener must not run for {f}")).is_err());
        }
        assert_eq!(open_with(&url(&t, "", "/dir"), ME, |_, _| false), Err(format!("could not start {}", opener())));
    }

    #[test]
    fn this_machines_own_name_is_accepted() {
        let me = this_host();
        assert!(!me.is_empty());
        assert!(is_here(&me, &me) && is_here(me.split('.').next().unwrap(), &me));
        assert!(!is_here("not-this-machine", &me));
    }
}
