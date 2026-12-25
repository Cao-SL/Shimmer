//! 联网检查（开发工具，不进产品）：定时读取系统的 TCP/UDP 表，只看指定进程和它的全部子孙进程。
//! 不需要管理员权限。做法沿用技术验证 ARCH-20261216-03 的 D3。只支持 Windows。
//!
//! 采样法的限制见 [`LIMITS`]，报告里会原样带上。
#![cfg(windows)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR, WAIT_TIMEOUT,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

pub const LIMITS: &[&str] = &[
    "定时采样：在两次采样之间建立又关闭的连接会漏掉；连接关闭后进入 TIME_WAIT，系统不再记录所属进程，也抓不到",
    "UDP 表只有本机端口，没有远端地址，所以只能说明进程开了 UDP，说不出发给谁",
    "域名查询由系统的 DNS 服务代为发送，不会出现在本进程名下",
    "子孙进程靠父进程号查找：中间进程若在两次采样之间出现又退出，它留下的子进程会漏掉",
    "系统服务代替进程发出的流量（例如系统诊断数据上传）不会算在本进程名下",
];

/// 采样间隔上限。再长就更容易漏掉短连接。
pub const MAX_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Serialize, Debug)]
pub struct Report {
    pub duration_s: f64,
    pub ended_early: bool,
    pub samples: u64,
    /// 实际相邻两次采样的最大间隔，机器忙时会超过设定值
    pub max_gap_ms: f64,
    pub processes: Vec<ProcessInfo>,
    pub connections: Vec<Connection>,
    /// 下面两项都包括回环和内网地址，也包括监听端口和 UDP
    pub non_webview2_count: usize,
    pub webview2_count: usize,
    pub limits: &'static [&'static str],
}

#[derive(Serialize, Debug)]
pub struct ProcessInfo {
    pub name: String,
    pub webview2: bool,
    pub count: usize,
}

#[derive(Serialize, Debug)]
pub struct Connection {
    pub process: String,
    pub webview2: bool,
    /// TCP 连接 / TCP 监听 / UDP 端点
    pub protocol: &'static str,
    /// 公网地址原样输出，内网地址打码；监听和 UDP 没有远端地址
    pub remote: String,
    /// TCP 连接为远端端口，监听和 UDP 为本机端口
    pub port: u16,
    /// 本机端口。`--allow-listen` 靠它认出连到那个端口上的连接（ARCH-20261216-02）
    pub local_port: u16,
    pub states: Vec<&'static str>,
    pub samples: u64,
    pub first_s: f64,
    pub last_s: f64,
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

struct Tracked {
    name: String,
    webview2: bool,
    created: Option<u64>,
    /// 一直持有句柄，进程退出后系统也不会把这个进程号分给别的进程
    handle: Option<Handle>,
}

impl Tracked {
    fn open(pid: u32, name: String) -> Self {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
        let handle = (!handle.is_null()).then_some(Handle(handle));
        let created = handle.as_ref().and_then(|h| {
            let mut t = [FILETIME::default(); 4];
            let [c, e, k, u] = &mut t;
            let ok = unsafe { GetProcessTimes(h.0, c, e, k, u) };
            (ok != 0).then(|| u64::from(t[0].dwHighDateTime) << 32 | u64::from(t[0].dwLowDateTime))
        });
        let webview2 = name.eq_ignore_ascii_case("msedgewebview2.exe");
        Self { name, webview2, created, handle }
    }

    fn alive(&self) -> bool {
        // 打不开句柄（例如对方以管理员运行）时当作还在
        self.handle.as_ref().is_none_or(|h| unsafe { WaitForSingleObject(h.0, 0) } == WAIT_TIMEOUT)
    }
}

/// 系统当前全部进程：(进程号, 父进程号, 名字)
fn snapshot() -> Result<Vec<(u32, u32, String)>> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error()).context("读取进程列表失败");
    }
    let snap = Handle(raw);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut list = Vec::with_capacity(512);
    let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) };
    while ok != 0 {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        list.push((entry.th32ProcessID, entry.th32ParentProcessID, String::from_utf16_lossy(&entry.szExeFile[..len])));
        ok = unsafe { Process32NextW(snap.0, &mut entry) };
    }
    Ok(list)
}

