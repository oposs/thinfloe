//! The VPN element: the tunnel's state in a word, then the endpoint of the
//! peer, when its last handshake was and the bytes through the tunnel. It
//! draws from the probe's last copy, with the rows of the connection
//! element, and is hidden until the user turns it on. With no `wg0.conf` it
//! shows the one muted line `No VPN set up`; a fact that is not known has no
//! row. When the rows do not fit they are left out in the order traffic,
//! `Outside`, endpoint, then handshake and `Inside`; the state stays.
//! `Inside` (the tunnel's DNS server) and `Outside` (the peer's endpoint)
//! show the ping times. Endpoint and handshake are those of the peer heard
//! from last; traffic is the sum over all peers, the tunnel's total.

use super::connection::{Row, Run, Tone, label, paint_rows, value};
use super::{Data, Element, Size, Source, background};
use crate::probe::{self, Tunnel, VpnSetup};
use egui::Rect;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Vpn;

const SIZES: &[Size] = &[Size { w: 1, h: 2 }, Size { w: 2, h: 1 }];

/// The rows: the state, and while the tunnel has peers their endpoint,
/// handshake age and bytes.
pub fn rows(snap: Option<&probe::Snapshot>, setup: VpnSetup, now_epoch: u64) -> Vec<Row> {
    let state = probe::tunnel(snap, setup, now_epoch);
    let row = |label: &'static str, runs: Vec<Run>, drop: u8, right: bool| Row {
        label,
        runs,
        drop,
        right,
    };
    let word = if state == Tunnel::NoConf {
        label(state.word(), Tone::Muted)
    } else {
        value(state.word(), state.tone())
    };
    let mut out = vec![row("VPN", vec![word], 0, false)];
    if matches!(state, Tunnel::NoConf | Tunnel::Off) {
        return out;
    }
    let Some(r) = snap.and_then(|s| s.reading.as_ref()) else {
        return out;
    };
    let newest = r.peers.iter().max_by_key(|p| p.handshake);
    if let Some(e) = newest.and_then(|p| p.endpoint.as_deref()) {
        out.push(row("Endpoint", vec![value(e, Tone::Normal)], 2, false));
    }
    if let Some(p) = newest.filter(|p| p.handshake > 0) {
        let age = probe::age_text(now_epoch.saturating_sub(p.handshake));
        out.push(row("Handshake", vec![value(age, Tone::Normal)], 1, false));
    }
    if !r.peers.is_empty() {
        let rx: u64 = r.peers.iter().map(|p| p.rx).sum();
        let tx: u64 = r.peers.iter().map(|p| p.tx).sum();
        out.push(row(
            "Traffic",
            vec![
                value(format!("↓ {}", crate::netstat::bytes(rx)), Tone::Normal),
                value(format!("↑ {}", crate::netstat::bytes(tx)), Tone::Normal),
            ],
            4,
            true,
        ));
    }
    let targets = snap.map_or(&[][..], |s| &s.targets[..]);
    for (kind, name, drop) in [
        (probe::TargetKind::VpnDns, "Inside", 1),
        (probe::TargetKind::VpnEndpoint, "Outside", 3),
    ] {
        if let Some(t) = targets.iter().find(|t| t.kind == kind) {
            let (text, tone) = probe::ping_text(t);
            out.push(row(name, vec![value(text, tone)], drop, true));
        }
    }
    out
}

