//! Remote desktop connections of the menu's own clients (ThinLinc, OxuLnk):
//! which processes belong to their jobs, which TCP sockets those hold, and
//! each socket's round trip, rates and retransmissions. `sockdiag` reads the
//! sockets; the sampler thread here asks it once a second only while a
//! client runs.

use crate::probe::{Sample, WINDOW};
use crate::sockdiag::TcpSock;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A remote desktop client the menu starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    ThinLinc,
    OxuLnk,
}

impl Client {
    pub fn name(self) -> &'static str {
        match self {
            Client::ThinLinc => "ThinLinc",
            Client::OxuLnk => "OxuLnk",
        }
    }
}

/// The client behind a tile's add-on id.
pub fn client_of_tile(addon_id: &str) -> Option<Client> {
    match addon_id {
        "10-thinlinc" => Some(Client::ThinLinc),
        "20-oxulnk" => Some(Client::OxuLnk),
        _ => None,
    }
}

/// A running client job: its process group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub client: Client,
    pub pgid: i32,
}

const MAX_PROCESSES: usize = 4096;
const MAX_FDS: usize = 1024;
/// A socket's retransmissions count as a warning this long after the last growth.
const RETRANS_WARN_FOR: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(1);
/// A socket last read longer ago than this (the tracker rested) gives no
/// rate at its next reading: an average over the pause is no rate of now.
const RATE_GAP: Duration = Duration::from_secs(3);

/// (pid, ppid, pgrp) of `uid`'s processes, from `<proc_dir>/<pid>/stat`.
pub fn processes(proc_dir: &Path, uid: u32) -> Vec<(i32, i32, i32)> {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(rd) = fs::read_dir(proc_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if e.metadata().map(|m| m.uid()).ok() != Some(uid) {
            continue;
        }
        let Some(stat) = crate::bounded::read_attr(&e.path().join("stat"), 4096) else {
            continue;
        };
        // The name may hold spaces and parentheses: parse after the last one.
        let Some(rest) = stat.rfind(')').map(|i| &stat[i + 1..]) else {
            continue;
        };
        let mut f = rest.split_whitespace().skip(1);
        let (Some(ppid), Some(pgrp)) = (
            f.next().and_then(|s| s.parse().ok()),
            f.next().and_then(|s| s.parse().ok()),
        ) else {
            continue;
        };
        out.push((pid, ppid, pgrp));
        if out.len() >= MAX_PROCESSES {
            break;
        }
    }
    out
}

/// The processes of each session: the group's leader and members, and every
/// descendant through the parent links. A process counts for the first
/// session that reaches it.
pub fn members(procs: &[(i32, i32, i32)], sessions: &[Session]) -> Vec<(i32, Client)> {
    let mut owner: HashMap<i32, Client> = HashMap::new();
    for s in sessions {
        let mut set: HashSet<i32> = procs
            .iter()
            .filter(|(pid, _, pgrp)| *pid == s.pgid || *pgrp == s.pgid)
            .map(|p| p.0)
            .collect();
        loop {
            let before = set.len();
            for (pid, ppid, _) in procs {
                if set.contains(ppid) {
                    set.insert(*pid);
                }
            }
            if set.len() == before {
                break;
            }
        }
        for pid in set {
            owner.entry(pid).or_insert(s.client);
        }
    }
    let mut out: Vec<_> = owner.into_iter().collect();
    out.sort_by_key(|m| m.0);
    out
}

/// The socket inodes in `<proc_dir>/<pid>/fd`.
pub fn socket_inodes(proc_dir: &Path, pid: i32) -> Vec<u64> {
    let Ok(rd) = fs::read_dir(proc_dir.join(pid.to_string()).join("fd")) else {
        return Vec::new();
    };
    rd.flatten()
        .take(MAX_FDS)
        .filter_map(|e| {
            let t = fs::read_link(e.path()).ok()?;
            t.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
        })
        .collect()
}

