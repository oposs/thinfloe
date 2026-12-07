//! TCP sockets and their kernel statistics through sock_diag (netlink).
//!
//! The constants and struct layouts of `linux/sock_diag.h` and
//! `linux/inet_diag.h` are written out here: libc does not carry them all.
//! Everything the kernel sends is parsed from checked slices; no field is
//! read through a pointer cast.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Message type of a sock_diag request and of its answers.
pub const SOCK_DIAG_BY_FAMILY: u16 = 20;
/// Attribute type carrying `struct tcp_info`; `idiag_ext` bit is this minus 1.
pub const INET_DIAG_INFO: u16 = 2;
/// Netlink protocol number of sock_diag.
pub const NETLINK_SOCK_DIAG: i32 = 4;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_DUMP: u16 = 0x300;
/// `sizeof(struct nlmsghdr)`.
const NLMSG_HDRLEN: usize = 16;
/// `sizeof(struct inet_diag_req_v2)`: 8 bytes and a 48-byte `inet_diag_sockid`.
const REQ_BODY_LEN: usize = 56;
/// A whole request: header and `inet_diag_req_v2`.
const REQ_LEN: usize = NLMSG_HDRLEN + REQ_BODY_LEN;
/// `sizeof(struct inet_diag_msg)`: 4 bytes, the 48-byte id, five u32.
const DIAG_MSG_LEN: usize = 72;
const TCP_ESTABLISHED: u32 = 1;
const MAX_SOCKETS: usize = 4096;
/// `tcp_info` bytes needed through `tcpi_bytes_received`.
const TCP_INFO_MIN: usize = 136;
const RECV_BUF: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpSock {
    pub inode: u64,
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub rtt_us: u32,
    pub rttvar_us: u32,
    pub total_retrans: u32,
    pub bytes_received: u64,
    pub bytes_acked: u64,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// (rtt, rttvar, total_retrans, bytes_acked, bytes_received) from a
/// `struct tcp_info`; `None` when it ends before `tcpi_bytes_received`.
pub fn parse_tcp_info(b: &[u8]) -> Option<(u32, u32, u32, u64, u64)> {
    if b.len() < TCP_INFO_MIN {
        return None;
    }
    Some((
        u32_at(b, 68)?,
        u32_at(b, 72)?,
        u32_at(b, 100)?,
        u64_at(b, 120)?,
        u64_at(b, 128)?,
    ))
}

fn addr(family: u8, raw: &[u8], port: u16) -> Option<SocketAddr> {
    let ip = match family as i32 {
        libc::AF_INET => {
            let o: [u8; 4] = raw.get(..4)?.try_into().ok()?;
            IpAddr::V4(Ipv4Addr::from(o))
        }
        libc::AF_INET6 => {
            let o: [u8; 16] = raw.get(..16)?.try_into().ok()?;
            Ipv6Addr::from(o).to_canonical()
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// One `inet_diag_msg` and its attributes; `None` when it is not an
/// IPv4/IPv6 socket with a usable `tcp_info`.
fn parse_one(p: &[u8]) -> Option<TcpSock> {
    if p.len() < DIAG_MSG_LEN {
        return None;
    }
    let family = p[0];
    let sport = u16::from_be_bytes([p[4], p[5]]);
    let dport = u16::from_be_bytes([p[6], p[7]]);
    let local = addr(family, &p[8..24], sport)?;
    let remote = addr(family, &p[24..40], dport)?;
    let inode = u64::from(u32_at(p, 68)?);
    let mut at = DIAG_MSG_LEN;
    while at + 4 <= p.len() {
        let len = usize::from(u16_at(p, at)?);
        let kind = u16_at(p, at + 2)?;
        if len < 4 || at + len > p.len() {
            break;
        }
        if kind == INET_DIAG_INFO {
            let (rtt, var, retrans, acked, received) = parse_tcp_info(&p[at + 4..at + len])?;
            return Some(TcpSock {
                inode,
                local,
                remote,
                rtt_us: rtt,
                rttvar_us: var,
                total_retrans: retrans,
                bytes_received: received,
                bytes_acked: acked,
            });
        }
        at += (len + 3) & !3;
    }
    None
}

/// Parses the netlink messages in `buf` and appends their sockets (at most
/// 4096 in `out`). `Ok(true)` at `NLMSG_DONE`; `NLMSG_ERROR` and every
/// bad length are `Err`. Two things are ignored on purpose: the error
/// code an `NLMSG_DONE` may carry (the sockets before it are good) and the
/// `NLM_F_DUMP_INTR` flag of a dump the kernel's tables changed under; such
/// a dump may miss or repeat a socket for this one reading, and the next
/// reading a second later is a fresh dump.
pub fn parse_messages(buf: &[u8], out: &mut Vec<TcpSock>) -> Result<bool, String> {
    parse_inner(buf, out).map_err(|e| match e {
        DiagErr::Errno(n) => format!("sock_diag answered with errno {n}"),
        DiagErr::Bad(m) => m,
    })
}

/// Why a parse stopped: the kernel's errno, or a malformed message.
#[derive(Debug, PartialEq, Eq)]
enum DiagErr {
    Errno(i32),
    Bad(String),
}

fn parse_inner(buf: &[u8], out: &mut Vec<TcpSock>) -> Result<bool, DiagErr> {
    let bad = |m: &str| DiagErr::Bad(m.to_string());
    let mut pos = 0usize;
    while pos < buf.len() {
        let rest = &buf[pos..];
        if rest.len() < NLMSG_HDRLEN {
            return Err(bad("truncated netlink header"));
        }
        let len = u32_at(rest, 0).ok_or_else(|| bad("truncated netlink header"))? as usize;
        let kind = u16_at(rest, 4).ok_or_else(|| bad("truncated netlink header"))?;
        if len < NLMSG_HDRLEN || len > rest.len() {
            return Err(DiagErr::Bad(format!("bad netlink message length {len}")));
        }
        match kind {
            NLMSG_DONE => return Ok(true),
            NLMSG_ERROR => {
                // The payload starts with a negative errno.
                let errno = i32::from_ne_bytes(
                    rest.get(NLMSG_HDRLEN..NLMSG_HDRLEN + 4)
                        .and_then(|b| b.try_into().ok())
                        .ok_or_else(|| bad("truncated netlink error"))?,
                );
                return Err(DiagErr::Errno(errno.checked_neg().unwrap_or(i32::MAX)));
            }
            SOCK_DIAG_BY_FAMILY => {
                if out.len() < MAX_SOCKETS
                    && let Some(s) = parse_one(&rest[NLMSG_HDRLEN..len])
                {
                    out.push(s);
                }
            }
            _ => {}
        }
        pos += (len + 3) & !3;
    }
    Ok(false)
}

fn request(family: i32) -> [u8; REQ_LEN] {
    let mut r = [0u8; REQ_LEN];
    r[0..4].copy_from_slice(&(REQ_LEN as u32).to_ne_bytes());
    r[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    r[6..8].copy_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
    r[8..12].copy_from_slice(&1u32.to_ne_bytes());
    r[NLMSG_HDRLEN] = family as u8;
    r[NLMSG_HDRLEN + 1] = libc::IPPROTO_TCP as u8;
    r[NLMSG_HDRLEN + 2] = 1 << (INET_DIAG_INFO - 1);
    r[NLMSG_HDRLEN + 4..NLMSG_HDRLEN + 8].copy_from_slice(&(1u32 << TCP_ESTABLISHED).to_ne_bytes());
    r
}

/// Calls `f` again while it fails with EINTR (a signal during `recv`).
fn retry_eintr(mut f: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
    loop {
        match f() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

fn dump_family(fd: &OwnedFd, family: i32, buf: &mut [u8], out: &mut Vec<TcpSock>) -> io::Result<()> {
    let req = request(family);
    // SAFETY: sockaddr_nl is plain data; all zero addresses the kernel.
    let mut to: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    to.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    // SAFETY: `req` and `to` outlive the call; the lengths are theirs.
    let sent = unsafe {
        libc::sendto(
            fd.as_raw_fd(),
            req.as_ptr().cast(),
            req.len(),
            0,
            (&raw const to).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    // A dump of at most MAX_SOCKETS sockets ends well within this many
    // datagrams; the bound only stops a kernel that never sends NLMSG_DONE.
    for _ in 0..(MAX_SOCKETS + 16) {
        let n = retry_eintr(|| {
            // SAFETY: `buf` is valid for `buf.len()` bytes.
            let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_TRUNC) };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        })?;
        if n > buf.len() {
            return Err(io::Error::other("sock_diag datagram too large"));
        }
        let done = match parse_inner(&buf[..n], out) {
            Ok(d) => d,
            Err(DiagErr::Errno(e)) => return Err(io::Error::from_raw_os_error(e)),
            Err(DiagErr::Bad(m)) => return Err(io::Error::other(m)),
        };
        if done {
            return Ok(());
        }
        if out.len() >= MAX_SOCKETS {
            // Drain is not needed: the socket is closed by the caller.
            return Ok(());
        }
    }
    Err(io::Error::other("sock_diag dump did not end"))
}

/// The errors a kernel without IPv6 gives for the AF_INET6 dump.
fn ipv6_absent(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOENT | libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT | libc::ENOPROTOOPT)
    )
}

/// All established TCP sockets, IPv4 then IPv6, at most 4096.
pub fn dump() -> io::Result<Vec<TcpSock>> {
    // SAFETY: plain socket(2); the descriptor is owned right below.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            NETLINK_SOCK_DIAG,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a fresh descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let tv = libc::timeval { tv_sec: 2, tv_usec: 0 };
    // SAFETY: `tv` outlives the call.
    let rc = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const tv).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::new();
    // One receive buffer for both families.
    let mut buf = vec![0u8; RECV_BUF];
    for family in [libc::AF_INET, libc::AF_INET6] {
        if out.len() >= MAX_SOCKETS {
            break;
        }
        match dump_family(&fd, family, &mut buf, &mut out) {
            Ok(()) => {}
            // A host without IPv6 (ipv6.disable=1) answers with an error.
            Err(e) if family == libc::AF_INET6 && ipv6_absent(&e) => {}
            Err(e) => return Err(e),
        }
    }
    out.truncate(MAX_SOCKETS);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};

    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    }
    fn put64(b: &mut [u8], at: usize, v: u64) {
        b[at..at + 8].copy_from_slice(&v.to_ne_bytes());
    }

    fn info_buf() -> Vec<u8> {
        let mut b = vec![0u8; 232];
        put32(&mut b, 68, 1111);
        put32(&mut b, 72, 2222);
        put32(&mut b, 100, 3333);
        put64(&mut b, 120, 4444);
        put64(&mut b, 128, 5555);
        b
    }

    /// One crafted IPv4 message: nlmsghdr, inet_diag_msg, an unrelated
    /// attribute and the INET_DIAG_INFO attribute.
    fn msg(sport: u16, dport: u16, inode: u32) -> Vec<u8> {
        let info = info_buf();
        let mut m = vec![0u8; NLMSG_HDRLEN + DIAG_MSG_LEN];
        m[NLMSG_HDRLEN] = libc::AF_INET as u8;
        m[NLMSG_HDRLEN + 1] = 1;
        let id = NLMSG_HDRLEN + 4;
        m[id..id + 2].copy_from_slice(&sport.to_be_bytes());
        m[id + 2..id + 4].copy_from_slice(&dport.to_be_bytes());
        m[id + 4..id + 8].copy_from_slice(&[10, 0, 0, 1]);
        m[id + 20..id + 24].copy_from_slice(&[10, 0, 0, 2]);
        put32(&mut m, NLMSG_HDRLEN + 68, inode);
        // attribute 1: other type, 5 bytes payload (padded to 8)
        m.extend_from_slice(&9u16.to_ne_bytes());
        m.extend_from_slice(&1u16.to_ne_bytes());
        m.extend_from_slice(&[1, 2, 3, 4, 5, 0, 0, 0]);
        m.extend_from_slice(&((4 + info.len()) as u16).to_ne_bytes());
        m.extend_from_slice(&INET_DIAG_INFO.to_ne_bytes());
        m.extend_from_slice(&info);
        let len = m.len() as u32;
        put32(&mut m, 0, len);
        m[4..6].copy_from_slice(&20u16.to_ne_bytes());
        m
    }

    fn done() -> Vec<u8> {
        let mut m = vec![0u8; NLMSG_HDRLEN + 4];
        put32(&mut m, 0, (NLMSG_HDRLEN + 4) as u32);
        m[4..6].copy_from_slice(&NLMSG_DONE.to_ne_bytes());
        m
    }

    fn crafted() -> Vec<u8> {
        let mut b = msg(1000, 2000, 77);
        b.extend(msg(1001, 2001, 78));
        b.extend(done());
        b
    }

    #[test]
    fn constants_are_the_kernels() {
        assert_eq!(SOCK_DIAG_BY_FAMILY, 20);
        assert_eq!(INET_DIAG_INFO, 2);
        assert_eq!(NETLINK_SOCK_DIAG, 4);
        assert_eq!(REQ_LEN, 72);
        assert_eq!(DIAG_MSG_LEN, 72);
        assert_eq!(NLMSG_HDRLEN, 16);
    }

    #[test]
    fn tcp_info_fields_at_their_offsets() {
        assert_eq!(parse_tcp_info(&info_buf()), Some((1111, 2222, 3333, 4444, 5555)));
    }

    #[test]
    fn a_short_tcp_info_is_none() {
        let b = info_buf();
        assert_eq!(parse_tcp_info(&b[..135]), None);
        assert!(parse_tcp_info(&b[..136]).is_some());
        assert_eq!(parse_tcp_info(&[]), None);
    }

    #[test]
    fn messages_parse_and_stop_at_done() {
        let mut out = Vec::new();
        let finished = parse_messages(&crafted(), &mut out).unwrap();
        assert!(finished);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].inode, 77);
        assert_eq!(out[0].local, "10.0.0.1:1000".parse().unwrap());
        assert_eq!(out[0].remote, "10.0.0.2:2000".parse().unwrap());
        assert_eq!(out[1].inode, 78);
        assert_eq!(out[0].rtt_us, 1111);
        assert_eq!(out[0].rttvar_us, 2222);
        assert_eq!(out[0].total_retrans, 3333);
        assert_eq!(out[0].bytes_acked, 4444);
        assert_eq!(out[0].bytes_received, 5555);
        let mut out = Vec::new();
        assert!(!parse_messages(&msg(1, 2, 3), &mut out).unwrap());
    }

    #[test]
    fn an_error_message_is_an_error() {
        let mut m = vec![0u8; NLMSG_HDRLEN + 4];
        put32(&mut m, 0, (NLMSG_HDRLEN + 4) as u32);
        m[4..6].copy_from_slice(&NLMSG_ERROR.to_ne_bytes());
        assert!(parse_messages(&m, &mut Vec::new()).is_err());
    }

    fn error_msg(errno: i32) -> Vec<u8> {
        let mut m = vec![0u8; NLMSG_HDRLEN + 4];
        put32(&mut m, 0, (NLMSG_HDRLEN + 4) as u32);
        m[4..6].copy_from_slice(&NLMSG_ERROR.to_ne_bytes());
        m[NLMSG_HDRLEN..].copy_from_slice(&(-errno).to_ne_bytes());
        m
    }

    #[test]
    fn the_errno_of_an_error_message_is_carried_out() {
        let r = parse_inner(&error_msg(libc::ENOENT), &mut Vec::new());
        assert_eq!(r, Err(DiagErr::Errno(libc::ENOENT)));
        assert!(ipv6_absent(&io::Error::from_raw_os_error(libc::EAFNOSUPPORT)));
        assert!(!ipv6_absent(&io::Error::from_raw_os_error(libc::EPERM)));
        assert!(!ipv6_absent(&io::Error::other("x")));
    }

    #[test]
    fn an_ipv4_mapped_address_becomes_ipv4() {
        let mut m = msg(1000, 2000, 5);
        m[NLMSG_HDRLEN] = libc::AF_INET6 as u8;
        let id = NLMSG_HDRLEN + 4;
        let mut mapped = [0u8; 16];
        mapped[10] = 0xff;
        mapped[11] = 0xff;
        mapped[12..].copy_from_slice(&[192, 0, 2, 7]);
        m[id + 4..id + 20].copy_from_slice(&mapped);
        m[id + 20..id + 36].copy_from_slice(&Ipv6Addr::LOCALHOST.octets());
        let mut out = Vec::new();
        parse_messages(&m, &mut out).unwrap();
        assert_eq!(out[0].local, "192.0.2.7:1000".parse().unwrap());
        assert_eq!(out[0].remote, "[::1]:2000".parse().unwrap());
    }

    #[test]
    fn a_truncated_message_is_an_error_not_a_panic() {
        let b = crafted();
        for n in 0..b.len() {
            let mut out = Vec::new();
            // Must not panic; a cut buffer that ends on a message
            // boundary is merely not finished.
            let r = parse_messages(&b[..n], &mut out);
            if let Ok(true) = r {
                panic!("prefix {n} claimed to be finished");
            }
        }
        assert!(parse_messages(&b[..20], &mut Vec::new()).is_err());
        // garbage lengths
        let mut g = crafted();
        put32(&mut g, 0, 0xffff_fff0);
        assert!(parse_messages(&g, &mut Vec::new()).is_err());
        put32(&mut g, 0, 3);
        assert!(parse_messages(&g, &mut Vec::new()).is_err());
    }

    #[test]
    fn an_ipv6_message_parses() {
        let mut m = msg(1000, 2000, 9);
        m[NLMSG_HDRLEN] = libc::AF_INET6 as u8;
        let id = NLMSG_HDRLEN + 4;
        let a: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let b: Ipv6Addr = "2001:db8::2".parse().unwrap();
        m[id + 4..id + 20].copy_from_slice(&a.octets());
        m[id + 20..id + 36].copy_from_slice(&b.octets());
        let mut out = Vec::new();
        parse_messages(&m, &mut out).unwrap();
        assert_eq!(out[0].local, "[2001:db8::1]:1000".parse().unwrap());
        assert_eq!(out[0].remote, "[2001:db8::2]:2000".parse().unwrap());
        assert_eq!((out[0].inode, out[0].rtt_us, out[0].bytes_received), (9, 1111, 5555));
    }

    #[test]
    fn an_interrupted_recv_is_tried_again() {
        let mut calls = 0;
        let r = retry_eintr(|| {
            calls += 1;
            if calls < 3 {
                Err(io::Error::from_raw_os_error(libc::EINTR))
            } else {
                Ok(42)
            }
        });
        assert_eq!((r.unwrap(), calls), (42, 3));
        let r = retry_eintr(|| Err(io::Error::from_raw_os_error(libc::EAGAIN)));
        assert_eq!(r.unwrap_err().raw_os_error(), Some(libc::EAGAIN));
    }

    #[test]
    fn dump_finds_a_loopback_connection() {
        use std::io::Read;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (mut s, _) = l.accept().unwrap();
        c.write_all(&[7u8; 1000]).unwrap();
        s.read_exact(&mut [0u8; 1000]).unwrap();
        let local = c.local_addr().unwrap();
        let remote = c.peer_addr().unwrap();
        // The ack of the last byte may still be on its way.
        let start = std::time::Instant::now();
        loop {
            let all = dump().unwrap();
            let hit = all
                .iter()
                .find(|s| s.local == local && s.remote == remote)
                .expect("the connection is in the dump")
                .clone();
            assert!(hit.inode > 0);
            if hit.bytes_acked >= 1000 {
                break;
            }
            assert!(
                start.elapsed().as_secs() < 5,
                "bytes_acked {} from tcp_info",
                hit.bytes_acked
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