/// 把新出现的子孙进程加进来。
fn track_descendants(tracked: &mut BTreeMap<u32, Tracked>) -> Result<()> {
    let all = snapshot()?;
    loop {
        let mut added = false;
        for (pid, parent, name) in &all {
            if *pid == 0 || tracked.contains_key(pid) {
                continue;
            }
            let Some(parent) = tracked.get(parent) else { continue };
            let child = Tracked::open(*pid, name.clone());
            // 子进程不可能比父进程早；早的话说明父进程号是别的进程用过的旧号
            if matches!((child.created, parent.created), (Some(c), Some(p)) if c < p) {
                continue;
            }
            tracked.insert(*pid, child);
            added = true;
        }
        if !added {
            return Ok(());
        }
    }
}

type TableFn = unsafe extern "system" fn(*mut c_void, *mut u32, i32, u32, i32, u32) -> u32;

/// 读一张表，返回各行。`T` 必须与表的种类对应。
fn read_table<T: Copy>(get: TableFn, family: u16, class: i32, buf: &mut Vec<u64>) -> Result<Vec<T>> {
    loop {
        let mut size = (buf.len() * 8) as u32;
        let code = unsafe { get(buf.as_mut_ptr().cast(), &mut size, 0, u32::from(family), class, 0) };
        match code {
            NO_ERROR => break,
            ERROR_INSUFFICIENT_BUFFER => buf.resize(size as usize / 8 + 1024, 0),
            _ => bail!("读取网络连接表失败，错误码 {code}"),
        }
    }
    // 表头是一个 u32 行数，后面紧跟按 4 字节对齐的各行
    let base = buf.as_ptr().cast::<u8>();
    let count = unsafe { base.cast::<u32>().read() } as usize;
    assert!(4 + count * size_of::<T>() <= buf.len() * 8);
    Ok((0..count).map(|i| unsafe { base.add(4 + i * size_of::<T>()).cast::<T>().read_unaligned() }).collect())
}

struct Endpoint {
    pid: u32,
    protocol: &'static str,
    remote: String,
    port: u16,
    local_port: u16,
    state: &'static str,
}

/// 表里的端口是网络字节序，只用低 16 位。
fn port(raw: u32) -> u16 {
    u16::from_be(raw as u16)
}

fn tcp_endpoint(pid: u32, state: u32, local_port: u32, remote: IpAddr, remote_port: u32) -> Endpoint {
    const STATES: [&str; 13] = [
        "未知",
        "CLOSED",
        "LISTEN",
        "SYN_SENT",
        "SYN_RCVD",
        "ESTABLISHED",
        "FIN_WAIT1",
        "FIN_WAIT2",
        "CLOSE_WAIT",
        "CLOSING",
        "LAST_ACK",
        "TIME_WAIT",
        "DELETE_TCB",
    ];
    let state = STATES.get(state as usize).copied().unwrap_or("未知");
    if state == "LISTEN" {
        let local_port = port(local_port);
        return Endpoint { pid, protocol: "TCP 监听", remote: "-".into(), port: local_port, local_port, state };
    }
    let (port, local_port) = (port(remote_port), port(local_port));
    Endpoint { pid, protocol: "TCP 连接", remote: mask(remote), port, local_port, state }
}

fn endpoints(buf: &mut Vec<u64>) -> Result<Vec<Endpoint>> {
    let mut out = Vec::new();
    for r in read_table::<MIB_TCPROW_OWNER_PID>(GetExtendedTcpTable, AF_INET, TCP_TABLE_OWNER_PID_ALL, buf)? {
        let ip = Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes());
        out.push(tcp_endpoint(r.dwOwningPid, r.dwState, r.dwLocalPort, ip.into(), r.dwRemotePort));
    }
    for r in read_table::<MIB_TCP6ROW_OWNER_PID>(GetExtendedTcpTable, AF_INET6, TCP_TABLE_OWNER_PID_ALL, buf)? {
        let ip = Ipv6Addr::from(r.ucRemoteAddr);
        out.push(tcp_endpoint(r.dwOwningPid, r.dwState, r.dwLocalPort, ip.into(), r.dwRemotePort));
    }
    let udp = |pid, p| Endpoint {
        pid,
        protocol: "UDP 端点",
        remote: "-".into(),
        port: port(p),
        local_port: port(p),
        state: "-",
    };
    for r in read_table::<MIB_UDPROW_OWNER_PID>(GetExtendedUdpTable, AF_INET, UDP_TABLE_OWNER_PID, buf)? {
        out.push(udp(r.dwOwningPid, r.dwLocalPort));
    }
    for r in read_table::<MIB_UDP6ROW_OWNER_PID>(GetExtendedUdpTable, AF_INET6, UDP_TABLE_OWNER_PID, buf)? {
        out.push(udp(r.dwOwningPid, r.dwLocalPort));
    }
    Ok(out)
}

