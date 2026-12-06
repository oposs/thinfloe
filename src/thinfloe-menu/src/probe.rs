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
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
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
/// Samples kept per target, one a second.
pub const WINDOW: usize = 300;
/// A target that was sent this many pings and never answered has "no answer".
pub const NO_ANSWER_AFTER: u64 = 10;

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
        all: area.shows("latency"),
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

/// Printable text of at most `MAX_TEXT` characters, without the bidi
/// overrides and isolates (U+202A-E, U+2066-9) that would reorder it.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(MAX_TEXT)
        .collect()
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
    /// The ping targets with their history, sorted by kind, then address.
    pub targets: Vec<TargetStat>,
}

/// What a ping target is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TargetKind {
    Gateway,
    VpnEndpoint,
    VpnDns,
    Remote,
}

impl TargetKind {
    /// The probe file's target id; unknown ids give `None`.
    pub fn from_id(id: &str) -> Option<TargetKind> {
        match id {
            "gateway" => Some(TargetKind::Gateway),
            "vpn-endpoint" => Some(TargetKind::VpnEndpoint),
            "vpn-dns" => Some(TargetKind::VpnDns),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            TargetKind::Gateway => "Gateway",
            TargetKind::VpnEndpoint => "VPN endpoint",
            TargetKind::VpnDns => "VPN DNS",
            TargetKind::Remote => "Remote desktop",
        }
    }
}

/// One second of a target's history.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sample {
    /// Answered; the round trip in microseconds.
    Rtt(u32),
    Lost,
    /// Nothing was sent, or no reading came that second.
    Gap,
}

#[derive(Debug, Clone)]
pub struct TargetStat {
    pub kind: TargetKind,
    pub address: String,
    /// Oldest first, at most `WINDOW`.
    pub samples: Vec<Sample>,
    pub last_rtt_us: Option<u32>,
    /// Over the window; `None` without sends.
    pub loss_pct: Option<f32>,
    /// Never answered although `NO_ANSWER_AFTER` pings went out.
    pub no_answer: bool,
    /// The target has answered at least once (a target that never did has
    /// no loss figure).
    pub answered_ever: bool,
    /// The newest reading lists the target; `false` for one that has gone.
    pub present: bool,
}

/// What `Series` keeps per target.
#[derive(Debug, Default)]
struct TargetState {
    /// The sample with the sends and answers it stands for.
    window: VecDeque<(Sample, u32, u32)>,
    /// The counters of the last reading.
    prev: Option<(u64, u64)>,
    last_rtt: Option<u32>,
    answered_ever: bool,
    sent: u64,
    last_seen: u64,
}

impl TargetState {
    fn push(&mut self, s: (Sample, u32, u32)) {
        self.window.push_back(s);
        while self.window.len() > WINDOW {
            self.window.pop_front();
        }
    }

    fn gaps(&mut self, n: u64) {
        for _ in 0..n.min(WINDOW as u64) {
            self.push((Sample::Gap, 0, 0));
        }
    }

    fn read(&mut self, p: &PingLine, time: u64) {
        let rtt = p.rtt_us.map(|r| u32::try_from(r).unwrap_or(u32::MAX));
        let fresh = |rtt: Option<u32>| match (p.sent, rtt) {
            (0, _) => (Sample::Gap, 0, 0),
            (_, Some(r)) => (Sample::Rtt(r), 1, 1),
            (_, None) => (Sample::Lost, 1, 0),
        };
        let sample = match self.prev.filter(|&(s, a)| p.sent >= s && p.answered >= a) {
            None => fresh(rtt),
            Some((s, a)) => {
                let sent = p.sent - s;
                let answered = (p.answered - a).min(sent);
                let (sent, answered) = (u32::try_from(sent).unwrap_or(u32::MAX), answered as u32);
                if sent == 0 {
                    (Sample::Gap, 0, 0)
                } else if answered > 0 {
                    // Answered, but no round trip known yet: no time to plot.
                    let sample = rtt.or(self.last_rtt).map_or(Sample::Gap, Sample::Rtt);
                    (sample, sent, answered)
                } else {
                    (Sample::Lost, sent, 0)
                }
            }
        };
        self.push(sample);
        self.prev = Some((p.sent, p.answered));
        if rtt.is_some() {
            self.last_rtt = rtt;
        }
        self.answered_ever |= p.answered_ever;
        self.sent = p.sent;
        self.last_seen = time;
    }

