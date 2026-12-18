//! What the updater asks of the network and what it does with the answers. The server is a fake GitHub on loopback (tests/common).
mod common;
use common::*;
use ma_update::state::{Lock, State};
use ma_update::Phase;

#[test]
fn only_a_newer_stable_release_installs() {
    let e = Env::new();
    let before = e.exe_bytes();
    let u = e.updater();
    // not releases to install: a draft, a prerelease, tags that are not vX.Y.Z, an older one, the same one
    e.server.publish("0.3.0").draft().send();
    e.server.publish("0.3.0").prerelease().send();
    e.server.publish("0.3.0").tag("v0.3.0-rc1").send();
    e.server.publish("0.3.0").tag("latest").send();
    e.server.publish("0.3.0").tag("v0.3").send();
    for publish in [e.server.publish("0.0.9"), e.server.publish("0.1.0")] {
        publish.send();
        let s = u.check(true, true);
        assert_eq!((s.phase, s.version.clone()), (Phase::Idle, None), "{s:?}");
    }
    for bad in ["draft", "pre", "rc", "latest", "short"] {
        match bad {
            "draft" => e.server.publish("0.3.0").draft().send(),
            "pre" => e.server.publish("0.3.0").prerelease().send(),
            "rc" => e.server.publish("0.3.0").tag("v0.3.0-rc1").send(),
            "latest" => e.server.publish("0.3.0").tag("latest").send(),
            _ => e.server.publish("0.3.0").tag("v0.3").send(),
        };
        let s = u.check(true, true);
        assert_eq!(s.phase, Phase::Idle, "{bad}: {s:?}");
    }
    assert_eq!((e.exe_bytes(), e.server.downloads(".tar.gz")), (before.clone(), 0), "nothing was downloaded, nothing replaced");
    // 0.10.0 is newer than 0.9.0 (numbers, not text)
    e.server.publish("0.10.0").send();
    let s = u.check(true, true);
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some("0.10.0")), "{s:?}");
    assert_eq!(e.says(), "master-agent 0.10.0");
    assert_eq!(e.st().installed.as_deref(), Some("0.10.0"));
    assert_eq!(std::fs::read(e.state.join("backup/master-agent")).unwrap(), before, "the old binary is the one backup");
    assert!(e.staging_is_empty() && e.exe_dir_is_clean());
    // a later, older latest does not undo it
    e.server.publish("0.9.0").send();
    assert_eq!(u.check(true, true).phase, Phase::Installed);
    assert_eq!(e.says(), "master-agent 0.10.0");
}

#[test]
fn offline_and_errors_are_silent() {
    let e = Env::new();
    let before = e.exe_bytes();
    let u = e.updater();
    e.server.publish("0.2.0").send();
    let mut gaps = vec![];
    for (i, f) in [Fault::Status(500), Fault::Truncate, Fault::RateLimited(7200), Fault::Status(404)].into_iter().enumerate() {
        e.server.api_fault(Some(f.clone()));
        let s = u.check(true, true);
        assert_eq!(s.phase, Phase::Failed, "{f:?}: {s:?}");
        assert!(s.error.is_some() && s.version.is_none());
        let st = e.st();
        assert_eq!(st.errors as usize, i + 1);
        gaps.push(st.next_allowed - st.last_check);
        assert_eq!(e.exe_bytes(), before);
    }
    assert_eq!(gaps[0], 3600, "{gaps:?}");
    assert_eq!(gaps[1], 6 * 3600, "{gaps:?}");
    assert!(gaps[2] >= 7000 && gaps[2] <= 7200, "the server's own reset time is obeyed: {gaps:?}");
    assert_eq!(gaps[3], 24 * 3600, "{gaps:?}");
    // the timer does not retry before the backoff is over (no request at all)
    let n = e.server.requests().len();
    e.server.api_fault(None);
    assert_eq!(u.check(false, true).phase, Phase::Failed);
    assert_eq!(e.server.requests().len(), n, "inside the backoff the timer asks nothing");
    // the first success clears the error and the backoff, and installs
    let s = u.check(true, true);
    assert_eq!(s.phase, Phase::Installed, "{s:?}");
    assert_eq!((e.st().errors, e.st().last_error), (0, None));
}

#[test]
fn a_server_that_is_not_there_or_hangs_is_given_up_on() {
    let e = Env::new();
    let mut c = e.cfg();
    c.api_base = "http://127.0.0.1:9".into(); // nothing listens on the discard port
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!(s.phase, Phase::Failed, "{s:?}");
    assert!(s.error.unwrap().starts_with("network:"));
    // a server that accepts and never answers: curl's 10 s limit
    let e = Env::new();
    e.server.publish("0.2.0").send();
    e.server.api_fault(Some(Fault::Hang(14_000)));
    let t = std::time::Instant::now();
    let s = e.updater().check(true, true);
    assert_eq!(s.phase, Phase::Failed, "{s:?}");
    assert!(t.elapsed().as_secs() < 13, "{:?}", t.elapsed());
    assert_eq!(e.says(), "master-agent 0.1.0");
}