/// One connection of a client.
#[derive(Debug, Clone, PartialEq)]
pub struct Conn {
    pub client: Client,
    pub remote: SocketAddr,
    pub rtt_us: u32,
    pub rttvar_us: u32,
    pub down_bytes_s: f64,
    pub up_bytes_s: f64,
    pub peak_down_bytes_s: f64,
    pub retrans_per_s: f64,
    pub retrans_warn: bool,
    pub via_vpn: bool,
    pub bytes_received: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub sessions: Vec<Client>,
    /// Most bytes received first.
    pub conns: Vec<Conn>,
    /// The first connection's round trip, one a second, at most `WINDOW`.
    pub rtt: Vec<Sample>,
}

/// What is kept of one socket between pushes.
struct Track {
    at: Instant,
    rx: u64,
    acked: u64,
    retrans: u32,
    peak_down: f64,
    grew: Option<Instant>,
    conn: Conn,
}

#[derive(Default)]
pub struct Tracker {
    socks: HashMap<u64, Track>,
    sessions: Vec<Client>,
    rtt: Vec<Sample>,
}

fn counts(remote: &SocketAddr) -> bool {
    !remote.ip().is_loopback() && !remote.ip().is_unspecified()
}

impl Tracker {
    /// One reading. A socket gone from `socks` is forgotten, with its peak;
    /// one last read more than `RATE_GAP` ago counts as first seen, rates 0.
    pub fn push(&mut self, now: Instant, sessions: &[Session], socks: Vec<(Client, TcpSock)>, vpn_addrs: &[IpAddr]) {
        self.set_sessions(sessions);
        let mut old = std::mem::take(&mut self.socks);
        for (client, s) in socks.into_iter().filter(|(_, s)| counts(&s.remote)) {
            let prev = old.remove(&s.inode);
            let (mut down, mut up, mut rps, mut peak, mut grew) = (0.0, 0.0, 0.0, 0.0, None);
            if let Some(p) = &prev {
                peak = p.peak_down;
                grew = p.grew;
                let gap = now.saturating_duration_since(p.at);
                let dt = gap.as_secs_f64();
                if dt > 0.0 && gap <= RATE_GAP {
                    down = s.bytes_received.saturating_sub(p.rx) as f64 / dt;
                    up = s.bytes_acked.saturating_sub(p.acked) as f64 / dt;
                    let more = s.total_retrans.saturating_sub(p.retrans);
                    rps = more as f64 / dt;
                    if more > 0 {
                        grew = Some(now);
                    }
                }
            }
            peak = f64::max(peak, down);
            let warn = grew.is_some_and(|g| now.saturating_duration_since(g) < RETRANS_WARN_FOR);
            self.socks.insert(
                s.inode,
                Track {
                    at: now,
                    rx: s.bytes_received,
                    acked: s.bytes_acked,
                    retrans: s.total_retrans,
                    peak_down: peak,
                    grew,
                    conn: Conn {
                        client,
                        remote: s.remote,
                        rtt_us: s.rtt_us,
                        rttvar_us: s.rttvar_us,
                        down_bytes_s: down,
                        up_bytes_s: up,
                        peak_down_bytes_s: peak,
                        retrans_per_s: rps,
                        retrans_warn: warn,
                        via_vpn: vpn_addrs.contains(&s.local.ip()),
                        bytes_received: s.bytes_received,
                    },
                },
            );
        }
        let sample = self.top().map_or(Sample::Gap, |t| Sample::Rtt(t.conn.rtt_us));
        self.push_rtt(sample);
    }

    /// A second without a reading (the kernel query failed): the tracked
    /// sockets, their peaks and counters stay, the series gets a gap.
    pub fn miss(&mut self, sessions: &[Session]) {
        self.set_sessions(sessions);
        self.push_rtt(Sample::Gap);
    }

    fn set_sessions(&mut self, sessions: &[Session]) {
        self.sessions.clear();
        for s in sessions {
            if !self.sessions.contains(&s.client) {
                self.sessions.push(s.client);
            }
        }
    }

    fn push_rtt(&mut self, sample: Sample) {
        if self.sessions.is_empty() {
            self.rtt.clear();
            return;
        }
        self.rtt.push(sample);
        if self.rtt.len() > WINDOW {
            let extra = self.rtt.len() - WINDOW;
            self.rtt.drain(..extra);
        }
    }

