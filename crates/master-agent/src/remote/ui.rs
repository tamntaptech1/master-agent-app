//! The window's view of the server: ma-ui's trait over the real thing.
use super::{Mode, Net, Remote};
use ma_ui::remote::{RemoteCtl, RemoteDevice, RemotePairing, RemoteStatus};

fn mode(control: bool) -> Mode {
    if control {
        Mode::Control
    } else {
        Mode::View
    }
}

impl RemoteCtl for Remote {
    fn status(&self) -> RemoteStatus {
        let s = Remote::status(self);
        let ifaces = self.interfaces();
        let named = |a: std::net::SocketAddr| ifaces.iter().find(|i| std::net::IpAddr::V4(i.ip) == a.ip()).map_or(a.ip().to_string(), |i| format!("{} ({})", i.ip, i.name));
        // off: what a start would listen on (nothing is run to find out: Tailscale's last answer is used)
        let hint = self.endpoints(s.net).map(|eps| {
            let say = |e: &super::Endpoint| match &e.tail {
                Some(n) => format!("{} (Tailscale{})", e.bind.ip(), n.as_ref().map_or(String::new(), |n| format!(", {n}"))),
                None => named(e.bind),
            };
            eps.iter().map(say).collect::<Vec<_>>().join(" and ")
        });
        let now = super::unix_ms();
        RemoteStatus {
            on: s.on,
            addr: (!s.addrs.is_empty()).then(|| s.addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(" and ")),
            hint,
            others: if s.net == Net::Lan { ifaces.iter().skip(1).map(|i| format!("{} ({})", i.ip, i.name)).collect() } else { vec![] },
            net: s.net,
            links: s.links.iter().map(|l| l.label.to_string()).collect(),
            shown: s.shown,
            devices: s.devices.iter().map(|d| RemoteDevice { id: d.id, label: d.label.clone(), control: d.mode == Mode::Control, connected: d.connected, seen_ago_ms: now.saturating_sub(d.last_seen_ms) }).collect(),
            qr: s.pairing.map(|(m, left)| (left, m == Mode::Control)),
            error: s.error,
        }
    }
    fn pairing(&self) -> Option<RemotePairing> {
        Remote::pairing(self).map(|p| RemotePairing { url: p.url, modules: p.modules, control: p.mode == Mode::Control, expires_in_s: p.expires_in_s })
    }
    fn start(&self, control: bool) -> Result<(), String> {
        Remote::start(self, mode(control))
    }
    fn refresh(&self) {
        let _ = Remote::refresh(self);
    }
    fn choose(&self, net: Net) {
        Remote::choose(self, net)
    }
    fn next_link(&self) {
        Remote::next_link(self)
    }
    fn stop(&self) {
        Remote::stop(self)
    }
    fn repair(&self, control: bool) {
        Remote::repair(self, mode(control));
    }
    fn revoke(&self, device: u32) {
        Remote::revoke(self, device);
    }
    fn revoke_all(&self) {
        Remote::revoke_all(self)
    }
    fn set_control(&self, device: u32, control: bool) {
        Remote::set_mode(self, device, mode(control));
    }
}
