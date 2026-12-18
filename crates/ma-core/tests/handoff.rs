//! Handing the panes of one manager to another (what a standalone restart does): the child, its screen and its hook state carry over, the
//! reader that was parked reads nothing more, and a failed handoff (thaw) leaves everything as it was.
use ma_core::handoff::ManagerSnap;
use ma_core::{Config, Manager};
use ma_proto::SpawnReq;
use serde_json::json;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn echoing(m: &Arc<Manager>, name: &str) -> Arc<ma_core::pane::Pane> {
    m.spawn(SpawnReq {
        name: name.into(),
        argv: vec!["/bin/sh".into(), "-c".into(), "echo ready-$$; while read l; do echo got:$l; done".into()],
        cwd: "/tmp".into(),
        env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(),
        rows: Some(24),
        cols: Some(80),
        on_exit: None,
    })
    .unwrap()
}

fn text(p: &ma_core::pane::Pane) -> String {
    p.screen_text(50, true).join("\n")
}

/// a copy of each master fd, as the receiver of a SCM_RIGHTS message would have
fn copies(fds: &[RawFd]) -> Vec<OwnedFd> {
    fds.iter().map(|f| unsafe { OwnedFd::from_raw_fd(libc::fcntl(*f, libc::F_DUPFD_CLOEXEC, 3)) }).collect()
}

#[test]
fn a_frozen_manager_hands_its_pane_to_a_second_one_with_screen_hook_state_and_child() {
    let a = Manager::new(Config::default());
    let pa = echoing(&a, "w");
    until("the child printed", || text(&pa).contains("ready-"));
    pa.on_hook("UserPromptSubmit", &json!({"session_id": "S1", "transcript_path": "/t/x.jsonl"}));
    pa.hold("held words".into());
    assert_eq!(pa.state()["ui"], "busy");
    let pid = pa.state()["pid"].as_u64().unwrap();

    let fr = a.handoff_freeze(Duration::from_secs(3)).expect("freeze");
    assert!(a.frozen());
    let json = serde_json::to_string(&fr.snap).unwrap();
    let snap: ManagerSnap = serde_json::from_str(&json).unwrap();
    let b = Manager::new(Config::default());
    b.adopt(snap, copies(&fr.fds)).expect("adopt");

    let pb = b.pane(pa.id).unwrap();
    let s = pb.state();
    assert_eq!((s["pid"].as_u64(), s["proc"].as_str(), s["session_id"].as_str(), s["ui"].as_str()), (Some(pid), Some("alive"), Some("S1"), Some("busy")), "{s}");
    assert_eq!(s["signals"]["s1_busy"], true, "the busy flag is carried, not guessed");
    assert!(pb.st.lock().unwrap().hold.as_deref() == Some("held words"), "held text is carried");
    assert!(text(&pb).contains("ready-"), "the screen is the one it was:\n{}", text(&pb));
    assert!(s["signals"]["quiet_ms"].as_u64().unwrap() < 5000);
    // the new owner talks to the same child
    pb.user_input(b"abc\n");
    until("the child answers B", || text(&pb).contains("got:abc"));
    // and the old one reads nothing (its reader is parked) and writes nothing
    pa.user_input(b"zzz\n");
    std::thread::sleep(Duration::from_millis(400));
    assert!(!text(&pa).contains("got:abc") && !text(&pb).contains("got:zzz"), "A:\n{}\nB:\n{}", text(&pa), text(&pb));
    // the new manager carries on the ids
    let next = b.spawn(SpawnReq { name: "n".into(), argv: vec!["/usr/bin/true".into()], cwd: "/tmp".into(), env: [("PATH".to_string(), "/usr/bin:/bin".to_string())].into(), rows: None, cols: None, on_exit: None }).unwrap();
    assert!(next.id > pa.id);
    pb.kill(true);
}

#[test]
fn a_handoff_that_does_not_happen_leaves_the_manager_as_it_was() {
    let a = Manager::new(Config::default());
    let p = echoing(&a, "w");
    until("the child printed", || text(&p).contains("ready-"));
    let was = a.draining.load(std::sync::atomic::Ordering::SeqCst);
    let fr = a.handoff_freeze(Duration::from_secs(3)).expect("freeze");
    p.user_input(b"while frozen\n"); // refused: nothing is typed
    std::thread::sleep(Duration::from_millis(300));
    assert!(!text(&p).contains("got:while"), "{}", text(&p));
    a.handoff_thaw(fr);
    assert!(!a.frozen() && a.draining.load(std::sync::atomic::Ordering::SeqCst) == was);
    p.user_input(b"back\n");
    until("the pane works again", || text(&p).contains("got:back"));
    p.kill(true);
}

#[test]
fn a_request_in_flight_holds_the_freeze_and_a_request_during_it_waits() {
    let a = Manager::new(Config::default());
    let g = a.enter();
    let err = a.handoff_freeze(Duration::from_millis(300)).err().expect("a call is running");
    assert!(err.contains("tool call"), "{err}");
    assert!(!a.frozen(), "a failed freeze lets the next request in");
    drop(g);
    let fr = a.handoff_freeze(Duration::from_secs(1)).unwrap();
    let a2 = a.clone();
    let t = std::thread::spawn(move || {
        let _g = a2.enter();
        Instant::now()
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!t.is_finished(), "the request waits while frozen");
    let at = Instant::now();
    a.handoff_thaw(fr);
    assert!(t.join().unwrap() >= at);
}
