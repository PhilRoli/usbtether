//! macOS network configuration for the tether, and the guarantees that it is
//! undone: on normal exit (Drop), on Ctrl+C, and — via a detached guard
//! process — even if this process is killed outright.

use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use std::net::Ipv4Addr;

use crate::packet::Lease;

const SVC: &str = "State:/Network/Service/usbtether";
const SPLIT_DEFAULT: [&str; 2] = ["0.0.0.0/1", "128.0.0.0/1"];

fn run(cmd: &str, args: &[&str]) -> io::Result<()> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{cmd} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// Run an scutil script. scutil exits 0 even when a command fails and reports
/// the failure on stdout instead ("Permission denied"); the commands used here
/// print nothing on success, so any output at all is an error.
fn scutil(script: &str) -> io::Result<()> {
    let mut child = Command::new("/usr/sbin/scutil")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Dropping stdin at the end of this statement gives scutil its EOF.
    child.stdin.take().unwrap().write_all(script.as_bytes())?;
    let out = child.wait_with_output()?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let said = said.trim();
    if !out.status.success() || !said.is_empty() {
        return Err(io::Error::other(format!("scutil: {said} ({})", out.status)));
    }
    Ok(())
}

/// Drop our DNS/service registration. Safe to call when none exists.
pub fn remove_dns() {
    let _ = scutil(&format!("remove {SVC}/IPv4\nremove {SVC}/DNS\n"));
}

/// Watch this process from a detached shell and remove the DNS registration
/// once it is gone, however it died. Routes need no guard: they live on the
/// utun interface, which the kernel destroys with the process.
pub fn spawn_guard() -> io::Result<()> {
    let pid = std::process::id();
    // If a new usbtetherd is already up by the time we notice the old one is
    // gone, the DNS entry is the new one's: leave it.
    let script = format!(
        "while kill -0 {pid} 2>/dev/null; do sleep 1; done; \
         /usr/bin/pgrep -qx usbtetherd || \
         printf 'remove {SVC}/IPv4\\nremove {SVC}/DNS\\n' | /usr/sbin/scutil"
    );
    unsafe {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .pre_exec(|| {
                libc::setsid();
                Ok(())
            })
            .spawn()?;
    }
    Ok(())
}

/// The tether's addresses, routes and DNS, removed again on drop.
pub struct NetConfig {
    ifname: String,
}

impl NetConfig {
    /// `test`: only sockets bound to the interface use it (scoped default
    /// route, no DNS change), so the rest of the Mac keeps its connection.
    pub fn apply(ifname: &str, lease: &Lease, mtu: u32, test: bool) -> io::Result<NetConfig> {
        // Constructed first so a failure part-way through still cleans up.
        let cfg = NetConfig {
            ifname: ifname.to_string(),
        };
        let (ip, router) = (lease.ip.to_string(), lease.router.to_string());

        // Point-to-point to the phone: everything we send goes to it anyway.
        run(
            "/sbin/ifconfig",
            &[
                ifname,
                "inet",
                &ip,
                &router,
                "netmask",
                "255.255.255.255",
                "mtu",
                &mtu.to_string(),
                "up",
            ],
        )?;
        if test {
            run(
                "/sbin/route",
                &["-q", "-n", "add", "-ifscope", ifname, "default", &router],
            )?;
            return Ok(cfg);
        }

        // Two /1 routes beat the existing default without replacing it, so
        // Wi-Fi's own route comes back untouched the moment we go away.
        for net in SPLIT_DEFAULT {
            run(
                "/sbin/route",
                &["-q", "-n", "add", "-net", net, "-interface", ifname],
            )?;
        }

        // Register with configd so DNS works (and apps see a network) even
        // with Wi-Fi off. The phone runs a DNS proxy at its own address.
        let dns = lease
            .dns
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        scutil(&format!(
            "d.init\n\
             d.add Addresses * {ip}\n\
             d.add DestAddresses * {router}\n\
             d.add InterfaceName {ifname}\n\
             d.add Router {router}\n\
             set {SVC}/IPv4\n\
             d.init\n\
             d.add ServerAddresses * {dns}\n\
             d.add SupplementalMatchDomains * \"\"\n\
             set {SVC}/DNS\n"
        ))?;
        Ok(cfg)
    }
}

impl Drop for NetConfig {
    fn drop(&mut self) {
        remove_dns();
        for net in SPLIT_DEFAULT {
            let _ = run(
                "/sbin/route",
                &[
                    "-q",
                    "-n",
                    "delete",
                    "-net",
                    net,
                    "-interface",
                    &self.ifname,
                ],
            );
        }
    }
}