    /// The tracks in the order shown: most bytes received first, then by
    /// server address, then by inode, so equal sockets keep one order.
    fn ordered(&self) -> Vec<&Track> {
        let mut all: Vec<(&u64, &Track)> = self.socks.iter().collect();
        all.sort_by(|(ia, a), (ib, b)| {
            b.conn
                .bytes_received
                .cmp(&a.conn.bytes_received)
                .then(a.conn.remote.cmp(&b.conn.remote))
                .then(ia.cmp(ib))
        });
        all.into_iter().map(|(_, t)| t).collect()
    }

    fn top(&self) -> Option<&Track> {
        self.ordered().into_iter().next()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            sessions: self.sessions.clone(),
            conns: self.ordered().into_iter().map(|t| t.conn.clone()).collect(),
            rtt: self.rtt.clone(),
        }
    }
}

/// A sampler thread for the menu: once a second, while `on` is set and
/// `sessions` is not empty, it lists the clients' processes and sockets and
/// pushes a reading; with no session it clears the tracker. The kernel
/// query runs outside the lock and only here, never on the UI thread. It
/// calls `wake` when the sessions or the presence of connections change.
/// The thread is detached and holds the tracker only weakly; it sleeps
/// while `on` is clear and ends when the menu drops the returned tracker
/// (or at process exit).
pub fn spawn(
    proc_dir: std::path::PathBuf,
    sessions: Arc<Mutex<Vec<Session>>>,
    on: Arc<AtomicBool>,
    wake: impl Fn() + Send + 'static,
) -> Arc<Mutex<Tracker>> {
    let tracker = Arc::new(Mutex::new(Tracker::default()));
    let weak = Arc::downgrade(&tracker);
    std::thread::spawn(move || {
        let mut shown: (Vec<Client>, bool) = (Vec::new(), false);
        let mut failing = false;
        loop {
            // The menu dropped its handle: nothing reads the result.
            let Some(shared) = weak.upgrade() else {
                return;
            };
            if !on.load(Ordering::Relaxed) {
                drop(shared);
                std::thread::sleep(EVERY);
                continue;
            }
            let Ok(list) = sessions.lock().map(|s| s.clone()) else {
                return;
            };
            let now = Instant::now();
            let socks = if list.is_empty() {
                Ok(Vec::new())
            } else {
                read_socks(&proc_dir, &list)
            };
            let vpn: Vec<IpAddr> = if list.is_empty() {
                Vec::new()
            } else {
                crate::netstat::addresses()
                    .into_iter()
                    .filter(|a| a.name == "wg0")
                    .map(|a| a.addr)
                    .collect()
            };
            let snap = match shared.lock() {
                Ok(mut t) => {
                    match socks {
                        Ok(socks) => {
                            failing = false;
                            t.push(now, &list, socks, &vpn);
                        }
                        Err(e) => {
                            // Keep what is tracked; say so once per failure run.
                            if !std::mem::replace(&mut failing, true) {
                                eprintln!("thinfloe-menu: remote sessions: socket query failed: {e}");
                            }
                            t.miss(&list);
                        }
                    }
                    t.snapshot()
                }
                Err(_) => return,
            };
            // Only a weak hold while asleep: the menu's drop ends the thread.
            drop(shared);
            let now_shown = (snap.sessions, !snap.conns.is_empty());
            if shown != now_shown {
                shown = now_shown;
                wake();
            }
            std::thread::sleep(EVERY);
        }
    });
    tracker
}

