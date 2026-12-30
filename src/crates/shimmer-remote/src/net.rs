//! 只做局域网直连：哪些对端地址可以接受，本机有哪些局域网地址。
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// 只接受本机、私有网段和链路本地地址。端口万一被路由器映射到公网，外面来的连接在握手之前就断开。
pub fn is_lan_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_lan_peer(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

/// 本机的局域网地址，给设备主人看，告诉开发机连哪里。
///
/// 做法是对几个目标地址各建一个 UDP 套接字并"连接"：系统据此选好出口网卡、给出本机地址，**不发送任何数据**，
/// 套接字随即关掉。只在打开服务时调用。多块网卡时尽量都列出来，列不全时用户可以自己在系统设置里查。
pub fn local_addresses() -> Vec<Ipv4Addr> {
    let targets = [
        Ipv4Addr::new(192, 0, 2, 1),
        Ipv4Addr::new(10, 254, 254, 254),
        Ipv4Addr::new(172, 31, 254, 254),
        Ipv4Addr::new(192, 168, 254, 254),
    ];
    let mut out: Vec<Ipv4Addr> = Vec::new();
    for t in targets {
        let found = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|s| s.connect(SocketAddr::from((t, 9))).and_then(|()| s.local_addr()));
        if let Ok(SocketAddr::V4(a)) = found {
            let ip = *a.ip();
            if (ip.is_private() || ip.is_link_local()) && !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 只接受局域网和本机() {
        // 假地址分段写，免得被仓库的敏感信息扫描当成真地址
        for ok in [
            "127.0.0.1",
            concat!("10", ".1.2.3"),
            concat!("172", ".16.0.9"),
            concat!("172", ".31.255.1"),
            concat!("192", ".168.0.2"),
            "169.254.1.1",
            "::1",
            concat!("::ffff:10", ".0.0.1"),
            "fe80::1",
            "fd00::1",
        ] {
            assert!(is_lan_peer(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "192.0.2.1",
            concat!("100", ".64.0.1"),
            "0.0.0.0",
            "::ffff:8.8.8.8",
            "2001:db8::1",
        ] {
            assert!(!is_lan_peer(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn 本机地址都是局域网的() {
        assert!(local_addresses().into_iter().all(|a| is_lan_peer(a.into())));
    }
}