/// An IPv4 address configured on this Mac.
#[derive(Clone, Copy, Debug)]
pub struct LocalAddr {
    pub addr: Ipv4Addr,
    /// The netmask, only for an up broadcast interface (Wi-Fi, Ethernet): the
    /// LAN whose hosts are reached on-link. None for loopback, point-to-point
    /// (VPN utuns) and interfaces that are down.
    pub lan_mask: Option<Ipv4Addr>,
}

impl LocalAddr {
    /// True if `a` is a host on this address's LAN (or the address itself).
    fn on_lan(&self, a: Ipv4Addr) -> bool {
        self.lan_mask.is_some_and(|m| {
            let m = u32::from(m);
            m != 0 && u32::from(a) & m == u32::from(self.addr) & m
        })
    }
}

/// Every IPv4 address currently configured on any local interface.
pub fn local_ipv4_addrs() -> io::Result<Vec<LocalAddr>> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let ipv4 = |sa: *const libc::sockaddr| -> Option<Ipv4Addr> {
        // SAFETY: a non-null sockaddr from getifaddrs; AF_INET ones are sockaddr_in.
        if sa.is_null() || unsafe { (*sa).sa_family } as i32 != libc::AF_INET {
            return None;
        }
        let sin = unsafe { &*(sa as *const libc::sockaddr_in) };
        Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
    };
    let mut cur = list;
    while !cur.is_null() {
        // SAFETY: `cur` is a node of the list getifaddrs returned, valid until freeifaddrs.
        let ifa = unsafe { &*cur };
        if let Some(addr) = ipv4(ifa.ifa_addr) {
            let flags = ifa.ifa_flags as libc::c_int;
            let lan = flags & libc::IFF_UP != 0
                && flags & libc::IFF_BROADCAST != 0
                && flags & (libc::IFF_POINTOPOINT | libc::IFF_LOOPBACK) == 0;
            out.push(LocalAddr {
                addr,
                lan_mask: if lan { ipv4(ifa.ifa_netmask) } else { None },
            });
        }
        cur = ifa.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    Ok(out)
}

/// The gateways of this Mac's IPv4 routes (`G` flag in `netstat -rn`):
/// the default routers of Wi-Fi, Ethernet, VPNs.
pub fn gateways() -> io::Result<Vec<Ipv4Addr>> {
    let out = Command::new("/usr/sbin/netstat")
        .args(["-rn", "-f", "inet"])
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "netstat exited with {}",
            out.status
        )));
    }
    Ok(parse_gateways(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_gateways(table: &str) -> Vec<Ipv4Addr> {
    table
        .lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let (_dest, gw, flags) = (cols.next()?, cols.next()?, cols.next()?);
            if !flags.contains('G') {
                return None;
            }
            gw.parse().ok()
        })
        .collect()
}

