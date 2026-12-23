//! Which addresses the hub listens on and tells devices to try: this Mac's LAN address (and its Bonjour name, which stays when the address
//! changes), its tailnet name and address, or both. Never every interface.
use crate::remote::{Iface, Net, Tailnet};
use std::net::{IpAddr, SocketAddr};

/// One place a device can try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub tailnet: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Plan {
    /// the addresses to listen on, each with whether it is the tailnet's
    pub binds: Vec<(IpAddr, bool)>,
    /// what the QR and the devices are given, in the order to try
    pub hosts: Vec<Host>,
    /// the network that is served: the one chosen, or the one picked when none was
    pub net: Net,
    pub error: Option<String>,
}

pub fn parse(net: Option<&str>) -> Option<Net> {
    net.and_then(|n| Net::parse(n).ok())
}

pub fn name(net: Net) -> &'static str {
    match net {
        Net::Lan => "lan",
        Net::Tailscale => "tailscale",
        Net::Both => "both",
    }
}

/// `listen` names the one address instead (`hub run --listen`: tests, a Mac with an unusual network). `local`: this Mac's Bonjour name.
pub fn plan(chosen: Option<Net>, listen: Option<SocketAddr>, lan: &[Iface], tail: &Result<Tailnet, String>, local: Option<&str>) -> Plan {
    let net = chosen.unwrap_or(if lan.is_empty() && tail.is_ok() { Net::Tailscale } else { Net::Lan });
    let mut p = Plan { net, ..Plan::default() };
    let host = |name: String, tailnet| Host { name, tailnet };
    if let Some(a) = listen {
        p.binds.push((a.ip(), false));
        p.hosts.push(host(a.ip().to_string(), false));
        return p;
    }
    if net != Net::Tailscale {
        match lan.first() {
            Some(i) => {
                p.binds.push((IpAddr::V4(i.ip), false));
                p.hosts.push(host(i.ip.to_string(), false));
                p.hosts.extend(local.map(|n| host(n.to_string(), false)));
            }
            None => p.error = Some("no Wi-Fi or Ethernet address on this Mac".into()),
        }
    }
    if net != Net::Lan {
        match tail {
            Ok(t) => {
                p.binds.push((IpAddr::V4(t.ip), true));
                p.hosts.extend(t.name.iter().map(|n| host(n.clone(), true)));
                p.hosts.push(host(t.ip.to_string(), true));
            }
            Err(e) => p.error = Some(e.clone()),
        }
    }
    p
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let o = std::process::Command::new(cmd).args(args).stderr(std::process::Stdio::null()).output().ok()?;
    let s = String::from_utf8(o.stdout).ok()?.trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// The name people know this Mac by.
pub fn computer_name() -> String {
    output("/usr/sbin/scutil", &["--get", "ComputerName"]).or_else(|| output("hostname", &[])).unwrap_or_else(|| "Mac".into())
}

/// `<name>.local`, which the phone resolves on the same network whatever address the Mac was given.
pub fn local_name() -> Option<String> {
    output("/usr/sbin/scutil", &["--get", "LocalHostName"]).map(|n| format!("{}.local", n.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan() -> Vec<Iface> {
        vec![Iface { name: "en0".into(), ip: "192.168.1.10".parse().unwrap() }]
    }
    fn tail() -> Result<Tailnet, String> {
        Ok(Tailnet { ip: "100.101.102.103".parse().unwrap(), name: Some("mac.t.ts.net".into()) })
    }
    fn hosts(p: &Plan) -> Vec<&str> {
        p.hosts.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn both_carries_every_address_and_one_network_only_its_own() {
        let both = plan(Some(Net::Both), None, &lan(), &tail(), Some("mac.local"));
        assert_eq!(hosts(&both), ["192.168.1.10", "mac.local", "mac.t.ts.net", "100.101.102.103"]);
        assert_eq!(both.binds.iter().map(|b| b.0.to_string()).collect::<Vec<_>>(), ["192.168.1.10", "100.101.102.103"]);
        assert_eq!(hosts(&plan(Some(Net::Lan), None, &lan(), &tail(), Some("mac.local"))), ["192.168.1.10", "mac.local"]);
        let t = plan(Some(Net::Tailscale), None, &lan(), &tail(), Some("mac.local"));
        assert!(hosts(&t) == ["mac.t.ts.net", "100.101.102.103"] && t.hosts.iter().all(|h| h.tailnet), "{t:?}");
    }

    #[test]
    fn a_missing_network_is_said_and_the_other_one_is_still_served() {
        let off = Err("Tailscale is stopped".to_string());
        let p = plan(Some(Net::Both), None, &lan(), &off, None);
        assert_eq!((hosts(&p), p.error.as_deref()), (vec!["192.168.1.10"], Some("Tailscale is stopped")));
        let p = plan(Some(Net::Tailscale), None, &lan(), &off, None);
        assert!(p.binds.is_empty() && p.error.is_some(), "never the LAN in its place");
        assert_eq!(plan(None, None, &[], &tail(), None).net, Net::Tailscale, "not chosen and no Wi-Fi: the tailnet");
        assert_eq!(plan(None, None, &lan(), &tail(), None).net, Net::Lan);
    }
}