/// Epoch seconds of the menu's clock; the system clock when the menu has
/// none yet (0 would make every handshake "0 s ago" and no reading stale).
fn epoch(wall: Option<SystemTime>) -> u64 {
    wall.unwrap_or_else(SystemTime::now)
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Element for Vpn {
    fn id(&self) -> &'static str {
        "vpn"
    }

    fn name(&self) -> &'static str {
        "VPN"
    }

    fn sizes(&self) -> &'static [Size] {
        SIZES
    }

    fn short_size(&self) -> Option<Size> {
        None
    }

    fn sources(&self) -> &'static [Source] {
        &[Source::Probe]
    }

    fn has_content(&self, _data: &Data) -> bool {
        true
    }

    fn draw(&self, ui: &mut egui::Ui, rect: Rect, size: Size, data: &Data, _now: Instant) {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        background(ui, rect);
        paint_rows(ui, rect, size, rows(data.probe, data.vpn_setup, epoch(data.wall)));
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
    use crate::probe::{PeerLine, Reading, WgLine, WgLink};
    use crate::status::connection::{Face, fit, min_row};
    use crate::status::sizes_for;

    const NOW: u64 = 10_000;

    fn setup() -> VpnSetup {
        VpnSetup {
            conf: true,
            enabled: true,
        }
    }

    fn snap(handshake: u64, unanswered: bool) -> probe::Snapshot {
        probe::Snapshot {
            reading: Some(Reading {
                time: NOW,
                wg: Some(WgLine {
                    link: WgLink::Up,
                    fwmark: None,
                    errors: [0; 4],
                }),
                peers: vec![PeerLine {
                    public_key: "k".into(),
                    endpoint: Some("203.0.113.9:51820".into()),
                    handshake,
                    rx: 12_300_000,
                    tx: 1_400_000,
                }],
                pings: vec![],
            }),
            sent_unanswered: unanswered,
            targets: vec![],
        }
    }

    fn labels(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.label).collect()
    }

    fn data<'a>(s: &'a probe::Snapshot, setup: VpnSetup) -> Data<'a> {
        Data {
            probe: Some(s),
            vpn_setup: setup,
            wall: Some(UNIX_EPOCH + Duration::from_secs(NOW)),
            ..Data::EMPTY
        }
    }

    fn text_of(r: &Row) -> String {
        r.runs.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn vpn_draws_inside_its_rect_at_every_size() {
        let s = snap(NOW - 30, false);
        // No conf and switched off draw their one row inside the rect too.
        for other in [
            VpnSetup {
                conf: false,
                enabled: false,
            },
            VpnSetup {
                conf: true,
                enabled: false,
            },
        ] {
            let d = data(&s, other);
            testing::assert_inside(&Vpn, &d, Instant::now());
            for size in SIZES {
                let out = shapes(&Vpn, rect_of(*size, CELL_HEIGHTS[0]), *size, &d, Instant::now());
                assert!(!text_boxes(&out).is_empty());
            }
        }
        let d = data(&s, setup());
        testing::assert_inside(&Vpn, &d, Instant::now());
        for size in SIZES {
            for h in CELL_HEIGHTS {
                let out = shapes(&Vpn, rect_of(*size, h), *size, &d, Instant::now());
                assert!(!text_boxes(&out).is_empty());
            }
        }
    }

    #[test]
    fn rows_for_each_state() {
        let s = snap(NOW - 30, false);
        let r = rows(Some(&s), setup(), NOW);
        assert_eq!(labels(&r), ["VPN", "Endpoint", "Handshake", "Traffic"]);
        assert_eq!(r[0].runs[0].text, "connected");
        assert_eq!(r[0].runs[0].tone, Tone::Good);
        assert_eq!(text_of(&r[1]), "203.0.113.9:51820");
        assert_eq!(text_of(&r[2]), "30 s ago");
        assert_eq!(text_of(&r[3]), "↓ 12.3 MB ↑ 1.40 MB");
        let drops: Vec<(u8, bool)> = r.iter().map(|x| (x.drop, x.right)).collect();
        assert_eq!(drops, [(0, false), (2, false), (1, false), (4, true)]);
        // Silent for 6 minutes with packets going out: a warning.
        let s = snap(NOW - 360, true);
        let r = rows(Some(&s), setup(), NOW);
        assert_eq!(r[0].runs[0].text, "no answer for 6 min");
        assert_eq!(r[0].runs[0].tone, Tone::Warn);
        // Switched off: muted, the VPN row first.
        let r = rows(
            Some(&s),
            VpnSetup {
                conf: true,
                enabled: false,
            },
            NOW,
        );
        assert_eq!(r[0].runs[0].text, "off");
        assert_eq!(r[0].runs[0].tone, Tone::Muted);
        // No reading: the word alone.
        let r = rows(None, setup(), NOW);
        assert_eq!(labels(&r), ["VPN"]);
        assert_eq!(r[0].runs[0].text, "no data");
    }

    #[test]
    fn inside_and_outside_rows() {
        let mut s = snap(NOW - 30, false);
        let mut series = probe::Series::default();
        let mut r = s.reading.take().unwrap();
        let ping = |target: &str, addr: &str, rtt, sent, answered, ever| probe::PingLine {
            target: target.into(),
            address: addr.into(),
            rtt_us: rtt,
            sent,
            answered,
            answered_ever: ever,
        };
        r.pings = vec![
            ping("vpn-dns", "10.8.0.1", Some(41_000), 5, 5, true),
            ping("vpn-endpoint", "203.0.113.9", None, 12, 0, false),
        ];
        series.push(r);
        let s = series.snapshot();
        let shown = rows(Some(&s), setup(), NOW);
        assert_eq!(
            labels(&shown),
            ["VPN", "Endpoint", "Handshake", "Traffic", "Inside", "Outside"]
        );
        let inside = &shown[4];
        assert_eq!(
            (text_of(inside).as_str(), inside.drop, inside.right),
            ("41 ms", 1, true)
        );
        assert_eq!(inside.runs[0].tone, Tone::Normal);
        let outside = &shown[5];
        assert_eq!(
            (text_of(outside).as_str(), outside.drop, outside.right),
            ("no answer", 3, true)
        );
        assert_eq!(outside.runs[0].tone, Tone::Muted);
        // The targets vanish from the next reading: no live-looking time.
        let mut r = s.reading.clone().unwrap();
        r.time += 1;
        r.pings.clear();
        series.push(r);
        let s = series.snapshot();
        let gone = rows(Some(&s), setup(), NOW);
        assert_eq!(text_of(&gone[4]), "no data");
        assert_eq!(gone[4].runs[0].tone, Tone::Muted);
    }

    #[test]
    fn no_conf_is_one_muted_row() {
        let r = rows(None, VpnSetup::default(), NOW);
        assert_eq!(labels(&r), ["VPN"]);
        assert_eq!(r[0].runs.len(), 1);
        assert_eq!(r[0].runs[0].text, "No VPN set up");
        assert_eq!(r[0].runs[0].tone, Tone::Muted);
        assert_eq!(r[0].runs[0].face, Face::Label);
    }

    #[test]
    fn no_wall_clock_is_the_system_clock_not_1970() {
        // With the epoch at 0 a handshake looked "0 s ago" and no reading stale.
        assert!(epoch(None) > 1_600_000_000);
        assert_eq!(epoch(Some(UNIX_EPOCH + Duration::from_secs(NOW))), NOW);
    }

    #[test]
    fn rows_leave_out_in_drop_order() {
        let s = snap(NOW - 30, false);
        let m = sizes_for(CELL_HEIGHTS[1]);
        let h = 2.0 * m.pad_y + 2.0 * min_row(&m);
        let (kept, _) = fit(rows(Some(&s), setup(), NOW), h, 1, &m);
        assert_eq!(labels(&kept), ["VPN", "Handshake"]);
        let (kept, _) = fit(rows(Some(&s), setup(), NOW), 0.0, 1, &m);
        assert_eq!(labels(&kept), ["VPN"]);
    }

    #[test]
    fn no_text_overlaps_another() {
        let s = snap(NOW - 30, false);
        let d = data(&s, setup());
        for size in SIZES {
            for h in CELL_HEIGHTS {
                let out = shapes(&Vpn, rect_of(*size, h), *size, &d, Instant::now());
                let b = text_boxes(&out);
                for (i, a) in b.iter().enumerate() {
                    for c in &b[i + 1..] {
                        assert!(!a.1.shrink(0.5).intersects(c.1.shrink(0.5)), "{} / {}", a.0, c.0);
                    }
                }
            }
        }
    }
}