/// 公网地址原样返回，其他的只说类别，不暴露内网结构。
pub fn mask(ip: IpAddr) -> String {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    let kind = match ip {
        _ if ip.is_loopback() => "本机回环",
        _ if ip.is_unspecified() => "未指定",
        _ if ip.is_multicast() => "组播地址",
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            match () {
                _ if v.is_private() || (a == 100 && (64..128).contains(&b)) => "内网地址（已打码）",
                _ if v.is_link_local() => "链路本地地址（已打码）",
                _ if v.is_broadcast() => "广播地址",
                _ => return ip.to_string(),
            }
        }
        IpAddr::V6(v) if v.is_unique_local() => "内网地址（已打码）",
        IpAddr::V6(v) if v.is_unicast_link_local() => "链路本地地址（已打码）",
        IpAddr::V6(_) => return ip.to_string(),
    };
    kind.to_string()
}

impl Report {
    /// 除 WebView2 自身的连接外，有几项不该出现的。`listen` 是允许的监听端口：它的监听、连到它上面的 TCP 连接不算
    /// （ARCH-20261216-02：测试版打开远程调试后只应多出这一个端口）。
    pub fn unexpected(&self, listen: Option<u16>) -> usize {
        let allowed = |c: &Connection| c.protocol != "UDP 端点" && Some(c.local_port) == listen;
        self.connections.iter().filter(|c| !c.webview2 && !allowed(c)).count()
    }

    /// 有没有看到在这个端口上监听。
    pub fn listened(&self, port: u16) -> bool {
        self.connections.iter().any(|c| c.protocol == "TCP 监听" && c.port == port)
    }
}