    fn stat(&self, kind: TargetKind, address: &str, now: u64) -> TargetStat {
        let (sent, answered) = self
            .window
            .iter()
            .fold((0u64, 0u64), |(s, a), x| (s + u64::from(x.1), a + u64::from(x.2)));
        TargetStat {
            kind,
            address: address.to_string(),
            samples: self.window.iter().map(|x| x.0).collect(),
            last_rtt_us: self.last_rtt,
            loss_pct: (sent > 0 && self.answered_ever).then(|| (1.0 - answered as f32 / sent as f32) * 100.0),
            no_answer: !self.answered_ever && self.sent >= NO_ANSWER_AFTER,
            answered_ever: self.answered_ever,
            present: self.last_seen == now,
        }
    }
}

/// `4.2 ms` below 10 ms, else `41 ms`.
pub fn ms_text(us: u32) -> String {
    let tenths = (u64::from(us) + 50) / 100;
    if tenths < 100 {
        format!("{}.{} ms", tenths / 10, tenths % 10)
    } else {
        format!("{} ms", (u64::from(us) + 500) / 1000)
    }
}

/// A target's line: `41 ms`, `41 ms 2 %` (loss shown above 0 only), `no answer`
/// (muted) for one that never answered, `lost` while the last second went
/// unanswered.
pub fn ping_text(s: &TargetStat) -> (String, Tone) {
    if s.no_answer {
        return ("no answer".into(), Tone::Muted);
    }
    if !s.present {
        return ("no data".into(), Tone::Muted);
    }
    if !s.answered_ever {
        // Below NO_ANSWER_AFTER sends: not loss, not yet "no answer".
        return ("waiting".into(), Tone::Muted);
    }
    if s.samples.last() == Some(&Sample::Lost) {
        return ("lost".into(), Tone::Warn);
    }
    let Some(rtt) = s.last_rtt_us else {
        return ("no data".into(), Tone::Muted);
    };
    let mut text = ms_text(rtt);
    if let Some(loss) = s.loss_pct.filter(|l| *l > 0.0) {
        text.push_str(&format!(" {} %", loss.round().max(1.0)));
    }
    (text, Tone::Normal)
}

/// The readings so far, as far as `Tunnel` needs them.
#[derive(Debug, Default)]
pub struct Series {
    /// Per peer: the (handshake, rx, tx) first seen with that handshake.
    base: HashMap<String, (u64, u64, u64)>,
    targets: BTreeMap<(TargetKind, String), TargetState>,
    /// The time of the last reading that was sampled.
    last_time: Option<u64>,
    last: Snapshot,
}

impl Series {
    pub fn push(&mut self, r: Reading) {
        let mut unanswered = false;
        // A peer the reading does not list is forgotten.
        self.base.retain(|k, _| r.peers.iter().any(|p| p.public_key == *k));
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
        self.sample(&r);
        self.last = Snapshot {
            targets: self.targets.iter().map(|((k, a), t)| t.stat(*k, a, r.time)).collect(),
            reading: Some(r),
            sent_unanswered: unanswered,
        };
    }

    /// One sample per reading second for every target; seconds skipped
    /// between two readings are gaps. A target unseen for more than
    /// `WINDOW` seconds is forgotten, a repeated line of one target is
    /// ignored, and no new target is taken on beyond `MAX_PINGS`.
    fn sample(&mut self, r: &Reading) {
        let dt = match self.last_time {
            None => 1,
            Some(t) if r.time > t => r.time - t,
            Some(t) if r.time == t => return,
            Some(_) => 1,
        };
        self.last_time = Some(r.time);
        let mut seen = BTreeSet::new();
        for p in &r.pings {
            let Some(kind) = TargetKind::from_id(&p.target) else {
                continue;
            };
            let key = (kind, p.address.clone());
            if seen.contains(&key) {
                continue;
            }
            if !self.targets.contains_key(&key) && self.targets.len() >= MAX_PINGS {
                continue;
            }
            let t = match self.targets.get_mut(&key) {
                Some(t) => {
                    t.gaps(dt - 1);
                    t
                }
                None => self.targets.entry(key.clone()).or_default(),
            };
            t.read(p, r.time);
            seen.insert(key);
        }
        for (key, t) in self.targets.iter_mut() {
            if !seen.contains(key) {
                t.gaps(dt);
            }
        }
        self.targets
            .retain(|_, t| r.time.saturating_sub(t.last_seen) <= WINDOW as u64);
    }