/// The established sockets of the sessions' processes.
fn read_socks(proc_dir: &Path, sessions: &[Session]) -> Result<Vec<(Client, TcpSock)>, String> {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let procs = processes(proc_dir, uid);
    let mut by_inode: HashMap<u64, Client> = HashMap::new();
    for (pid, client) in members(&procs, sessions) {
        for inode in socket_inodes(proc_dir, pid) {
            by_inode.entry(inode).or_insert(client);
        }
    }
    if by_inode.is_empty() {
        return Ok(Vec::new());
    }
    let all = crate::sockdiag::dump().map_err(|e| e.to_string())?;
    // Loopback and unspecified servers are left out by `Tracker::push`.
    Ok(all
        .into_iter()
        .filter_map(|s| Some((*by_inode.get(&s.inode)?, s)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn proc_entry(dir: &Path, pid: i32, comm: &str, ppid: i32, pgrp: i32) {
        let d = dir.join(pid.to_string());
        fs::create_dir_all(d.join("fd")).unwrap();
        fs::write(
            d.join("stat"),
            format!("{pid} ({comm}) S {ppid} {pgrp} {pgrp} 0 -1 4194560 100 0 0 0\n"),
        )
        .unwrap();
    }

    fn me() -> u32 {
        // SAFETY: getuid cannot fail.
        unsafe { libc::getuid() }
    }

    fn sock(inode: u64, local: &str, remote: &str, rx: u64, acked: u64, retrans: u32) -> TcpSock {
        TcpSock {
            inode,
            local: local.parse().unwrap(),
            remote: remote.parse().unwrap(),
            rtt_us: 20_000,
            rttvar_us: 3_000,
            total_retrans: retrans,
            bytes_received: rx,
            bytes_acked: acked,
        }
    }

    fn tl(pgid: i32) -> Session {
        Session {
            client: Client::ThinLinc,
            pgid,
        }
    }

    #[test]
    fn stat_parses_names_with_parens() {
        let d = TestDir::new("remote", "stat");
        proc_entry(&d, 40, "(a) b)", 7, 9);
        proc_entry(&d, 41, "tlclient", 1, 41);
        let mut p = processes(&d, me());
        p.sort();
        assert_eq!(p, vec![(40, 7, 9), (41, 1, 41)]);
        assert!(processes(&d, me().wrapping_add(1)).is_empty());
    }

    #[test]
    fn members_follow_children_and_the_group() {
        let procs = vec![
            (100, 1, 100),   // tlclient, the leader
            (101, 100, 100), // ssh, a child
            (102, 101, 100), // a grandchild
            (103, 1, 100),   // re-parented, same group
            (104, 1, 104),   // foreign
            (105, 104, 104),
        ];
        let sessions = [
            tl(100),
            Session {
                client: Client::OxuLnk,
                pgid: 104,
            },
        ];
        let mut m = members(&procs, &sessions);
        m.sort_by_key(|x| x.0);
        assert_eq!(
            m,
            vec![
                (100, Client::ThinLinc),
                (101, Client::ThinLinc),
                (102, Client::ThinLinc),
                (103, Client::ThinLinc),
                (104, Client::OxuLnk),
                (105, Client::OxuLnk),
            ]
        );
        assert_eq!(members(&procs, &[tl(100)]).len(), 4);
    }

    #[test]
    fn socket_inodes_from_fd_links() {
        let d = TestDir::new("remote", "fd");
        proc_entry(&d, 5, "x", 1, 5);
        let fd = d.join("5/fd");
        std::os::unix::fs::symlink("socket:[1234]", fd.join("3")).unwrap();
        std::os::unix::fs::symlink("pipe:[99]", fd.join("4")).unwrap();
        std::os::unix::fs::symlink("/dev/null", fd.join("5")).unwrap();
        std::os::unix::fs::symlink("socket:[77]", fd.join("6")).unwrap();
        let mut i = socket_inodes(&d, 5);
        i.sort();
        assert_eq!(i, vec![77, 1234]);
        assert!(socket_inodes(&d, 6).is_empty());
    }

    #[test]
    fn rates_peak_and_retrans_warn() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        let s = [tl(1)];
        let a = "192.0.2.5:40000";
        let b = "203.0.113.9:443";
        t.push(t0, &s, vec![(Client::ThinLinc, sock(1, a, b, 1000, 500, 0))], &[]);
        let c = &t.snapshot().conns[0];
        assert_eq!(
            (c.down_bytes_s, c.up_bytes_s, c.retrans_per_s, c.retrans_warn),
            (0.0, 0.0, 0.0, false)
        );
        t.push(
            t0 + Duration::from_secs(1),
            &s,
            vec![(Client::ThinLinc, sock(1, a, b, 3000, 700, 2))],
            &[],
        );
        let c = &t.snapshot().conns[0];
        assert_eq!(c.down_bytes_s, 2000.0);
        assert_eq!(c.up_bytes_s, 200.0);
        assert_eq!(c.retrans_per_s, 2.0);
        assert!(c.retrans_warn);
        assert_eq!(c.peak_down_bytes_s, 2000.0);
        t.push(
            t0 + Duration::from_secs(12),
            &s,
            vec![(Client::ThinLinc, sock(1, a, b, 3000, 700, 2))],
            &[],
        );
        let c = &t.snapshot().conns[0];
        assert_eq!((c.down_bytes_s, c.retrans_per_s, c.retrans_warn), (0.0, 0.0, false));
        assert_eq!(c.peak_down_bytes_s, 2000.0);
        assert_eq!(c.bytes_received, 3000);
        // A socket that is gone is forgotten; a new one starts its peak anew.
        t.push(t0 + Duration::from_secs(13), &s, Vec::new(), &[]);
        assert!(t.snapshot().conns.is_empty());
        t.push(
            t0 + Duration::from_secs(14),
            &s,
            vec![(Client::ThinLinc, sock(1, a, b, 100, 0, 0))],
            &[],
        );
        assert_eq!(t.snapshot().conns[0].peak_down_bytes_s, 0.0);
    }

    #[test]
    fn via_vpn_by_local_address() {
        let mut t = Tracker::default();
        let vpn: IpAddr = "10.8.0.2".parse().unwrap();
        t.push(
            Instant::now(),
            &[tl(1)],
            vec![
                (Client::ThinLinc, sock(1, "10.8.0.2:5000", "10.9.0.1:22", 10, 0, 0)),
                (Client::ThinLinc, sock(2, "192.0.2.5:5000", "203.0.113.9:22", 5, 0, 0)),
            ],
            &[vpn],
        );
        let s = t.snapshot();
        assert!(s.conns[0].via_vpn);
        assert!(!s.conns[1].via_vpn);
        assert_eq!(s.sessions, vec![Client::ThinLinc]);
    }

    #[test]
    fn loopback_is_left_out() {
        let mut t = Tracker::default();
        t.push(
            Instant::now(),
            &[tl(1)],
            vec![
                (Client::ThinLinc, sock(1, "127.0.0.1:5000", "127.0.0.1:22", 99, 0, 0)),
                (Client::ThinLinc, sock(2, "[::1]:5000", "[::1]:22", 99, 0, 0)),
            ],
            &[],
        );
        assert!(t.snapshot().conns.is_empty());
        assert_eq!(t.snapshot().rtt, vec![Sample::Gap]);
    }

    #[test]
    fn the_top_connection_has_the_most_bytes_received() {
        let mut t = Tracker::default();
        let now = Instant::now();
        for i in 0..(WINDOW as u64 + 20) {
            let at = now + Duration::from_secs(i);
            let mut small = sock(1, "192.0.2.5:1", "203.0.113.1:22", 10 + i, 0, 0);
            small.rtt_us = 5;
            let mut big = sock(2, "192.0.2.5:2", "203.0.113.2:443", 9000 + i, 0, 0);
            big.rtt_us = 777;
            t.push(
                at,
                &[tl(1)],
                vec![(Client::ThinLinc, small), (Client::OxuLnk, big)],
                &[],
            );
        }
        let s = t.snapshot();
        assert_eq!(
            s.conns[0].remote,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 2)), 443)
        );
        assert_eq!(s.conns[0].client, Client::OxuLnk);
        assert_eq!(s.rtt.len(), WINDOW);
        assert_eq!(*s.rtt.last().unwrap(), Sample::Rtt(777));
    }

    #[test]
    fn a_missed_reading_keeps_the_tracked_sockets() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        let s = [tl(1)];
        let (a, b) = ("192.0.2.5:40000", "203.0.113.9:443");
        t.push(t0, &s, vec![(Client::ThinLinc, sock(1, a, b, 1000, 0, 0))], &[]);
        t.push(
            t0 + Duration::from_secs(1),
            &s,
            vec![(Client::ThinLinc, sock(1, a, b, 3000, 0, 0))],
            &[],
        );
        t.miss(&s);
        let snap = t.snapshot();
        assert_eq!(snap.conns.len(), 1);
        assert_eq!(snap.conns[0].peak_down_bytes_s, 2000.0);
        assert_eq!(snap.rtt.last(), Some(&Sample::Gap));
        // The next good reading measures against the last one, not from zero.
        t.push(
            t0 + Duration::from_secs(3),
            &s,
            vec![(Client::ThinLinc, sock(1, a, b, 5000, 0, 0))],
            &[],
        );
        let c = &t.snapshot().conns[0];
        assert_eq!(c.down_bytes_s, 1000.0);
        assert_eq!(c.peak_down_bytes_s, 2000.0);
        t.miss(&[]);
        assert!(t.snapshot().sessions.is_empty() && t.snapshot().rtt.is_empty());
    }

    #[test]
    fn a_long_pause_gives_no_rate() {
        // The tracker rested (no element shown); the next reading is first sight.
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.push(
            t0,
            &[tl(1)],
            vec![(Client::ThinLinc, sock(1, "10.0.0.2:5", "192.0.2.9:22", 0, 0, 0))],
            &[],
        );
        let later = t0 + Duration::from_secs(60);
        let s = sock(1, "10.0.0.2:5", "192.0.2.9:22", 60_000, 6_000, 6);
        t.push(later, &[tl(1)], vec![(Client::ThinLinc, s)], &[]);
        let c = &t.snapshot().conns[0];
        assert_eq!((c.down_bytes_s, c.up_bytes_s, c.retrans_per_s), (0.0, 0.0, 0.0));
        // A second later the rate is back.
        let s = sock(1, "10.0.0.2:5", "192.0.2.9:22", 62_000, 6_000, 6);
        t.push(
            later + Duration::from_secs(1),
            &[tl(1)],
            vec![(Client::ThinLinc, s)],
            &[],
        );
        assert_eq!(t.snapshot().conns[0].down_bytes_s, 2000.0);
    }

    #[test]
    fn counters_going_back_and_the_same_instant_give_no_rate() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        let s = |rx, acked, retrans| {
            vec![(
                Client::ThinLinc,
                sock(1, "10.0.0.2:5", "192.0.2.9:22", rx, acked, retrans),
            )]
        };
        t.push(t0, &[tl(1)], s(5000, 5000, 5), &[]);
        t.push(t0, &[tl(1)], s(9000, 9000, 9), &[]);
        let c = &t.snapshot().conns[0];
        assert_eq!((c.down_bytes_s, c.up_bytes_s, c.retrans_per_s), (0.0, 0.0, 0.0));
        t.push(t0 + Duration::from_secs(1), &[tl(1)], s(100, 100, 1), &[]);
        let c = &t.snapshot().conns[0];
        assert_eq!((c.down_bytes_s, c.up_bytes_s, c.retrans_per_s), (0.0, 0.0, 0.0));
        assert!(!c.retrans_warn);
    }

    #[test]
    fn equal_connections_keep_one_order() {
        // Two sockets to one server with the same byte count: the lower
        // inode is first, whatever the hash order.
        for _ in 0..20 {
            let mut t = Tracker::default();
            let mut a = sock(7, "10.0.0.2:5", "192.0.2.9:22", 100, 0, 0);
            a.rtt_us = 7;
            let mut b = sock(3, "10.0.0.2:6", "192.0.2.9:22", 100, 0, 0);
            b.rtt_us = 3;
            t.push(
                Instant::now(),
                &[tl(1)],
                vec![(Client::ThinLinc, a), (Client::ThinLinc, b)],
                &[],
            );
            let snap = t.snapshot();
            assert_eq!(snap.conns.iter().map(|c| c.rtt_us).collect::<Vec<_>>(), [3, 7]);
            assert_eq!(snap.rtt.last(), Some(&Sample::Rtt(3)));
        }
    }

    #[test]
    fn clients_by_tile() {
        assert_eq!(client_of_tile("10-thinlinc"), Some(Client::ThinLinc));
        assert_eq!(client_of_tile("20-oxulnk"), Some(Client::OxuLnk));
        assert_eq!(client_of_tile("30-terminal"), None);
    }
}