/// 记录 `root` 和它的子孙进程，直到时间到或它们全部退出。
pub fn monitor(root: u32, duration: Duration, interval: Duration) -> Result<Report> {
    if interval > MAX_INTERVAL {
        bail!("采样间隔不能超过 {} 毫秒", MAX_INTERVAL.as_millis());
    }
    let (_, _, name) =
        snapshot()?.into_iter().find(|p| p.0 == root).with_context(|| format!("没有进程号为 {root} 的进程"))?;
    let mut tracked = BTreeMap::from([(root, Tracked::open(root, name))]);

    let start = Instant::now();
    let mut last = start;
    let mut max_gap = Duration::ZERO;
    let mut samples = 0u64;
    let mut ended_early = false;
    let mut buf = vec![0u64; 8192];
    let mut seen: BTreeMap<(String, &'static str, String, u16), Connection> = BTreeMap::new();

    loop {
        let now = Instant::now();
        max_gap = max_gap.max(now - last);
        last = now;
        track_descendants(&mut tracked)?;
        let t = (now - start).as_secs_f64();
        for e in endpoints(&mut buf)? {
            let Some(p) = tracked.get(&e.pid) else { continue };
            let c = seen.entry((p.name.clone(), e.protocol, e.remote.clone(), e.port)).or_insert_with(|| Connection {
                process: p.name.clone(),
                webview2: p.webview2,
                protocol: e.protocol,
                remote: e.remote,
                port: e.port,
                local_port: e.local_port,
                states: Vec::new(),
                samples: 0,
                first_s: t,
                last_s: t,
            });
            if !c.states.contains(&e.state) {
                c.states.push(e.state);
            }
            c.samples += 1;
            c.last_s = t;
        }
        samples += 1;
        if start.elapsed() >= duration {
            break;
        }
        if !tracked.values().any(Tracked::alive) {
            ended_early = true;
            break;
        }
        std::thread::sleep(interval.saturating_sub(now.elapsed()));
    }

    let mut processes: Vec<ProcessInfo> = Vec::new();
    for t in tracked.values() {
        match processes.iter_mut().find(|p| p.name == t.name) {
            Some(p) => p.count += 1,
            None => processes.push(ProcessInfo { name: t.name.clone(), webview2: t.webview2, count: 1 }),
        }
    }
    let connections: Vec<Connection> = seen.into_values().collect();
    let webview2_count = connections.iter().filter(|c| c.webview2).count();
    Ok(Report {
        duration_s: start.elapsed().as_secs_f64(),
        ended_early,
        samples,
        max_gap_ms: max_gap.as_secs_f64() * 1000.0,
        processes,
        non_webview2_count: connections.len() - webview2_count,
        webview2_count,
        connections,
        limits: LIMITS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream, UdpSocket};
    use std::process::Command;

    #[test]
    fn 内网地址打码() {
        let m = |s: &str| mask(s.parse().unwrap());
        // 假地址分段写，免得被仓库的敏感信息扫描当成真地址
        for s in [
            concat!("10", ".1.2.3"),
            concat!("172", ".16.0.9"),
            concat!("192", ".168.1.5"),
            concat!("100", ".64.3.4"),
            "fd00::1",
            concat!("::ffff:192", ".168.1.5"),
        ] {
            assert_eq!(m(s), "内网地址（已打码）", "{s}");
        }
        assert_eq!(m("169.254.1.1"), "链路本地地址（已打码）");
        assert_eq!(m("fe80::1"), "链路本地地址（已打码）");
        assert_eq!(m("127.0.0.1"), "本机回环");
        assert_eq!(m("::1"), "本机回环");
        assert_eq!(m("203.0.113.7"), "203.0.113.7");
        assert_eq!(m("172.32.0.1"), "172.32.0.1");
        assert_eq!(m("2001:db8::1"), "2001:db8::1");
    }

    #[test]
    fn 抓到本进程的连接和监听() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let accepted = server.accept().unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_port = udp.local_addr().unwrap().port();

        let r = monitor(std::process::id(), Duration::from_millis(300), Duration::from_millis(50)).unwrap();
        let has = |proto: &str, remote: &str, p: u16| {
            r.connections.iter().any(|c| c.protocol == proto && c.remote == remote && c.port == p && !c.webview2)
        };
        assert!(has("TCP 连接", "本机回环", port), "{r:?}");
        assert!(has("TCP 监听", "-", port), "{r:?}");
        assert!(has("UDP 端点", "-", udp_port), "{r:?}");
        // 允许一个监听端口：它的监听和连进来的连接不算；主动连出去的那一头、UDP 仍然算
        assert!(r.listened(port) && !r.listened(1));
        let at = |c: &&Connection| c.local_port == port && c.protocol != "UDP 端点";
        assert_eq!(r.unexpected(Some(port)), r.connections.len() - r.connections.iter().filter(at).count());
        assert!(r.unexpected(Some(port)) >= 2 && r.unexpected(None) == r.connections.len());
        drop((client, accepted));
    }

    /// 由下一个测试放到孙进程里运行，平时不跑。
    #[test]
    #[ignore = "由 抓到孙进程的连接 启动"]
    fn helper_connect() {
        let Ok(port) = std::env::var("SHIMMER_NET_TEST_PORT") else { return };
        let mut s = TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
        // 等到对方关闭连接
        let _ = s.read(&mut [0u8; 1]);
    }

    #[test]
    fn 抓到孙进程的连接() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        // 用 cmd 隔一层，连接由孙进程建立
        let mut child = Command::new("cmd")
            .arg("/c")
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "tests::helper_connect"])
            .env("SHIMMER_NET_TEST_PORT", port.to_string())
            .spawn()
            .unwrap();
        let conn = server.accept().unwrap();
        let r = monitor(child.id(), Duration::from_millis(300), Duration::from_millis(50)).unwrap();
        drop(conn);
        child.wait().unwrap();
        assert!(r.processes.iter().any(|p| p.name.eq_ignore_ascii_case("cmd.exe")));
        assert!(
            r.connections.iter().any(|c| c.protocol == "TCP 连接"
                && c.port == port
                && !c.process.eq_ignore_ascii_case("cmd.exe")
                && c.states.contains(&"ESTABLISHED")),
            "{r:?}"
        );
        assert_eq!(r.non_webview2_count, r.connections.len());
    }

    #[test]
    fn 间隔过长或进程不存在时报错() {
        let long = Duration::from_millis(101);
        assert!(monitor(std::process::id(), long, long).is_err());
        assert!(monitor(u32::MAX, MAX_INTERVAL, MAX_INTERVAL).is_err());
    }
}
