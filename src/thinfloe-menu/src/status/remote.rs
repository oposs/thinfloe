//! The Remote desktop element: the ThinLinc or OxuLnk session the menu
//! started and its connection as the kernel sees it: the server, the round
//! trip with its jitter, the rates in both directions, retransmissions and
//! whether the traffic goes through the VPN. It draws from the tracker's last
//! copy with the rows of the connection element, and is hidden until the user
//! turns it on. Without a session it shows the one muted word `none`.

use super::connection::{Row, Tone, label, paint_rows, value};
use super::{Data, Element, Size, Source, background};
use crate::probe::ms_text;
use crate::remote::{self, Conn};
use egui::Rect;
use std::time::{Duration, Instant};

pub struct Remote;

const SIZES: &[Size] = &[Size { w: 1, h: 2 }, Size { w: 2, h: 1 }];

/// A byte rate as `4.2 MB/s`: the three digits of `netstat::bytes` without
/// trailing zeros.
fn rate_text(bytes_s: f64) -> String {
    let t = crate::netstat::bytes(if bytes_s.is_finite() {
        bytes_s.max(0.0) as u64
    } else {
        0
    });
    let (num, unit) = t.split_once(' ').unwrap_or((&t, ""));
    let num = if num.contains('.') {
        num.trim_end_matches('0').trim_end_matches('.')
    } else {
        num
    };
    format!("{num} {unit}/s")
}

/// `3/s`, with one decimal below 10 when it is not whole.
fn per_s(x: f64) -> String {
    let x = if x.is_finite() { x.max(0.0) } else { 0.0 };
    if x >= 10.0 || (x - x.round()).abs() < 0.05 {
        format!("{:.0}/s", x)
    } else {
        format!("{x:.1}/s")
    }
}

fn latency_text(c: &Conn) -> String {
    format!("{} ±{}", ms_text(c.rtt_us), (u64::from(c.rttvar_us) + 500) / 1000)
}

/// The rows: the session, and while it has a connection its server, round
/// trip, rates, retransmissions and the way through the VPN.
pub fn rows(snap: Option<&remote::Snapshot>) -> Vec<Row> {
    let row = |label: &'static str, text: String, tone: Tone, drop: u8, right: bool| Row {
        label,
        runs: vec![value(text, tone)],
        drop,
        right,
    };
    // The shown connection names the client; before it exists, the first session.
    let Some(first) = snap.and_then(|s| {
        s.conns
            .first()
            .map(|c| c.client)
            .or_else(|| s.sessions.first().copied())
    }) else {
        return vec![Row {
            label: "Session",
            runs: vec![label("none", Tone::Muted)],
            drop: 0,
            right: false,
        }];
    };
    let snap = snap.expect("a session came from the snapshot");
    let more = snap.conns.len().saturating_sub(1);
    let name = if more > 0 {
        format!("{} +{more}", first.name())
    } else {
        first.name().to_string()
    };
    let mut out = vec![Row {
        label: "Session",
        runs: vec![label(name, Tone::Normal)],
        drop: 0,
        right: false,
    }];
    let Some(c) = snap.conns.first() else {
        out.push(Row {
            label: "Server",
            runs: vec![label("no connection", Tone::Muted)],
            drop: 2,
            right: false,
        });
        return out;
    };
    out.push(row("Server", c.remote.to_string(), Tone::Normal, 2, false));
    out.push(row("Latency", latency_text(c), Tone::Normal, 1, false));
    out.push(row(
        "Down",
        format!("{}, peak {}", rate_text(c.down_bytes_s), rate_text(c.peak_down_bytes_s)),
        Tone::Normal,
        1,
        true,
    ));
    out.push(row("Up", rate_text(c.up_bytes_s), Tone::Normal, 3, true));
    let tone = if c.retrans_warn { Tone::Warn } else { Tone::Normal };
    out.push(row("Retrans", per_s(c.retrans_per_s), tone, 3, true));
    if c.via_vpn {
        out.push(row("Via", "VPN".into(), Tone::Normal, 4, true));
    }
    out
}

