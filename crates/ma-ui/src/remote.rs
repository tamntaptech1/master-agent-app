//! Remote control as the window shows it: what the window asks of the server and what it draws (the overlay, the status chip). The server is in the
//! binary crate; this crate only knows the trait. Pure where it can be: the overlay's text is built here from a status, so tests need no server.
use crate::board;

/// The network the phone server is served on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Net {
    /// the Mac's LAN address: the phone is on the same Wi-Fi
    #[default]
    Lan,
    /// the Mac's tailnet address: the phone is on the same tailnet, wherever it is
    Tailscale,
    Both,
}
impl Net {
    pub fn parse(s: &str) -> Result<Net, String> {
        match s {
            "lan" | "wifi" => Ok(Net::Lan),
            "tailscale" => Ok(Net::Tailscale),
            "both" => Ok(Net::Both),
            _ => Err(format!("unknown network {s:?}: lan, tailscale or both")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Net::Lan => "Wi-Fi",
            Net::Tailscale => "Tailscale",
            Net::Both => "Wi-Fi + Tailscale",
        }
    }
}

/// What the window can do with the phone server and ask it.
pub trait RemoteCtl: Send + Sync {
    fn status(&self) -> RemoteStatus;
    /// The pairing on offer: the URL is a secret, asked for only while the overlay shows it.
    fn pairing(&self) -> Option<RemotePairing>;
    /// Start listening and open a pairing (control: the phone may type; else view only).
    fn start(&self, control: bool) -> Result<(), String>;
    /// Look again at what the networks are (the overlay is opening). May take a moment.
    fn refresh(&self);
    /// The network the next start serves; kept for this run of the window.
    fn choose(&self, net: Net);
    /// The QR shows the next of the addresses being served.
    fn next_link(&self);
    /// Close the listener, end every connection, forget every device.
    fn stop(&self);
    /// A new QR; the old one dies.
    fn repair(&self, control: bool);
    fn revoke(&self, device: u32);
    fn revoke_all(&self);
    fn set_control(&self, device: u32, control: bool);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteStatus {
    pub on: bool,
    /// the ip:port it listens on (two are joined with "and")
    pub addr: Option<String>,
    /// the network served, or chosen for the next start
    pub net: Net,
    /// on: what each address a phone can use is ("Tailscale name", ...), and which one the QR shows
    pub links: Vec<String>,
    pub shown: usize,
    /// off: where it would listen ("192.168.1.10 (en1)"), or why it cannot (no LAN address)
    pub hint: Result<String, String>,
    /// the interfaces other than the first, for the hint
    pub others: Vec<String>,
    pub devices: Vec<RemoteDevice>,
    /// seconds the QR on offer has left, and whether it is for control
    pub qr: Option<(u64, bool)>,
    /// the last start failed with this
    pub error: Option<String>,
}

impl Default for RemoteStatus {
    fn default() -> Self {
        RemoteStatus { on: false, addr: None, net: Net::Lan, links: vec![], shown: 0, hint: Err(String::new()), others: vec![], devices: vec![], qr: None, error: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDevice {
    pub id: u32,
    pub label: String,
    pub control: bool,
    pub connected: usize,
    pub seen_ago_ms: u64,
}

#[derive(Clone, Debug)]
pub struct RemotePairing {
    pub url: String,
    /// dark modules, quiet zone included
    pub modules: Vec<Vec<bool>>,
    pub control: bool,
    pub expires_in_s: u64,
}

/// The phone app's hub as the window asks it: one per Mac, for every window (`master-agent hub`).
pub trait HubCtl: Send + Sync {
    /// The page is opening: start the hub if none runs, and follow it.
    fn open(&self);
    fn status(&self) -> HubStatus;
    /// A new pairing code (control: the phone may type; else view only).
    fn pair(&self, control: bool);
    /// Take the code off the offer.
    fn cancel(&self);
    fn choose(&self, net: Net);
    fn revoke(&self, device: &str);
    fn revoke_all(&self);
    fn set_control(&self, device: &str, control: bool);
}

#[derive(Clone, Debug, Default)]
pub struct HubStatus {
    /// the hub answered
    pub connected: bool,
    pub net: Net,
    pub pairing: Option<HubPairing>,
    pub devices: Vec<HubDevice>,
    /// windows and daemons behind it
    pub masters: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HubPairing {
    /// dark modules, quiet zone included (the URL is the secret and is not drawn)
    pub modules: Vec<Vec<bool>>,
    pub control: bool,
    pub left_s: u64,
}

/// What a device has to do about Tailscale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tail {
    #[default]
    No,
    /// only Tailscale addresses are served
    Needs,
    /// it came over Tailscale last time
    Away,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HubDevice {
    pub id: String,
    pub label: String,
    pub control: bool,
    pub connected: usize,
    pub seen_ago_ms: u64,
    pub tail: Tail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Main,
    Devices,
    /// the phone app: the hub's code
    App,
    AppDevices,
}

#[derive(Clone, Debug)]
pub struct View {
    pub page: Page,
    pub sel: usize,
    /// what the next QR is for
    pub control: bool,
}
impl View {
    pub fn new() -> View {
        View { page: Page::Main, sel: 0, control: true }
    }
}

/// The warning every screen that can start or show a pairing carries: the pane bytes are what the phone gets.
pub const WARNING: &str = "The phone sees everything these panes show, secrets included, and (control) can type into them. view-only: it can watch, not type.";

pub fn clock(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// The status chip's text: nothing while it is off; a dot while on, and how many phones are connected.
pub fn chip(st: &RemoteStatus, narrow: bool) -> Option<String> {
    if !st.on {
        return None;
    }
    let n: usize = st.devices.iter().filter(|d| d.connected > 0).count();
    Some(match (narrow, n) {
        (true, _) => " ◉ ".into(),
        (false, 0) => " ◉ phone ".into(),
        (false, n) => format!(" ◉ phone {n} "),
    })
}

/// How many text rows and columns the QR needs, as the window draws it (two modules per row).
pub fn qr_size(modules: &[Vec<bool>]) -> (u16, u16) {
    (modules.len().div_ceil(2) as u16, modules.first().map_or(0, |r| r.len() as u16))
}

/// The lines of the main page. `qr_rows`: how many blank rows to leave for the QR (the window paints it there; 0 = it does not fit, show the URL).
pub fn main_lines(st: &RemoteStatus, pairing: Option<&RemotePairing>, v: &View, qr_fits: Option<(u16, u16)>) -> Vec<String> {
    let mut l = vec![];
    if !st.on {
        l.push("Remote control is OFF: nothing listens on the network.".into());
        l.push("Watch and steer these panes from a phone: scan a QR, nothing to install.".into());
        l.push(String::new());
        let pick = |k: char, n: Net| format!("{}[{k}] {}", if st.net == n { "▸" } else { " " }, n.name());
        l.push(format!("Network: {}  {}  {}", pick('1', Net::Lan), pick('2', Net::Tailscale), pick('3', Net::Both)));
        l.push(match st.net {
            Net::Lan => "The phone must be on the same Wi-Fi.".into(),
            Net::Tailscale => "The phone needs Tailscale on, in the same tailnet; it can be anywhere. Nothing goes to the public internet.".into(),
            Net::Both => "Same Wi-Fi, or anywhere with Tailscale on in the same tailnet. Nothing goes to the public internet.".into(),
        });
        match &st.hint {
            Ok(a) => l.push(format!("It will listen on {a} only (not on every interface).")),
            Err(e) => l.push(format!("Cannot start: {e}")),
        }
        if let (Ok(_), false) = (&st.hint, st.others.is_empty()) {
            l.push(format!("Other addresses: {}. Start with --remote-web <ip> to use one.", st.others.join(", ")));
        }
        if let Some(e) = &st.error {
            l.push(format!("Last start failed: {e}"));
        }
        l.push(String::new());
        l.push(WARNING.into());
        l.push(String::new());
        l.push("[s] start (control)   [v] start (view only)   Esc close".into());
        l.push(APP_KEY.into());
        return l;
    }
    l.push(format!("Remote control is ON ({}): listening on {} only", st.net.name(), st.addr.as_deref().unwrap_or("?")));
    l.push(WARNING.into());
    l.push(String::new());
    match (pairing, st.qr) {
        (Some(p), _) => {
            match qr_fits {
                Some((rows, cols)) => {
                    // the window paints the QR over these rows, centred
                    l.extend((0..rows).map(|_| " ".repeat(cols as usize)));
                    l.push(String::new());
                }
                None => {
                    l.push("The window is too small for the QR (needs about 50x38): enlarge it, or type the address into the phone's browser.".into());
                    l.push(String::new());
                }
            }
            l.push(format!("Scan with the phone's camera · one use · {} left · {}", clock(p.expires_in_s), if p.control { "control" } else { "view only" }));
            l.push(p.url.clone());
            if st.links.len() > 1 {
                let what = st.links.get(st.shown).map_or("", String::as_str);
                l.push(format!("[t] QR and URL for the next address (now: {what}, {} of {})", st.shown + 1, st.links.len()));
            }
        }
        (None, _) => {
            l.push("No QR on offer (it was used or it ran out).".into());
        }
    }
    l.push(String::new());
    let n = st.devices.len();
    l.push(format!(
        "[r] new QR   [m] next QR: {}   [d] phones ({n})   [x] stop remote   Esc hide",
        if v.control { "control → view" } else { "view → control" }
    ));
    l
}

pub fn device_lines(st: &RemoteStatus, v: &View) -> Vec<String> {
    let mut l = vec![format!("Paired phones ({})", st.devices.len()), String::new()];
    if st.devices.is_empty() {
        l.push("none yet: [Esc] back, then [r] for a QR".into());
    }
    for (i, d) in st.devices.iter().enumerate() {
        let seen = if d.connected > 0 { "connected".to_string() } else { format!("seen {} ago", board::age(d.seen_ago_ms)) };
        l.push(format!("{} {:<22} {:<9} {}", if i == v.sel { ">" } else { " " }, d.label, if d.control { "control" } else { "view only" }, seen));
    }
    l.push(String::new());
    l.push("[↑↓] select   [m] view only ⇄ control   [r] revoke   [R] revoke all   Esc back".into());
    l
}

/// The browser page's way to the app's page.
const APP_KEY: &str = "[a] the Master Agent app: one pairing for every window";
/// What every screen that can show the app's code says.
pub const APP_WARNING: &str = "A paired phone reads every window's chats and questions, and (control) answers and sends for you.";

/// The app's page. `qr_fits`: as in [main_lines]; None with a code on offer: the window is too small for it.
pub fn app_lines(st: &HubStatus, qr_fits: Option<(u16, u16)>) -> Vec<String> {
    let mut l = vec!["Master Agent app: pair once, every master-agent window on this Mac shows up.".to_string(), String::new()];
    if !st.connected {
        l.push(match &st.error {
            Some(e) => format!("No hub: {e}"),
            None => "Starting the hub…".into(),
        });
        l.push(String::new());
        l.push("Esc back".into());
        return l;
    }
    let pick = |k: char, n: Net| format!("{}[{k}] {}", if st.net == n { "▸" } else { " " }, n.name());
    l.push(format!("Network: {}  {}  {}", pick('1', Net::Lan), pick('2', Net::Tailscale), pick('3', Net::Both)));
    l.push(match st.net {
        Net::Lan => "The phone must be on the same Wi-Fi.".into(),
        Net::Tailscale => "The phone needs Tailscale on, in the same tailnet; it can be anywhere.".into(),
        Net::Both => "Same Wi-Fi, or anywhere with Tailscale on in the same tailnet.".into(),
    });
    if let Some(e) = &st.error {
        l.push(format!("Problem: {e}"));
    }
    l.push(APP_WARNING.into());
    l.push(String::new());
    match &st.pairing {
        Some(p) => {
            match qr_fits {
                Some((rows, cols)) => {
                    l.extend((0..rows).map(|_| " ".repeat(cols as usize)));
                    l.push(String::new());
                }
                None => {
                    let (rows, cols) = qr_size(&p.modules);
                    l.push(format!("The window is too small for the code (it needs about {}x{}): enlarge it.", cols + 6, rows + 13));
                    l.push(String::new());
                }
            }
            l.push(format!("Scan in the Master Agent app · one use · {} left · {}", clock(p.left_s), if p.control { "control" } else { "view only" }));
        }
        None => l.push("No code on offer.".into()),
    }
    l.push(String::new());
    l.push(format!("[s] code (control)   [v] code (view only)   [d] paired devices ({})   Esc back", st.devices.len()));
    l
}

pub fn app_device_lines(st: &HubStatus, v: &View) -> Vec<String> {
    let mut l = vec![format!("Devices paired with the app ({})", st.devices.len()), String::new()];
    if st.devices.is_empty() {
        l.push("none yet: [Esc] back, then [s] for a code".into());
    }
    for (i, d) in st.devices.iter().enumerate() {
        let seen = if d.connected > 0 { "connected".to_string() } else { format!("seen {} ago", board::age(d.seen_ago_ms)) };
        let tail = match d.tail {
            Tail::No => "",
            Tail::Needs => "  needs Tailscale on the phone",
            Tail::Away => "  last over Tailscale",
        };
        l.push(format!("{} {:<22} {:<9} {}{tail}", if i == v.sel { ">" } else { " " }, d.label, if d.control { "control" } else { "view only" }, seen));
    }
    l.push(String::new());
    l.push("A device not seen for 7 days pairs again.".into());
    l.push("[↑↓] select   [m] view only ⇄ control   [r] revoke   [R] revoke all   Esc back".into());
    l
}

/// What a key does on the app's pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAct {
    None,
    /// back to the browser page's panel, or out when this window has none
    Back,
    Choose(Net),
    Pair(bool),
    Revoke(String),
    RevokeAll,
    SetControl(String, bool),
}

pub fn app_key(v: &mut View, st: &HubStatus, k: char, arrow: i8) -> AppAct {
    if v.page == Page::App {
        return match k {
            '1' => AppAct::Choose(Net::Lan),
            '2' => AppAct::Choose(Net::Tailscale),
            '3' => AppAct::Choose(Net::Both),
            's' => AppAct::Pair(true),
            'v' => AppAct::Pair(false),
            'd' => {
                (v.page, v.sel) = (Page::AppDevices, 0);
                AppAct::None
            }
            '\x1b' | 'q' => AppAct::Back,
            _ => AppAct::None,
        };
    }
    let n = st.devices.len();
    v.sel = v.sel.min(n.saturating_sub(1));
    if arrow != 0 && n > 0 {
        v.sel = (v.sel as i64 + arrow as i64).rem_euclid(n as i64) as usize;
        return AppAct::None;
    }
    match (k, st.devices.get(v.sel)) {
        ('\x1b' | 'q', _) => {
            v.page = Page::App;
            AppAct::None
        }
        ('r', Some(d)) => AppAct::Revoke(d.id.clone()),
        ('R', _) => AppAct::RevokeAll,
        ('m', Some(d)) => AppAct::SetControl(d.id.clone(), !d.control),
        _ => AppAct::None,
    }
}

/// What a key does in the overlay. The window carries the action out against the server and redraws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    Start(bool),
    Choose(Net),
    NextLink,
    Stop,
    Repair(bool),
    Revoke(u32),
    RevokeAll,
    SetControl(u32, bool),
    /// open the app's page
    App,
}

pub fn key(v: &mut View, st: &RemoteStatus, k: char, arrow: i8) -> Act {
    match v.page {
        Page::Main if !st.on => match k {
            's' => Act::Start(true),
            'v' => Act::Start(false),
            '1' => Act::Choose(Net::Lan),
            '2' => Act::Choose(Net::Tailscale),
            '3' => Act::Choose(Net::Both),
            'a' => Act::App,
            '\x1b' | 'q' => Act::Close,
            _ => Act::None,
        },
        Page::Main => match k {
            'a' => Act::App,
            'r' => Act::Repair(v.control),
            'm' => {
                v.control = !v.control;
                Act::Repair(v.control)
            }
            'd' => {
                v.page = Page::Devices;
                v.sel = 0;
                Act::None
            }
            't' => Act::NextLink,
            'x' => Act::Stop,
            '\x1b' | 'q' => Act::Close,
            _ => Act::None,
        },
        // the app's pages have their own keys (app_key)
        Page::App | Page::AppDevices => Act::None,
        Page::Devices => {
            let n = st.devices.len();
            if arrow != 0 && n > 0 {
                v.sel = (v.sel as i64 + arrow as i64).rem_euclid(n as i64) as usize;
                return Act::None;
            }
            let sel = st.devices.get(v.sel);
            match (k, sel) {
                ('\x1b' | 'q', _) => {
                    v.page = Page::Main;
                    Act::None
                }
                ('r', Some(d)) => Act::Revoke(d.id),
                ('R', _) => Act::RevokeAll,
                ('m', Some(d)) => Act::SetControl(d.id, !d.control),
                _ => Act::None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: u32, label: &str, control: bool, connected: usize) -> RemoteDevice {
        RemoteDevice { id, label: label.into(), control, connected, seen_ago_ms: 3 * 3600 * 1000 }
    }
    fn on(devices: Vec<RemoteDevice>) -> RemoteStatus {
        RemoteStatus { on: true, addr: Some("192.168.1.10:50436".into()), hint: Ok("x".into()), devices, qr: Some((100, true)), ..Default::default() }
    }
    fn off() -> RemoteStatus {
        RemoteStatus { hint: Ok("192.168.1.10 (en1)".into()), ..Default::default() }
    }

    #[test]
    fn off_says_nothing_listens_names_the_address_and_warns() {
        let t = main_lines(&off(), None, &View::new(), None).join("\n");
        assert!(t.contains("OFF: nothing listens"), "{t}");
        assert!(t.contains("192.168.1.10 (en1) only"), "{t}");
        assert!(t.contains("secrets included"), "{t}");
        assert!(t.contains("[s] start (control)") && t.contains("[v] start (view only)"));
        let none = RemoteStatus { hint: Err("no LAN address: connect to Wi-Fi".into()), ..Default::default() };
        assert!(main_lines(&none, None, &View::new(), None).join("\n").contains("Cannot start: no LAN address"));
    }

    #[test]
    fn the_network_is_chosen_before_the_start_and_a_missing_tailscale_says_why() {
        let t = main_lines(&off(), None, &View::new(), None).join("\n");
        assert!(t.contains("▸[1] Wi-Fi   [2] Tailscale   [3] Wi-Fi + Tailscale"), "{t}");
        let st = RemoteStatus { net: Net::Tailscale, hint: Err("Tailscale is stopped".into()), ..Default::default() };
        let t = main_lines(&st, None, &View::new(), None).join("\n");
        assert!(t.contains("▸[2] Tailscale") && t.contains("Cannot start: Tailscale is stopped"), "{t}");
        let mut v = View::new();
        for (k, n) in [('1', Net::Lan), ('2', Net::Tailscale), ('3', Net::Both)] {
            assert_eq!(key(&mut v, &off(), k, 0), Act::Choose(n));
        }
        assert_eq!(key(&mut v, &on(vec![]), 't', 0), Act::NextLink);
    }

    #[test]
    fn with_several_addresses_the_page_says_which_the_qr_is_for() {
        let p = RemotePairing { url: "http://a.ts.net:1/#t=ab".into(), modules: vec![vec![true; 45]; 45], control: true, expires_in_s: 60 };
        let st = RemoteStatus { net: Net::Tailscale, links: vec!["Tailscale name".into(), "Tailscale IP".into()], ..on(vec![]) };
        let t = main_lines(&st, Some(&p), &View::new(), None).join("\n");
        assert!(t.contains("ON (Tailscale)") && t.contains("Tailscale name, 1 of 2"), "{t}");
    }

    #[test]
    fn on_shows_the_qr_rows_the_url_and_the_clock() {
        let p = RemotePairing { url: "http://192.168.1.10:50436/#t=ab&k=cd".into(), modules: vec![vec![true; 45]; 45], control: false, expires_in_s: 102 };
        let l = main_lines(&on(vec![]), Some(&p), &View::new(), Some(qr_size(&p.modules)));
        assert_eq!(qr_size(&p.modules), (23, 45));
        assert_eq!(l.iter().filter(|x| x.trim().is_empty() && x.len() == 45).count(), 23, "rows kept for the QR");
        let t = l.join("\n");
        assert!(t.contains("1:42 left · view only") && t.contains("http://192.168.1.10:50436/#t=ab&k=cd"), "{t}");
        let small = main_lines(&on(vec![]), Some(&p), &View::new(), None).join("\n");
        assert!(small.contains("too small for the QR") && small.contains("#t=ab"), "the URL is still there: {small}");
        let spent = main_lines(&on(vec![]), None, &View::new(), None).join("\n");
        assert!(spent.contains("No QR on offer") && spent.contains("[r] new QR"));
    }

    #[test]
    fn the_app_page_offers_one_code_and_the_device_list_says_who_needs_tailscale() {
        let mut v = View::new();
        assert_eq!(key(&mut v, &off(), 'a', 0), Act::App);
        assert_eq!(key(&mut v, &on(vec![]), 'a', 0), Act::App);
        assert!(main_lines(&off(), None, &v, None).join("\n").contains("[a] the Master Agent app"));
        v.page = Page::App;
        let dev = |id: &str, control, tail| HubDevice { id: id.into(), label: id.into(), control, connected: 0, seen_ago_ms: 3 * 3600 * 1000, tail };
        let mut st = HubStatus { connected: true, net: Net::Both, devices: vec![dev("iPhone", true, Tail::Needs), dev("Pixel", false, Tail::No)], ..HubStatus::default() };
        let t = app_lines(&st, None).join("\n");
        assert!(t.contains("▸[3] Wi-Fi + Tailscale") && t.contains("No code on offer") && t.contains("paired devices (2)"), "{t}");
        st.pairing = Some(HubPairing { modules: vec![vec![true; 45]; 45], control: false, left_s: 61 });
        assert!(app_lines(&st, None).join("\n").contains("too small for the code"));
        let t = app_lines(&st, Some((23, 45))).join("\n");
        assert!(t.contains("one use · 1:01 left · view only"), "{t}");
        assert_eq!(app_key(&mut v, &st, 's', 0), AppAct::Pair(true));
        assert_eq!(app_key(&mut v, &st, '2', 0), AppAct::Choose(Net::Tailscale));
        assert_eq!(app_key(&mut v, &st, 'd', 0), AppAct::None);
        let t = app_device_lines(&st, &v).join("\n");
        assert!(t.contains("> iPhone") && t.contains("needs Tailscale on the phone"), "{t}");
        assert!(!t.lines().any(|l| l.contains("Pixel") && l.contains("Tailscale")), "{t}");
        assert_eq!(app_key(&mut v, &st, '\0', 1), AppAct::None);
        assert_eq!(app_key(&mut v, &st, 'm', 0), AppAct::SetControl("Pixel".into(), true));
        assert_eq!(app_key(&mut v, &st, 'r', 0), AppAct::Revoke("Pixel".into()));
        assert_eq!(app_key(&mut v, &st, '\x1b', 0), AppAct::None);
        assert_eq!(v.page, Page::App);
        assert_eq!(app_key(&mut v, &st, '\x1b', 0), AppAct::Back);
    }

    #[test]
    fn the_chip_is_there_only_while_on_and_counts_connected_phones() {
        assert_eq!(chip(&off(), false), None);
        assert_eq!(chip(&on(vec![]), false).as_deref(), Some(" ◉ phone "));
        assert_eq!(chip(&on(vec![dev(1, "a", true, 1), dev(2, "b", true, 0), dev(3, "c", false, 2)]), false).as_deref(), Some(" ◉ phone 2 "));
        assert_eq!(chip(&on(vec![]), true).as_deref(), Some(" ◉ "));
    }

    #[test]
    fn keys_start_stop_repair_and_walk_the_device_list() {
        let mut v = View::new();
        assert_eq!(key(&mut v, &off(), 's', 0), Act::Start(true));
        assert_eq!(key(&mut v, &off(), 'v', 0), Act::Start(false));
        let st = on(vec![dev(7, "iPhone", true, 1), dev(9, "Pixel", false, 0)]);
        assert_eq!(key(&mut v, &st, 'r', 0), Act::Repair(true));
        assert_eq!(key(&mut v, &st, 'm', 0), Act::Repair(false), "m flips what the next QR is for and shows it at once");
        assert!(!v.control);
        assert_eq!(key(&mut v, &st, 'x', 0), Act::Stop);
        assert_eq!(key(&mut v, &st, 'd', 0), Act::None);
        assert_eq!(v.page, Page::Devices);
        assert_eq!(key(&mut v, &st, '\0', 1), Act::None);
        assert_eq!(v.sel, 1);
        assert_eq!(key(&mut v, &st, 'r', 0), Act::Revoke(9));
        assert_eq!(key(&mut v, &st, 'm', 0), Act::SetControl(9, true), "a view-only phone is given control");
        assert_eq!(key(&mut v, &st, 'R', 0), Act::RevokeAll);
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::None);
        assert_eq!(v.page, Page::Main, "Esc on the list goes back, not out");
        assert_eq!(key(&mut v, &st, '\x1b', 0), Act::Close);
    }

    #[test]
    fn the_device_list_shows_mode_and_whether_it_is_connected() {
        let st = on(vec![dev(1, "iPhone 15", true, 1), dev(2, "Pixel", false, 0)]);
        let t = device_lines(&st, &View { page: Page::Devices, sel: 1, control: true }).join("\n");
        assert!(t.contains("  iPhone 15") && t.contains("control   connected"), "{t}");
        assert!(t.contains("> Pixel") && t.contains("view only seen 3h ago"), "{t}");
    }
}