    /// Time passes without a new reading: once the last one is older than
    /// `STALE_S`, the targets are not present and every second since that
    /// is over adds a gap to their history (the current one is left to a
    /// reading that may still come). Returns whether anything changed.
    pub fn tick(&mut self, now_epoch: u64) -> bool {
        let Some(time) = self.last.reading.as_ref().map(|r| r.time) else {
            return false;
        };
        if now_epoch.saturating_sub(time) <= STALE_S {
            return false;
        }
        let from = self.last_time.unwrap_or(time);
        let over = now_epoch - 1;
        let dt = over.saturating_sub(from);
        if dt > 0 {
            for t in self.targets.values_mut() {
                t.gaps(dt);
            }
            self.last_time = Some(over);
        }
        self.targets
            .retain(|_, t| now_epoch.saturating_sub(t.last_seen) <= WINDOW as u64);
        let was = self.last.targets.iter().any(|t| t.present) || dt > 0;
        self.last.targets = self
            .targets
            .iter()
            .map(|((k, a), t)| t.stat(*k, a, now_epoch))
            .collect();
        was
    }

    /// How many targets have state (tests).
    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.targets.len()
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
/// `file` and calls `wake` when the snapshot changed. The want file is
/// written under `want`'s lock, so a caller that clears `want` and removes
/// the file under that lock (`App`'s `stop_probe`) cannot have it written
/// again behind its back. The thread ends when the caller drops `want`.
pub fn spawn(
    file: PathBuf,
    want_file: Option<PathBuf>,
    want: Arc<Mutex<Want>>,
    wake: impl Fn() + Send + 'static,
) -> Arc<Mutex<Series>> {
    spawn_every(file, want_file, want, wake, SAMPLE_EVERY)
}

/// `spawn`, looking every `every` (tests).
fn spawn_every(
    file: PathBuf,
    want_file: Option<PathBuf>,
    want: Arc<Mutex<Want>>,
    wake: impl Fn() + Send + 'static,
    every: Duration,
) -> Arc<Mutex<Series>> {
    let series: Arc<Mutex<Series>> = Arc::default();
    let shared = series.clone();
    std::thread::spawn(move || {
        let mut written: Option<(Want, Instant)> = None;
        let mut shown: Option<Reading> = None;
        // The caller's copy is the other holder.
        while Arc::strong_count(&want) > 1 {
            let guard = want.lock().unwrap_or_else(|e| e.into_inner());
            let w = *guard;
            if w.is_none() {
                drop(guard);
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
                drop(guard);
                let changed = match read(&file) {
                    Some(r) if shown.as_ref() != Some(&r) => {
                        shown = Some(r.clone());
                        shared.lock().unwrap_or_else(|e| e.into_inner()).push(r);
                        true
                    }
                    // Nothing new: a probe that stopped writing shows as no data.
                    _ => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        shared.lock().unwrap_or_else(|e| e.into_inner()).tick(now)
                    }
                };
                if changed {
                    wake();
                }
            }
            std::thread::sleep(every);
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

    fn pinged(time: u64, sent: u64) -> Reading {
        let mut r = reading(time, time, 0, 0);
        r.pings = vec![PingLine {
            target: "vpn-endpoint".into(),
            address: "192.0.2.1".into(),
            rtt_us: Some(20_000),
            sent,
            answered: sent,
            answered_ever: true,
        }];
        r
    }

    #[test]
    fn a_probe_that_stopped_writing_shows_gaps_and_no_data() {
        let mut s = Series::default();
        for i in 0..3 {
            s.push(pinged(100 + i, 1 + i));
        }
        assert!(!s.tick(102 + STALE_S), "a reading of STALE_S seconds ago still counts");
        let t = &s.snapshot().targets[0];
        assert!(t.present);
        let n = t.samples.len();
        // The seconds that are over are gaps; the current one is not yet.
        assert!(s.tick(102 + STALE_S + 5));
        let t = s.snapshot().targets[0].clone();
        assert!(!t.present);
        assert_eq!(ping_text(&t), ("no data".into(), Tone::Muted));
        assert_eq!(t.samples.len(), n + 4 + STALE_S as usize);
        assert!(t.samples[n..].iter().all(|x| *x == Sample::Gap));
        // One more second is one more gap; a repeat of the same second is none.
        assert!(s.tick(102 + STALE_S + 6));
        assert!(!s.tick(102 + STALE_S + 6));
        assert_eq!(s.snapshot().targets[0].samples.len(), n + 5 + STALE_S as usize);
        // The probe comes back: the gap is not counted twice.
        s.push(pinged(102 + STALE_S + 8, 9));
        let t = &s.snapshot().targets[0];
        assert!(t.present);
        assert_eq!(t.samples.len(), n + 8 + STALE_S as usize);
        assert!(matches!(t.samples.last(), Some(Sample::Rtt(_))));
    }

    #[test]
    fn a_reading_in_the_second_of_a_tick_is_sampled() {
        let mut s = Series::default();
        for i in 0..3 {
            s.push(pinged(100 + i, 1 + i));
        }
        assert!(s.tick(112));
        assert!(!s.snapshot().targets[0].present);
        s.push(pinged(112, 4));
        let t = &s.snapshot().targets[0];
        assert!(t.present, "the reading of second 112 is shown at once");
        assert_eq!(ping_text(t), ("20 ms".into(), Tone::Normal));
        assert_eq!(t.samples.len(), 13);
        assert_eq!(t.samples.last(), Some(&Sample::Rtt(20_000)));
    }

    #[test]
    fn a_gone_peer_is_forgotten() {
        let mut s = Series::default();
        s.push(reading(100, 90, 10, 10));
        let mut other = reading(101, 90, 10, 10);
        other.peers[0].public_key = "OTHER".into();
        s.push(other);
        assert_eq!(s.base.keys().collect::<Vec<_>>(), ["OTHER"]);
    }

    #[test]
    fn an_answer_without_any_round_trip_is_a_gap() {
        let mut s = Series::default();
        s.push(with_pings(100, vec![pl("gateway", 0, 0, None, false)]));
        s.push(with_pings(101, vec![pl("gateway", 1, 1, None, true)]));
        let t = &s.snapshot().targets[0];
        assert_eq!(t.samples, [Sample::Gap, Sample::Gap]);
        assert_eq!(t.loss_pct, Some(0.0), "the answer still counts");
    }

    #[test]
    fn a_repeated_ping_line_is_one_sample() {
        let mut s = Series::default();
        let line = pl("gateway", 1, 1, Some(900), true);
        s.push(with_pings(100, vec![line.clone(), line]));
        assert_eq!(s.snapshot().targets[0].samples, [Sample::Rtt(900)]);
    }

    #[test]
    fn targets_are_bounded() {
        let mut s = Series::default();
        let many = |time: u64, from: usize| {
            let pings = (from..from + MAX_PINGS)
                .map(|i| PingLine {
                    address: format!("10.0.{}.{}", i / 256, i % 256),
                    ..pl("gateway", 1, 1, Some(1), true)
                })
                .collect();
            with_pings(time, pings)
        };
        s.push(many(100, 0));
        s.push(many(101, MAX_PINGS));
        s.push(many(102, 2 * MAX_PINGS));
        assert!(s.tracked() <= MAX_PINGS, "{} targets kept", s.tracked());
    }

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
        // Bidi overrides and isolates would reorder the text around them.
        let r = parse("peer\ta\u{202e}b\u{2066}c\u{202a}d\u{2069}e\t-\t0\t0\t0\n");
        assert_eq!(r.peers[0].public_key, "abcde");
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
        let mut unanswered = snap(reading(now, now - 400, 0, 0));
        unanswered.sent_unanswered = true;
        assert_eq!(tunnel(Some(&unanswered), SET, now), Tunnel::NoAnswer { minutes: 6 });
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

    fn pl(target: &str, sent: u64, answered: u64, rtt: Option<u64>, ever: bool) -> PingLine {
        PingLine {
            target: target.into(),
            address: "10.0.0.53".into(),
            rtt_us: rtt,
            sent,
            answered,
            answered_ever: ever,
        }
    }

    fn with_pings(time: u64, pings: Vec<PingLine>) -> Reading {
        Reading {
            time,
            pings,
            ..Reading::default()
        }
    }

    #[test]
    fn samples_follow_sent_and_answered() {
        let mut s = Series::default();
        s.push(with_pings(100, vec![pl("vpn-dns", 1, 1, Some(4200), true)]));
        s.push(with_pings(101, vec![pl("vpn-dns", 2, 2, Some(5000), true)]));
        s.push(with_pings(102, vec![pl("vpn-dns", 2, 2, Some(5000), true)]));
        s.push(with_pings(103, vec![pl("vpn-dns", 3, 2, None, true)]));
        let t = &s.snapshot().targets;
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].kind, TargetKind::VpnDns);
        assert_eq!(
            t[0].samples,
            [Sample::Rtt(4200), Sample::Rtt(5000), Sample::Gap, Sample::Lost]
        );
        assert_eq!(t[0].last_rtt_us, Some(5000));
        assert!(!t[0].no_answer);
        assert_eq!(ping_text(&t[0]), ("lost".to_string(), Tone::Warn));
    }

    #[test]
    fn skipped_seconds_are_gaps() {
        let mut s = Series::default();
        s.push(with_pings(100, vec![pl("gateway", 1, 1, Some(900), true)]));
        s.push(with_pings(104, vec![pl("gateway", 2, 2, Some(900), true)]));
        let t = &s.snapshot().targets;
        assert_eq!(
            t[0].samples,
            [
                Sample::Rtt(900),
                Sample::Gap,
                Sample::Gap,
                Sample::Gap,
                Sample::Rtt(900)
            ]
        );
    }

    #[test]
    fn loss_is_over_the_window() {
        let mut s = Series::default();
        s.push(with_pings(0, vec![pl("gateway", 1, 0, None, true)]));
        assert_eq!(s.snapshot().targets[0].loss_pct, Some(100.0));
        for i in 1..=300u64 {
            s.push(with_pings(i, vec![pl("gateway", i + 1, i, Some(1000), true)]));
        }
        let t = &s.snapshot().targets[0];
        assert_eq!(t.samples.len(), WINDOW);
        assert_eq!(t.loss_pct, Some(0.0), "the lost first sample left the window");
        assert_eq!(ping_text(t), ("1.0 ms".to_string(), Tone::Normal));
        // Without any send there is no loss figure.
        let mut s = Series::default();
        s.push(with_pings(0, vec![pl("gateway", 0, 0, None, false)]));
        assert_eq!(s.snapshot().targets[0].loss_pct, None);
    }

    #[test]
    fn loss_shows_in_the_text() {
        let mut s = Series::default();
        s.push(with_pings(0, vec![pl("gateway", 1, 1, Some(41_000), true)]));
        for i in 1..50u64 {
            s.push(with_pings(i, vec![pl("gateway", i + 1, i, Some(41_000), true)]));
        }
        s.push(with_pings(50, vec![pl("gateway", 51, 50, Some(41_000), true)]));
        let t = &s.snapshot().targets[0];
        assert_eq!(ping_text(t), ("41 ms 2 %".to_string(), Tone::Normal));
    }

    #[test]
    fn a_target_that_never_answers_is_no_answer_not_loss() {
        let mut s = Series::default();
        for i in 0..NO_ANSWER_AFTER {
            s.push(with_pings(i, vec![pl("vpn-endpoint", i + 1, 0, None, false)]));
            let t = &s.snapshot().targets[0];
            assert_eq!(t.no_answer, i + 1 >= NO_ANSWER_AFTER, "after {} sends", i + 1);
            assert_eq!(t.loss_pct, None, "never answered: no loss figure");
            let (text, tone) = ping_text(t);
            assert_eq!(tone, Tone::Muted, "after {} sends: {text}", i + 1);
            assert_eq!(text == "no answer", i + 1 >= NO_ANSWER_AFTER);
            assert_ne!(text, "lost");
        }
        let t = &s.snapshot().targets[0];
        assert_eq!(ping_text(t), ("no answer".to_string(), Tone::Muted));
    }

    #[test]
    fn a_gone_target_shows_no_live_time() {
        let mut s = Series::default();
        s.push(with_pings(0, vec![pl("vpn-dns", 1, 1, Some(41_000), true)]));
        assert_eq!(ping_text(&s.snapshot().targets[0]), ("41 ms".to_string(), Tone::Normal));
        s.push(with_pings(1, vec![]));
        let t = &s.snapshot().targets[0];
        assert!(!t.present);
        assert_eq!(ping_text(t), ("no data".to_string(), Tone::Muted));
    }

    #[test]
    fn a_gone_target_is_dropped_after_the_window() {
        let mut s = Series::default();
        s.push(with_pings(
            0,
            vec![pl("gateway", 1, 1, Some(1), true), pl("vpn-dns", 1, 1, Some(1), true)],
        ));
        s.push(with_pings(1, vec![pl("gateway", 2, 2, Some(1), true)]));
        assert_eq!(s.snapshot().targets.len(), 2);
        s.push(with_pings(WINDOW as u64 + 1, vec![pl("gateway", 3, 3, Some(1), true)]));
        let t = &s.snapshot().targets;
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].kind, TargetKind::Gateway);
        assert_eq!(s.tracked(), 1, "its state is gone too");
        // Sorted by kind, then address; unknown ids are ignored.
        let mut s = Series::default();
        s.push(with_pings(
            0,
            vec![
                pl("vpn-dns", 1, 1, Some(1), true),
                pl("gateway", 1, 1, Some(1), true),
                pl("dns", 1, 1, Some(1), true),
            ],
        ));
        let kinds: Vec<_> = s.snapshot().targets.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [TargetKind::Gateway, TargetKind::VpnDns]);
    }

    #[test]
    fn target_kinds_and_ms_texts() {
        assert_eq!(TargetKind::from_id("gateway"), Some(TargetKind::Gateway));
        assert_eq!(TargetKind::from_id("vpn-endpoint"), Some(TargetKind::VpnEndpoint));
        assert_eq!(TargetKind::from_id("vpn-dns"), Some(TargetKind::VpnDns));
        assert_eq!(TargetKind::from_id("remote"), None);
        let names: Vec<_> = [
            TargetKind::Gateway,
            TargetKind::VpnEndpoint,
            TargetKind::VpnDns,
            TargetKind::Remote,
        ]
        .map(TargetKind::name)
        .to_vec();
        assert_eq!(names, ["Gateway", "VPN endpoint", "VPN DNS", "Remote desktop"]);
    }

    #[test]
    fn ms_texts() {
        assert_eq!(ms_text(4200), "4.2 ms");
        assert_eq!(ms_text(9_949), "9.9 ms");
        assert_eq!(ms_text(10_000), "10 ms");
        assert_eq!(ms_text(41_400), "41 ms");
        assert_eq!(ms_text(0), "0.0 ms");
    }

    #[test]
    fn the_latency_tile_wants_all() {
        let w = want_for(&area_with(b"latency 1x2\n"), false);
        assert_eq!(w, Want { vpn: false, all: true });
        assert!(want_for(&area_with(b"-latency 1x2\n"), false).is_none());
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
        let every = Duration::from_millis(50);
        let series = spawn_every(file, Some(want_file.clone()), want.clone(), || {}, every);
        wait_for("the want file", || {
            std::fs::read_to_string(&want_file).is_ok_and(|t| t == "vpn\n")
        });
        wait_for("a reading", || series.lock().unwrap().snapshot().reading.is_some());
        *want.lock().unwrap() = Want::default();
        wait_for("the want file gone", || !want_file.exists());
        // Not ours: a file that appears while nothing is wanted stays.
        std::fs::write(&want_file, "mine\n").unwrap();
        std::thread::sleep(every * 5);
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
