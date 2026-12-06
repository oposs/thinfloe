//! The VPN probe: what the root service `thinfloe-probe` measures, read from
//! /run/thinfloe/probe, and the want file that asks it to measure.
//!
//! The service reads `$XDG_RUNTIME_DIR/thinfloe-probe.want` (words `vpn`
//! and `all`, one per line) and measures only while a fresh one exists; the
//! menu rewrites it every `WANT_EVERY` and removes it when it ends. The
//! file is untrusted input as far as the menu cares: bounded, lines dropped
//! when malformed, text cut and made printable.

use crate::nettab::HANDSHAKE_FRESH_S;
use crate::status::connection::Tone;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The probe file, written by the service only.
pub const FILE: &str = "/run/thinfloe/probe";
/// The want file's name in `$XDG_RUNTIME_DIR`.
pub const WANT_NAME: &str = "thinfloe-probe.want";
/// The most the menu reads of the probe file.
pub const MAX_BYTES: u64 = 16 * 1024;
/// A reading older than this many seconds is no data.
pub const STALE_S: u64 = 5;
/// The want file is rewritten this often (the service ignores one older
/// than 30 s).
pub const WANT_EVERY: Duration = Duration::from_secs(10);
const MAX_PEERS: usize = 64;
const MAX_PINGS: usize = 64;
const MAX_TEXT: usize = 64;
const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// The want file's path: `$XDG_RUNTIME_DIR/thinfloe-probe.want`; `None` without
/// the variable.
pub fn want_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    Some(Path::new(&dir).join(WANT_NAME))
}

/// What the menu asks the service to measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Want {
    /// The tunnel: `wg show` and the counters.
    pub vpn: bool,
    /// Every ping target, for the latency chart.
    pub all: bool,
}

impl Want {
    pub fn is_none(self) -> bool {
        !self.vpn && !self.all
    }

    /// The want file's content; `None`: no file.
    pub fn text(self) -> Option<String> {
        match (self.vpn, self.all) {
            (false, false) => None,
            (true, false) => Some("vpn\n".into()),
            (false, true) => Some("all\n".into()),
            (true, true) => Some("vpn\nall\n".into()),
        }
    }
}