#[test]
fn etag_and_min_gap() {
    let e = Env::new();
    let u = e.updater();
    e.server.publish("0.1.0").send();
    assert_eq!(u.check(true, true).phase, Phase::Idle);
    assert_eq!(e.server.api_requests().len(), 1);
    assert!(e.server.api_requests()[0].if_none_match.is_none());
    assert!(e.st().etag.is_some());
    // a manual check ignores the gap and sends the ETag; the server answers 304
    assert_eq!(u.check(true, true).phase, Phase::Idle);
    let reqs = e.server.api_requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].if_none_match, e.st().etag, "conditional");
    assert_eq!(e.server.downloads(""), 0);
    // the timer inside the gap asks nothing
    assert_eq!(u.check(false, true).phase, Phase::Idle);
    assert_eq!(e.server.api_requests().len(), 2, "one hour between two network checks");
    // ...and after the gap it does
    let mut st = e.st();
    st.last_check -= 3601;
    st.save(&e.state).unwrap();
    u.check(false, true);
    assert_eq!(e.server.api_requests().len(), 3);
}

#[test]
fn a_304_never_hides_a_release_the_last_run_could_not_install() {
    let e = Env::new();
    let u = e.updater();
    e.server.publish("0.2.0").send();
    e.server.asset_fault(Some(Fault::Status(500)));
    assert_eq!(u.check(true, true).phase, Phase::Failed);
    e.server.asset_fault(None);
    let s = u.check(true, true);
    assert_eq!(s.phase, Phase::Installed, "the retry fetched the release in full: {s:?}");
    assert!(e.server.api_requests().iter().all(|r| r.if_none_match.is_none()));
}

#[test]
fn nothing_but_a_user_agent_and_the_etag_is_sent() {
    let e = Env::new();
    e.server.publish("0.1.0").send();
    let u = e.updater();
    u.check(true, true);
    u.check(true, true);
    for r in e.server.requests() {
        for h in &r.headers {
            let k = h.split(':').next().unwrap().to_ascii_lowercase();
            assert!(["host", "user-agent", "accept", "x-github-api-version", "if-none-match"].contains(&k.as_str()), "unexpected header {h:?}");
        }
        assert!(r.headers.iter().any(|h| h == "User-Agent: master-agent/0.1.0"), "{:?}", r.headers);
    }
}

#[test]
fn the_lock_allows_one_updater() {
    let e = Env::new();
    e.server.publish("0.2.0").send();
    // another process holds the lock: the cycle is skipped, no request
    let held = Lock::try_acquire(&e.state).unwrap();
    assert_eq!(e.updater().check(true, true).phase, Phase::Idle);
    assert!(e.server.requests().is_empty());
    drop(held);
    // two updaters of one state folder at the same moment: one download
    e.server.asset_delay_ms(600);
    let (a, b) = (e.updater(), e.updater());
    let (ta, tb) = (std::thread::spawn(move || a.check(true, true)), std::thread::spawn(move || b.check(true, true)));
    let (sa, sb) = (ta.join().unwrap(), tb.join().unwrap());
    assert_eq!(e.server.downloads(".tar.gz"), 1, "{sa:?} {sb:?}");
    assert_eq!(e.says(), "master-agent 0.2.0");
}

#[test]
fn pending_restart_is_known_without_network() {
    let e = Env::new();
    State { installed: Some("0.3.0".into()), ..Default::default() }.save(&e.state).unwrap();
    let mut c = e.cfg();
    c.api_base = "http://127.0.0.1:9".into();
    let u = ma_update::Updater::new(c);
    let s = u.status();
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some("0.3.0")), "{s:?}");
    // an install the running binary already is (or is newer than) is not pending
    State { installed: Some("0.1.0".into()), ..Default::default() }.save(&e.state).unwrap();
    assert_eq!(e.updater().status().phase, Phase::Idle);
    assert!(e.server.requests().is_empty());
}

#[test]
fn dismissing_hides_one_version_and_the_next_one_is_back() {
    let e = Env::new();
    let u = e.updater();
    e.server.publish("0.2.0").send();
    let s = u.check(true, true);
    assert!(!s.dismissed);
    u.dismiss();
    assert!(u.status().dismissed);
    assert!(e.updater().status().dismissed, "remembered across processes");
    e.server.publish("0.3.0").send();
    let s = u.check(true, true);
    assert_eq!((s.version.as_deref(), s.dismissed), (Some("0.3.0"), false));
}

#[test]
fn the_first_run_line_is_given_once() {
    let e = Env::new();
    assert!(e.updater().first_run());
    assert!(!e.updater().first_run());
    // an updater that is off says nothing about being on
    let off = Env::new();
    ma_update::settings::set(&off.settings, "auto_update", "false").unwrap();
    assert!(!off.updater().first_run());
}

#[test]
fn the_background_thread_checks_and_reports_each_change() {
    let e = Env::new();
    e.server.publish("0.2.0").send();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let s2 = seen.clone();
    let mut c = e.cfg();
    c.first_delay = std::time::Duration::from_millis(100);
    c.on_change = Some(std::sync::Arc::new(move |s: &ma_update::Status| s2.lock().unwrap().push(s.phase)));
    let h = ma_update::Updater::spawn(c);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.status().phase != Phase::Installed && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    h.stop();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.last(), Some(&Phase::Installed), "{seen:?}");
    assert!(seen.contains(&Phase::Checking) && seen.contains(&Phase::Downloading), "{seen:?}");
    assert_eq!(e.says(), "master-agent 0.2.0");
}