/// Vet the phone's lease against this Mac's addresses and gateways. Refused:
/// an ip or router this Mac already uses or that is one of its gateways. The
/// tether makes the router a /32 host route over USB, which would take over
/// that gateway (in `--test` mode, cutting off Wi-Fi). Mere subnet overlap is
/// allowed: large Wi-Fi networks (10.0.0.0/8) can contain the phone's whole
/// tethering subnet. DNS servers on a LAN are dropped, falling back to the
/// router.
pub fn vet_lease(
    mut lease: Lease,
    local: &[LocalAddr],
    gateways: &[Ipv4Addr],
) -> Result<Lease, String> {
    if local
        .iter()
        .any(|l| l.addr == lease.ip || l.addr == lease.router)
    {
        return Err(format!(
            "phone's lease ({} via {}) collides with an address already on this Mac; refusing it",
            lease.ip, lease.router
        ));
    }
    if let Some(gw) = [lease.ip, lease.router]
        .into_iter()
        .find(|a| gateways.contains(a))
    {
        return Err(format!(
            "phone's lease ({} via {}) uses {gw}, already a gateway of this Mac (e.g. the Wi-Fi router); refusing it",
            lease.ip, lease.router
        ));
    }
    lease
        .dns
        .retain(|d| !local.iter().any(|l| l.addr == *d || l.on_lan(*d)));
    if lease.dns.is_empty() {
        lease.dns.push(lease.router);
    }
    Ok(lease)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn lease(ip: [u8; 4], router: [u8; 4]) -> Lease {
        Lease {
            ip: Ipv4Addr::from(ip),
            mask: Ipv4Addr::new(255, 255, 255, 0),
            router: Ipv4Addr::from(router),
            dns: vec![],
            lease_secs: 3600,
            server: Ipv4Addr::from(router),
            server_mac: [0; 6],
        }
    }

    fn wifi(addr: [u8; 4]) -> LocalAddr {
        LocalAddr {
            addr: Ipv4Addr::from(addr),
            lan_mask: Some(Ipv4Addr::new(255, 255, 255, 0)),
        }
    }

    fn vpn(addr: [u8; 4]) -> LocalAddr {
        LocalAddr {
            addr: Ipv4Addr::from(addr),
            lan_mask: None,
        }
    }

    #[test]
    fn lease_colliding_with_local_address_is_rejected() {
        for local in [wifi([192, 168, 1, 10]), vpn([192, 168, 1, 10])] {
            assert!(
                vet_lease(lease([192, 168, 1, 10], [192, 168, 42, 129]), &[local], &[]).is_err()
            );
            assert!(vet_lease(lease([192, 168, 42, 5], [192, 168, 1, 10]), &[local], &[]).is_err());
        }
    }

    #[test]
    fn router_that_is_a_gateway_is_rejected_but_subnet_overlap_is_allowed() {
        let local = [wifi([192, 168, 1, 10])];
        let gw = [Ipv4Addr::new(192, 168, 1, 1)];
        // The router would become a /32 over USB and shadow the Wi-Fi gateway.
        assert!(vet_lease(lease([192, 168, 1, 77], [192, 168, 1, 1]), &local, &gw).is_err());
        // Nor may our own address be the gateway's.
        assert!(vet_lease(lease([192, 168, 1, 1], [192, 168, 1, 77]), &local, &gw).is_err());
        // Another host on the LAN: allowed, so a 10.0.0.0/8 campus network does
        // not block a phone that tethers on 10.206.150.0/24.
        assert!(vet_lease(lease([192, 168, 1, 77], [192, 168, 1, 2]), &local, &gw).is_ok());
        let campus = [LocalAddr {
            addr: Ipv4Addr::new(10, 3, 4, 5),
            lan_mask: Some(Ipv4Addr::new(255, 0, 0, 0)),
        }];
        let lease = lease([10, 206, 150, 89], [10, 206, 150, 207]);
        assert!(vet_lease(lease, &campus, &[Ipv4Addr::new(10, 0, 0, 1)]).is_ok());
    }

    #[test]
    fn gateways_are_read_from_the_g_flag_only() {
        let table = "Routing tables\n\nInternet:\n\
            Destination        Gateway            Flags               Netif Expire\n\
            0/1                utun5              UScg                utun5\n\
            default            link#34            UCSg                utun6\n\
            default            192.168.1.1        UGScg                 en0\n\
            default            10.206.150.207     UGScIg              utun5\n\
            10.206.150.207     10.206.150.89      UHr                 utun5\n\
            127                127.0.0.1          UCS                   lo0\n";
        assert_eq!(
            parse_gateways(table),
            [
                Ipv4Addr::new(192, 168, 1, 1),
                Ipv4Addr::new(10, 206, 150, 207)
            ]
        );
        assert!(gateways().is_ok());
    }

    #[test]
    fn dns_on_a_lan_is_dropped_and_falls_back_to_the_router() {
        let local = [wifi([192, 168, 1, 10])];
        let mut l = lease([10, 0, 0, 2], [10, 0, 0, 1]);
        l.dns = vec![Ipv4Addr::new(192, 168, 1, 53), Ipv4Addr::new(1, 1, 1, 1)];
        assert_eq!(
            vet_lease(l.clone(), &local, &[]).unwrap().dns,
            [Ipv4Addr::new(1, 1, 1, 1)]
        );
        l.dns = vec![Ipv4Addr::new(192, 168, 1, 53)];
        assert_eq!(
            vet_lease(l, &local, &[]).unwrap().dns,
            [Ipv4Addr::new(10, 0, 0, 1)]
        );
    }

    #[test]
    fn local_addrs_include_loopback_without_a_lan() {
        let local = local_ipv4_addrs().unwrap();
        let lo = local
            .iter()
            .find(|l| l.addr == Ipv4Addr::new(127, 0, 0, 1))
            .unwrap();
        assert!(lo.lan_mask.is_none());
    }

    #[test]
    fn empty_local_list_never_collides() {
        assert!(vet_lease(lease([10, 0, 0, 2], [10, 0, 0, 1]), &[], &[]).is_ok());
    }

    #[test]
    fn scutil_reports_a_failed_command_despite_exit_status_0() {
        let e = scutil("no_such_command\n").unwrap_err();
        assert!(e.to_string().contains("no_such_command"), "{e}");
        scutil("d.init\nd.add Probe 1\n").unwrap();
    }
}