/// What `area` and the open tab need measured. A hidden element asks
/// for nothing, so the default layout writes no want file.
pub fn want_for(area: &crate::status::Area, network_tab_open: bool) -> Want {
    Want {
        vpn: area.shows("vpn") || network_tab_open,
        // The latency element asks for every target (wired later).
        all: false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WgLink {
    Up,
    Down,
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgLine {
    pub link: WgLink,
    /// The firewall mark, printed in decimal by the service.
    pub fwmark: Option<u32>,
    /// rx_err, tx_err, rx_drop, tx_drop.
    pub errors: [u64; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerLine {
    pub public_key: String,
    pub endpoint: Option<String>,
    /// Epoch seconds of the last handshake; 0: none yet.
    pub handshake: u64,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingLine {
    pub target: String,
    pub address: String,
    pub rtt_us: Option<u64>,
    pub sent: u64,
    pub answered: u64,
    pub answered_ever: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    /// Epoch seconds when the service wrote it.
    pub time: u64,
    pub wg: Option<WgLine>,
    pub peers: Vec<PeerLine>,
    pub pings: Vec<PingLine>,
}

/// Printable text of at most `MAX_TEXT` characters.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

fn num(s: &str) -> Option<u64> {
    s.parse().ok()
}

fn dash(s: &str) -> Option<String> {
    (s != "-").then(|| clean(s))
}

fn wg_line(f: &[&str]) -> Option<WgLine> {
    let link = match *f.get(1)? {
        "up" => WgLink::Up,
        "down" => WgLink::Down,
        "absent" => WgLink::Absent,
        _ => return None,
    };
    let fwmark = match *f.get(2)? {
        "-" => None,
        s => Some(s.parse().ok()?),
    };
    let mut errors = [0; 4];
    for (i, e) in errors.iter_mut().enumerate() {
        *e = num(f.get(3 + i)?)?;
    }
    Some(WgLine { link, fwmark, errors })
}

fn peer_line(f: &[&str]) -> Option<PeerLine> {
    Some(PeerLine {
        public_key: clean(f.get(1)?),
        endpoint: dash(f.get(2)?),
        handshake: num(f.get(3)?)?,
        rx: num(f.get(4)?)?,
        tx: num(f.get(5)?)?,
    })
}

fn ping_line(f: &[&str]) -> Option<PingLine> {
    Some(PingLine {
        target: clean(f.get(1)?),
        address: clean(f.get(2)?),
        rtt_us: match *f.get(3)? {
            "-" => None,
            s => Some(num(s)?),
        },
        sent: num(f.get(4)?)?,
        answered: num(f.get(5)?)?,
        answered_ever: match *f.get(6)? {
            "0" => false,
            "1" => true,
            _ => return None,
        },
    })
}

/// The probe file's content. Unknown line kinds and trailing fields are
/// ignored, a malformed line is dropped.
pub fn parse(text: &str) -> Reading {
    let mut r = Reading::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "time" => {
                if let Some(t) = f.get(1).and_then(|s| num(s)) {
                    r.time = t;
                }
            }
            "wg" => {
                if let Some(w) = wg_line(&f) {
                    r.wg = Some(w);
                }
            }
            "peer" if r.peers.len() < MAX_PEERS => r.peers.extend(peer_line(&f)),
            "ping" if r.pings.len() < MAX_PINGS => r.pings.extend(ping_line(&f)),
            _ => {}
        }
    }
    r
}

/// Read the probe file; `None`: missing, not a regular file or too big.
pub fn read(path: &Path) -> Option<Reading> {
    let bytes = crate::bounded::read_bounded(path, MAX_BYTES, false).ok()?;
    Some(parse(&String::from_utf8_lossy(&bytes)))
}

/// What the menu knows of the VPN's set-up, apart from the probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VpnSetup {
    /// `wg0.conf` exists.
    pub conf: bool,
    /// The tunnel is switched on (the switch, else the file).
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tunnel {
    NoConf,
    Off,
    NoData,
    Down,
    Starting,
    Connected,
    Idle,
    NoAnswer { minutes: u64 },
}

impl Tunnel {
    pub fn word(&self) -> String {
        match self {
            Tunnel::NoConf => "No VPN set up".into(),
            Tunnel::Off => "off".into(),
            Tunnel::NoData => "no data".into(),
            Tunnel::Down => "down".into(),
            Tunnel::Starting => "starting".into(),
            Tunnel::Connected => "connected".into(),
            Tunnel::Idle => "idle".into(),
            Tunnel::NoAnswer { minutes } => format!("no answer for {minutes} min"),
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            Tunnel::Connected => Tone::Good,
            Tunnel::NoConf | Tunnel::Off | Tunnel::NoData | Tunnel::Idle => Tone::Muted,
            Tunnel::Down | Tunnel::NoAnswer { .. } => Tone::Warn,
            Tunnel::Starting => Tone::Normal,
        }
    }
}

/// The last reading and what the readings so far add to it.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub reading: Option<Reading>,
    /// Some peer's `tx` grew and its `rx` did not since its handshake was
    /// first seen: packets went out and nothing came back.
    pub sent_unanswered: bool,
}

/// The readings so far, as far as `Tunnel` needs them.
#[derive(Debug, Default)]
pub struct Series {
    /// Per peer: the (handshake, rx, tx) first seen with that handshake.
    base: HashMap<String, (u64, u64, u64)>,
    last: Snapshot,
}

impl Series {
    pub fn push(&mut self, r: Reading) {
        let mut unanswered = false;
        for p in &r.peers {
            let base = *self
                .base
                .entry(p.public_key.clone())
                .and_modify(|b| {
                    if b.0 != p.handshake {
                        *b = (p.handshake, p.rx, p.tx);
                    }
                })
                .or_insert((p.handshake, p.rx, p.tx));
            unanswered |= p.tx > base.2 && p.rx <= base.1;
        }
        self.last = Snapshot {
            reading: Some(r),
            sent_unanswered: unanswered,
        };
    }

    pub fn snapshot(&self) -> Snapshot {
        self.last.clone()
    }
}

/// The tunnel's state at `now_epoch`.
pub fn tunnel(snap: Option<&Snapshot>, setup: VpnSetup, now_epoch: u64) -> Tunnel {
    if !setup.conf {
        return Tunnel::NoConf;
    }
    if !setup.enabled {
        return Tunnel::Off;
    }
    let Some((snap, r)) = snap.and_then(|s| s.reading.as_ref().map(|r| (s, r))) else {
        return Tunnel::NoData;
    };
    if now_epoch.saturating_sub(r.time) > STALE_S {
        return Tunnel::NoData;
    }
    let Some(wg) = r.wg.as_ref() else {
        return Tunnel::NoData;
    };
    if wg.link != WgLink::Up {
        return Tunnel::Down;
    }
    let newest = r.peers.iter().map(|p| p.handshake).max().unwrap_or(0);
    if newest == 0 {
        return Tunnel::Starting;
    }
    let age = now_epoch.saturating_sub(newest);
    if age <= HANDSHAKE_FRESH_S {
        Tunnel::Connected
    } else if snap.sent_unanswered {
        Tunnel::NoAnswer { minutes: age / 60 }
    } else {
        Tunnel::Idle
    }
}

/// `42 s ago`, `7 min ago`, `3 h ago`.
pub fn age_text(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s ago"),
        60..3600 => format!("{} min ago", secs / 60),
        _ => format!("{} h ago", secs / 3600),
    }
}

/// Remove the want file; a missing one is fine.
pub fn remove_want(path: &Path) {
    if let Err(e) = crate::atomic::remove(path) {
        eprintln!("thinfloe-menu: cannot remove {}: {e}", path.display());
    }
}

/// Start the sampler thread. Each second it looks at `want`: nothing wanted
/// removes the want file it wrote (once) and reads nothing; otherwise it
/// writes the want file when the want changed or `WANT_EVERY` passed, reads
/// `file` and calls `wake` when the snapshot changed. The thread ends when
/// the caller drops `want`.
pub fn spawn(
    file: PathBuf,
    want_file: Option<PathBuf>,
    want: Arc<Mutex<Want>>,
    wake: impl Fn() + Send + 'static,
) -> Arc<Mutex<Series>> {
    let series: Arc<Mutex<Series>> = Arc::default();
    let shared = series.clone();
    std::thread::spawn(move || {
        let mut written: Option<(Want, Instant)> = None;
        let mut shown: Option<Reading> = None;
        // The caller's copy is the other holder.
        while Arc::strong_count(&want) > 1 {
            let w = *want.lock().unwrap_or_else(|e| e.into_inner());
            if w.is_none() {
                if written.take().is_some()
                    && let Some(p) = &want_file
                {
                    remove_want(p);
                }
                shown = None;
            } else {
                if let (Some(p), Some(text)) = (&want_file, w.text())
                    && written.is_none_or(|(was, at)| was != w || at.elapsed() >= WANT_EVERY)
                {
                    match crate::atomic::write(p, text.as_bytes(), 0o644) {
                        Ok(()) => written = Some((w, Instant::now())),
                        Err(e) => eprintln!("thinfloe-menu: cannot write {}: {e}", p.display()),
                    }
                }
                if let Some(r) = read(&file)
                    && shown.as_ref() != Some(&r)
                {
                    shown = Some(r.clone());
                    shared.lock().unwrap_or_else(|e| e.into_inner()).push(r);
                    wake();
                }
            }
            std::thread::sleep(SAMPLE_EVERY);
        }
        if written.is_some()
            && let Some(p) = &want_file
        {
            remove_want(p);
        }
    });
    series
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Area;
    use crate::testdir::TestDir;
    use std::time::Instant;

    const PEER: &str = "PEERONEPEERONEPEERONEPEERONEPEERONE000=";

    fn reading(time: u64, handshake: u64, rx: u64, tx: u64) -> Reading {
        Reading {
            time,
            wg: Some(WgLine {
                link: WgLink::Up,
                fwmark: Some(51820),
                errors: [0; 4],
            }),
            peers: vec![PeerLine {
                public_key: PEER.into(),
                endpoint: Some("192.0.2.1:51820".into()),
                handshake,
                rx,
                tx,
            }],
            pings: vec![],
        }
    }

    fn snap(r: Reading) -> Snapshot {
        let mut s = Series::default();
        s.push(r);
        s.snapshot()
    }

    const SET: VpnSetup = VpnSetup {
        conf: true,
        enabled: true,
    };

    #[test]
    fn parse_reads_the_contract() {
        let text = format!(
            "time\t1000\nwg\tup\t51820\t1\t2\t3\t4\nfuture\tx\ty\n\
             peer\t{PEER}\t192.0.2.1:51820\t990\t1234\t5678\textra\n\
             peer\tTWO\t-\t0\t0\t0\n\
             peer\tBAD\t-\tnot-a-number\t0\t0\n\
             ping\tvpn-endpoint\t192.0.2.1\t23400\t10\t9\t1\tmore\n\
             ping\tdns\t10.0.0.53\t-\t4\t0\t0\n"
        );
        let r = parse(&text);
        assert_eq!(r.time, 1000);
        let wg = r.wg.unwrap();
        assert_eq!((wg.link, wg.fwmark, wg.errors), (WgLink::Up, Some(51820), [1, 2, 3, 4]));
        assert_eq!(r.peers.len(), 2, "the line with a non-number is dropped");
        assert_eq!(
            r.peers[0],
            PeerLine {
                public_key: PEER.into(),
                endpoint: Some("192.0.2.1:51820".into()),
                handshake: 990,
                rx: 1234,
                tx: 5678
            }
        );
        assert_eq!(r.peers[1].endpoint, None);
        assert_eq!(r.pings.len(), 2);
        assert_eq!(
            r.pings[0],
            PingLine {
                target: "vpn-endpoint".into(),
                address: "192.0.2.1".into(),
                rtt_us: Some(23400),
                sent: 10,
                answered: 9,
                answered_ever: true
            }
        );
        assert_eq!(r.pings[1].rtt_us, None);
        assert!(!r.pings[1].answered_ever);
        let down = parse("time\t5\nwg\tabsent\t-\t0\t0\t0\t0\n");
        assert_eq!(down.wg.unwrap().fwmark, None);
        assert!(parse("wg\tsideways\t-\t0\t0\t0\t0\n").wg.is_none());
    }

    #[test]
    fn parse_bounds_and_cleans_its_input() {
        let mut text = String::from("time\t1\n");
        for i in 0..100 {
            text.push_str(&format!("peer\tk{i}\t-\t0\t0\t0\nping\tt{i}\ta\t-\t0\t0\t0\n"));
        }
        let r = parse(&text);
        assert_eq!((r.peers.len(), r.pings.len()), (64, 64));
        let long = "x".repeat(200);
        let r = parse(&format!("peer\ta\u{1b}[31mb\t{long}\t0\t0\t0\n"));
        assert_eq!(r.peers[0].public_key, "a[31mb");
        assert_eq!(r.peers[0].endpoint.as_ref().unwrap().chars().count(), 64);
    }

    #[test]
    fn the_default_layout_writes_no_want_file() {
        let w = want_for(&Area::shipped(), false);
        assert!(w.is_none());
        assert_eq!(w.text(), None);
    }

    fn area_with(text: &[u8]) -> Area {
        let all: &'static [crate::status::Size] = &[crate::status::Size { w: 1, h: 2 }];
        Area {
            layout: crate::status::layout::parse(text, &|_| Some(all)),
        }
    }

    #[test]
    fn a_hidden_vpn_line_wants_nothing() {
        assert!(want_for(&area_with(b"-vpn 1x2\n"), false).is_none());
        let w = want_for(&area_with(b"vpn 1x2\n"), false);
        assert_eq!(w, Want { vpn: true, all: false });
        assert_eq!(w.text().as_deref(), Some("vpn\n"));
    }

    #[test]
    fn the_network_tab_wants_vpn() {
        let w = want_for(&Area::shipped(), true);
        assert_eq!(w, Want { vpn: true, all: false });
        assert_eq!(Want { vpn: false, all: true }.text().as_deref(), Some("all\n"));
        assert_eq!(Want { vpn: true, all: true }.text().as_deref(), Some("vpn\nall\n"));
    }

    #[test]
    fn tunnel_states() {
        let now = 10_000;
        let t = |r: Reading, setup| tunnel(Some(&snap(r)), setup, now);
        assert_eq!(
            tunnel(
                None,
                VpnSetup {
                    conf: false,
                    enabled: true
                },
                now
            ),
            Tunnel::NoConf
        );
        assert_eq!(
            tunnel(
                None,
                VpnSetup {
                    conf: true,
                    enabled: false
                },
                now
            ),
            Tunnel::Off
        );
        assert_eq!(tunnel(None, SET, now), Tunnel::NoData);
        let mut nowg = reading(now, 0, 0, 0);
        nowg.wg = None;
        assert_eq!(t(nowg, SET), Tunnel::NoData);
        let mut down = reading(now, now - 10, 0, 0);
        down.wg.as_mut().unwrap().link = WgLink::Down;
        assert_eq!(t(down, SET), Tunnel::Down);
        let mut absent = reading(now, now - 10, 0, 0);
        absent.wg.as_mut().unwrap().link = WgLink::Absent;
        assert_eq!(t(absent, SET), Tunnel::Down);
        assert_eq!(t(reading(now, 0, 0, 0), SET), Tunnel::Starting);
        assert_eq!(t(reading(now, now - 179, 0, 0), SET), Tunnel::Connected);
        assert_eq!(t(reading(now, now - 180, 0, 0), SET), Tunnel::Connected);
        assert_eq!(t(reading(now, now - 181, 0, 0), SET), Tunnel::Idle);
        assert_eq!(Tunnel::NoConf.word(), "No VPN set up");
        assert_eq!(Tunnel::Off.word(), "off");
        assert_eq!(Tunnel::NoData.word(), "no data");
        assert_eq!(Tunnel::Down.word(), "down");
        assert_eq!(Tunnel::Starting.word(), "starting");
        assert_eq!(Tunnel::Connected.word(), "connected");
        assert_eq!(Tunnel::Idle.word(), "idle");
        assert_eq!(Tunnel::NoAnswer { minutes: 6 }.word(), "no answer for 6 min");
        use crate::status::connection::Tone;
        assert_eq!(Tunnel::Connected.tone(), Tone::Good);
        for muted in [Tunnel::NoConf, Tunnel::Off, Tunnel::NoData, Tunnel::Idle] {
            assert_eq!(muted.tone(), Tone::Muted);
        }
        for warn in [Tunnel::Down, Tunnel::NoAnswer { minutes: 1 }] {
            assert_eq!(warn.tone(), Tone::Warn);
        }
        assert_eq!(Tunnel::Starting.tone(), Tone::Normal);
    }

    #[test]
    fn tunnel_is_down_when_enabled_without_interface() {
        let mut r = reading(100, 0, 0, 0);
        r.wg = Some(WgLine {
            link: WgLink::Absent,
            fwmark: None,
            errors: [0; 4],
        });
        r.peers.clear();
        assert_eq!(tunnel(Some(&snap(r)), SET, 100), Tunnel::Down);
    }

    #[test]
    fn a_stale_reading_is_no_data() {
        let s = snap(reading(100, 90, 0, 0));
        assert_eq!(tunnel(Some(&s), SET, 105), Tunnel::Connected);
        assert_eq!(tunnel(Some(&s), SET, 106), Tunnel::NoData);
    }

    #[test]
    fn no_answer_needs_bytes_sent_since_the_handshake() {
        let now = 10_000;
        let hs = now - 400;
        let mut series = Series::default();
        series.push(reading(now - 2, hs, 1000, 500));
        assert!(!series.snapshot().sent_unanswered);
        series.push(reading(now - 1, hs, 1000, 500));
        assert_eq!(tunnel(Some(&series.snapshot()), SET, now), Tunnel::Idle);
        series.push(reading(now, hs, 1000, 900));
        assert!(series.snapshot().sent_unanswered);
        assert_eq!(
            tunnel(Some(&series.snapshot()), SET, now),
            Tunnel::NoAnswer { minutes: 6 }
        );
        // Something came back: not unanswered.
        series.push(reading(now, hs, 1100, 900));
        assert!(!series.snapshot().sent_unanswered);
        // A new handshake starts the count again.
        series.push(reading(now, now - 5, 1100, 900));
        series.push(reading(now, now - 5, 1100, 950));
        assert!(series.snapshot().sent_unanswered);
        assert_eq!(tunnel(Some(&series.snapshot()), SET, now), Tunnel::Connected);
    }

    #[test]
    fn age_texts() {
        assert_eq!(age_text(0), "0 s ago");
        assert_eq!(age_text(42), "42 s ago");
        assert_eq!(age_text(59), "59 s ago");
        assert_eq!(age_text(60), "1 min ago");
        assert_eq!(age_text(7 * 60 + 30), "7 min ago");
        assert_eq!(age_text(3 * 3600 + 100), "3 h ago");
    }

    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(8), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn the_sampler_writes_and_removes_the_want_file() {
        let d = TestDir::new("probe", "want");
        let (file, want_file) = (d.join("probe"), d.join("want"));
        std::fs::write(&file, "time\t1\nwg\tup\t-\t0\t0\t0\t0\n").unwrap();
        let want = Arc::new(Mutex::new(Want { vpn: true, all: false }));
        let series = spawn(file, Some(want_file.clone()), want.clone(), || {});
        wait_for("the want file", || {
            std::fs::read_to_string(&want_file).is_ok_and(|t| t == "vpn\n")
        });
        wait_for("a reading", || series.lock().unwrap().snapshot().reading.is_some());
        *want.lock().unwrap() = Want::default();
        wait_for("the want file gone", || !want_file.exists());
        // Not ours: a file that appears while nothing is wanted stays.
        std::fs::write(&want_file, "mine\n").unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(std::fs::read_to_string(&want_file).unwrap(), "mine\n");
    }

    #[test]
    fn remove_want_takes_a_missing_file() {
        let d = TestDir::new("probe", "remove");
        remove_want(&d.join("none"));
        std::fs::write(d.join("w"), "vpn\n").unwrap();
        remove_want(&d.join("w"));
        assert!(!d.join("w").exists());
    }
}