impl Element for Remote {
    fn id(&self) -> &'static str {
        "remote"
    }

    fn name(&self) -> &'static str {
        "Remote desktop"
    }

    fn sizes(&self) -> &'static [Size] {
        SIZES
    }

    fn short_size(&self) -> Option<Size> {
        None
    }

    fn sources(&self) -> &'static [Source] {
        &[Source::Remote]
    }

    fn has_content(&self, _data: &Data) -> bool {
        true
    }

    fn draw(&self, ui: &mut egui::Ui, rect: Rect, size: Size, data: &Data, _now: Instant) {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        background(ui, rect);
        paint_rows(ui, rect, size, rows(data.remote));
    }

    fn next_change(&self, _data: &Data, _rect: Rect, _now: Instant) -> Option<Duration> {
        None
    }

    fn refresh(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }

    fn shown_by_default(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, CELL_HEIGHTS, rect_of, shapes, text_boxes};
    use super::*;
    use crate::probe::Sample;
    use crate::remote::Client;

    fn conn() -> Conn {
        Conn {
            client: Client::ThinLinc,
            remote: "203.0.113.9:22".parse().unwrap(),
            rtt_us: 23_000,
            rttvar_us: 4_000,
            down_bytes_s: 4_200_000.0,
            up_bytes_s: 120_000.0,
            peak_down_bytes_s: 11_000_000.0,
            retrans_per_s: 0.0,
            retrans_warn: false,
            via_vpn: false,
            bytes_received: 1_000_000,
        }
    }

    fn snap(conns: Vec<Conn>) -> remote::Snapshot {
        remote::Snapshot {
            sessions: vec![Client::ThinLinc],
            conns,
            rtt: vec![Sample::Rtt(23_000); 5],
        }
    }

    fn text_of(r: &Row) -> String {
        r.runs.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    fn data(s: &remote::Snapshot) -> Data<'_> {
        Data {
            remote: Some(s),
            ..Data::EMPTY
        }
    }

    #[test]
    fn remote_draws_inside_its_rect_at_every_size() {
        let mut c = conn();
        c.via_vpn = true;
        c.retrans_per_s = 3.0;
        c.retrans_warn = true;
        let s = snap(vec![c, conn()]);
        testing::assert_inside(&Remote, &data(&s), Instant::now());
        let none = remote::Snapshot::default();
        testing::assert_inside(&Remote, &data(&none), Instant::now());
        for size in SIZES {
            for h in CELL_HEIGHTS {
                let out = shapes(&Remote, rect_of(*size, h), *size, &data(&s), Instant::now());
                assert!(!text_boxes(&out).is_empty());
            }
        }
    }

    #[test]
    fn no_session_is_none_muted() {
        for snap in [None, Some(&remote::Snapshot::default())] {
            let r = rows(snap);
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].label, "Session");
            assert_eq!(r[0].runs[0].text, "none");
            assert_eq!(r[0].runs[0].tone, Tone::Muted);
        }
        // A session but no socket yet.
        let s = snap(vec![]);
        let r = rows(Some(&s));
        assert_eq!(r[0].runs[0].text, "ThinLinc");
        assert_eq!(r[1].label, "Server");
        assert_eq!(r[1].runs[0].text, "no connection");
        assert_eq!(r[1].runs[0].tone, Tone::Muted);
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn rows_of_a_session() {
        let s = snap(vec![conn()]);
        let r = rows(Some(&s));
        let labels: Vec<&str> = r.iter().map(|x| x.label).collect();
        assert_eq!(labels, ["Session", "Server", "Latency", "Down", "Up", "Retrans"]);
        let texts: Vec<String> = r.iter().map(text_of).collect();
        assert_eq!(
            texts,
            [
                "ThinLinc",
                "203.0.113.9:22",
                "23 ms ±4",
                "4.2 MB/s, peak 11 MB/s",
                "120 kB/s",
                "0/s"
            ]
        );
        let drops: Vec<(u8, bool)> = r.iter().map(|x| (x.drop, x.right)).collect();
        assert_eq!(
            drops,
            [(0, false), (2, false), (1, false), (1, true), (3, true), (3, true)]
        );
        // More connections, through the VPN.
        let mut v = conn();
        v.via_vpn = true;
        let s = snap(vec![v, conn(), conn()]);
        let r = rows(Some(&s));
        assert_eq!(text_of(&r[0]), "ThinLinc +2");
        let via = r.last().unwrap();
        assert_eq!(
            (via.label, text_of(via).as_str(), via.drop, via.right),
            ("Via", "VPN", 4, true)
        );
    }

    #[test]
    fn retrans_warns() {
        let mut c = conn();
        c.retrans_per_s = 3.0;
        c.retrans_warn = true;
        let s = snap(vec![c]);
        let r = rows(Some(&s));
        let t = r.iter().find(|x| x.label == "Retrans").unwrap();
        assert_eq!(text_of(t), "3/s");
        assert_eq!(t.runs[0].tone, Tone::Warn);
        let s = snap(vec![conn()]);
        let r = rows(Some(&s));
        let t = r.iter().find(|x| x.label == "Retrans").unwrap();
        assert_eq!(t.runs[0].tone, Tone::Normal);
    }

    #[test]
    fn a_received_megabyte_count_reads_as_bytes_per_second() {
        use crate::sockdiag::TcpSock;
        use std::time::Duration;
        let t0 = Instant::now();
        let mut t = crate::remote::Tracker::default();
        let s = [crate::remote::Session {
            client: Client::ThinLinc,
            pgid: 1,
        }];
        let sock = |rx: u64| {
            (
                Client::ThinLinc,
                TcpSock {
                    inode: 1,
                    local: "192.0.2.5:40000".parse().unwrap(),
                    remote: "203.0.113.9:443".parse().unwrap(),
                    rtt_us: 20_000,
                    rttvar_us: 3_000,
                    total_retrans: 0,
                    bytes_received: rx,
                    bytes_acked: 0,
                },
            )
        };
        t.push(t0, &s, vec![sock(1_000)], &[]);
        t.push(t0 + Duration::from_secs(1), &s, vec![sock(1_000 + 4_200_000)], &[]);
        let snap = t.snapshot();
        let r = rows(Some(&snap));
        let down = r.iter().find(|x| x.label == "Down").unwrap();
        assert_eq!(text_of(down), "4.2 MB/s, peak 4.2 MB/s");
    }

    #[test]
    fn the_session_is_named_from_the_shown_connection() {
        let mut c = conn();
        c.client = Client::OxuLnk;
        let s = remote::Snapshot {
            sessions: vec![Client::ThinLinc, Client::OxuLnk],
            conns: vec![c],
            rtt: vec![],
        };
        let r = rows(Some(&s));
        assert_eq!(text_of(&r[0]), Client::OxuLnk.name());
    }
}
