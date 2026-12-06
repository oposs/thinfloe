//! The Network tab's WireGuard band as a state machine: the switch, the
//! editor for `wg0.conf` and the rows of the tunnel's state. Like the Time
//! band it works outside an Apply; a click becomes a `WgRequest` the menu
//! runs as a job (`jobs::wg_save`, `jobs::wg_switch`), and the result comes
//! back through `saved` and `switched`. Drawing is in network_ui.rs.

use crate::config::WireguardCfg;
use crate::jobs::WgFail;
use crate::probe::{self, VpnSetup};
use crate::status::connection::Tone;
use crate::wgconf::{self, Conf};

/// What the band reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WgEvent {
    /// The switch.
    Switch(bool),
    /// *Add* or *Edit*.
    OpenEdit,
    /// The editor's text as typed.
    EditText(String),
    Save,
    CancelEdit,
}

/// What the menu is asked to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WgRequest {
    /// Check, keep and, when `apply`, install `text`. `store_enabled`: the
    /// switch as shown, stored with the first write.
    Save {
        text: String,
        store_enabled: Option<bool>,
        apply: bool,
    },
    Switch(bool),
}

/// The editor of `wg0.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Editor {
    pub text: String,
    pub error: Option<String>,
    /// A save runs.
    pub busy: bool,
}

#[derive(Debug, Default)]
pub struct WgBand {
    /// `wg0.conf` as saved; `None`: there is none.
    conf_text: Option<String>,
    /// The saved text parsed; `None` when it does not parse.
    conf: Option<Conf>,
    /// The switch on screen: the saved one, or the one a running write sets.
    cfg: WireguardCfg,
    /// The switch before a running switch write; a failed save goes back.
    before: Option<WireguardCfg>,
    /// What a running save stores for the switch.
    storing: Option<bool>,
    editor: Option<Editor>,
    error: Option<String>,
    busy: bool,
}

impl WgBand {
    /// The saved `wg0.conf` and the `[wireguard]` table, read at start.
    pub fn set_loaded(&mut self, conf: Option<String>, cfg: WireguardCfg) {
        self.conf = conf.as_deref().and_then(|t| wgconf::parse(t).ok());
        self.conf_text = conf;
        self.cfg = cfg;
    }

    pub fn has_conf(&self) -> bool {
        self.conf_text.is_some()
    }

    /// Whether the tunnel is switched on: the switch, else the file.
    pub fn enabled(&self) -> bool {
        self.cfg.effective(self.has_conf())
    }

    pub fn setup(&self) -> VpnSetup {
        VpnSetup {
            conf: self.has_conf(),
            enabled: self.enabled(),
        }
    }

    pub fn conf(&self) -> Option<&Conf> {
        self.conf.as_ref()
    }

    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    /// The reason the last save or switch failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// A save or a switch runs.
    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn event(&mut self, e: WgEvent) -> Option<WgRequest> {
        if self.busy {
            return None;
        }
        match e {
            WgEvent::Switch(on) => {
                if !self.has_conf() {
                    return None;
                }
                self.before = Some(self.cfg.clone());
                self.cfg.enabled = Some(on);
                self.error = None;
                self.busy = true;
                Some(WgRequest::Switch(on))
            }
            WgEvent::OpenEdit => {
                self.error = None;
                self.editor = Some(Editor {
                    text: self.conf_text.as_deref().map(wgconf::mask).unwrap_or_default(),
                    ..Editor::default()
                });
                None
            }
            WgEvent::EditText(text) => {
                if let Some(e) = self.editor.as_mut() {
                    e.text = text;
                    e.error = None;
                }
                None
            }
            WgEvent::CancelEdit => {
                self.editor = None;
                None
            }
            WgEvent::Save => self.save(),
        }
    }

    fn save(&mut self) -> Option<WgRequest> {
        let editor = self.editor.as_mut()?;
        let text = match wgconf::unmask(&editor.text, self.conf_text.as_deref()) {
            Ok(t) => t,
            Err(e) => {
                editor.error = Some(e);
                return None;
            }
        };
        if let Err(e) = wgconf::parse(&text) {
            editor.error = Some(e);
            return None;
        }
        editor.error = None;
        editor.busy = true;
        self.busy = true;
        self.error = None;
        let apply = self.enabled();
        self.storing = self.cfg.enabled.is_none().then_some(apply);
        Some(WgRequest::Save {
            text,
            store_enabled: self.storing,
            apply,
        })
    }

    /// The editor's save ended. A refused or unwritten text stays in the
    /// editor with the reason; one that was written but not installed closes
    /// it and shows the reason.
    pub fn saved(&mut self, text: &str, r: Result<(), WgFail>) {
        self.busy = false;
        let storing = self.storing.take();
        let failed = |reason: String, this: &mut WgBand| {
            if let Some(e) = this.editor.as_mut() {
                e.busy = false;
                e.error = Some(reason);
            }
        };
        match r {
            Err(WgFail::Refused(reason) | WgFail::NotSaved(reason)) => failed(reason, self),
            Ok(()) | Err(WgFail::NotApplied(_)) => {
                self.conf_text = Some(text.to_string());
                self.conf = wgconf::parse(text).ok();
                if storing.is_some() {
                    self.cfg.enabled = storing;
                }
                self.editor = None;
                self.error = match r {
                    Err(WgFail::NotApplied(reason)) => Some(reason),
                    _ => None,
                };
            }
        }
    }

    /// The switch's write and apply ended. A switch that was not written
    /// goes back; one that was written but not applied stays, with the reason.
    pub fn switched(&mut self, on: bool, r: Result<(), WgFail>) {
        self.busy = false;
        let before = self.before.take();
        match r {
            Ok(()) => {
                self.cfg.enabled = Some(on);
                self.error = None;
            }
            Err(WgFail::NotApplied(reason)) => {
                self.cfg.enabled = Some(on);
                self.error = Some(reason);
            }
            Err(WgFail::Refused(reason) | WgFail::NotSaved(reason)) => {
                if let Some(before) = before {
                    self.cfg = before;
                }
                self.error = Some(reason);
            }
        }
    }

    /// The labelled facts of the band. A reading older than the probe's
    /// stale limit gives the state and what the file says, no more.
    pub fn rows(&self, snap: Option<&probe::Snapshot>, now_epoch: u64) -> Vec<(&'static str, String, Tone)> {
        let tunnel = probe::tunnel(snap, self.setup(), now_epoch);
        let mut rows = vec![("State", tunnel.word(), tunnel.tone())];
        let first_peer = self.conf.as_ref().and_then(|c| c.peers.first());
        if let Some(conf) = &self.conf {
            rows.push(("Address", conf.address.join(", "), Tone::Normal));
        }
        let reading = snap
            .and_then(|s| s.reading.as_ref())
            .filter(|r| self.has_conf() && r.wg.is_some() && now_epoch.saturating_sub(r.time) <= probe::STALE_S);
        let written = first_peer.and_then(|p| p.endpoint.clone());
        if let Some(written) = written {
            // The resolved address, when the probe saw another.
            let seen = reading
                .and_then(|r| {
                    let key = first_peer.map(|p| p.public_key.as_str());
                    r.peers.iter().find(|p| Some(p.public_key.as_str()) == key)
                })
                .and_then(|p| p.endpoint.clone())
                .filter(|seen| *seen != written);
            let text = match seen {
                Some(seen) => format!("{written} ({seen})"),
                None => written,
            };
            rows.push(("Endpoint", text, Tone::Normal));
        }
        let Some(r) = reading else { return rows };
        let newest = r.peers.iter().map(|p| p.handshake).max().unwrap_or(0);
        let handshake = if newest == 0 {
            "never".to_string()
        } else {
            probe::age_text(now_epoch.saturating_sub(newest))
        };
        rows.push(("Handshake", handshake, Tone::Normal));
        let (rx, tx) = r.peers.iter().fold((0u64, 0u64), |(rx, tx), p| {
            (rx.saturating_add(p.rx), tx.saturating_add(p.tx))
        });
        rows.push((
            "Traffic",
            format!("↓ {} ↑ {}", crate::netstat::bytes(rx), crate::netstat::bytes(tx)),
            Tone::Normal,
        ));
        let targets = snap.map_or(&[][..], |s| &s.targets[..]);
        for (kind, name) in [
            (probe::TargetKind::VpnDns, "Inside"),
            (probe::TargetKind::VpnEndpoint, "Outside"),
        ] {
            if let Some(t) = targets.iter().find(|t| t.kind == kind) {
                let (text, tone) = probe::ping_text(t);
                rows.push((name, text, tone));
            }
        }
        if let Some(wg) = &r.wg {
            const NAMES: [&str; 4] = ["rx errors", "tx errors", "rx dropped", "tx dropped"];
            let errors: Vec<String> = wg
                .errors
                .iter()
                .zip(NAMES)
                .filter(|(n, _)| **n > 0)
                .map(|(n, name)| format!("{name} {n}"))
                .collect();
            if !errors.is_empty() {
                rows.push(("Errors", errors.join(", "), Tone::Warn));
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{PeerLine, Reading, Series, WgLine, WgLink};

    const K1: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const K2: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const K3: &str = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=";

    fn conf() -> String {
        format!(
            "[Interface]\nPrivateKey = {K1}\nAddress = 10.8.0.2/24, fd00::2/64\n\n\
             [Peer]\nPublicKey = {K2}\nPresharedKey = {K3}\nEndpoint = vpn.example:51820\n\
             AllowedIPs = 0.0.0.0/0\n"
        )
    }

    fn band(has_conf: bool, enabled: Option<bool>) -> WgBand {
        let mut b = WgBand::default();
        b.set_loaded(has_conf.then(conf), WireguardCfg { enabled });
        b
    }

    fn typed(b: &mut WgBand, text: &str) {
        assert_eq!(b.event(WgEvent::EditText(text.to_string())), None);
    }

    #[test]
    fn add_opens_an_empty_editor_and_saves_parsed_text() {
        let mut b = band(false, Some(false));
        assert_eq!(b.event(WgEvent::OpenEdit), None);
        assert_eq!(b.editor().map(|e| e.text.as_str()), Some(""));
        typed(&mut b, &conf());
        assert_eq!(
            b.event(WgEvent::Save),
            Some(WgRequest::Save {
                text: conf(),
                store_enabled: None,
                apply: false,
            })
        );
        assert!(b.editor().is_some_and(|e| e.busy));
        assert!(b.busy());
        b.saved(&conf(), Ok(()));
        assert!(b.editor().is_none());
        assert!(!b.busy());
        assert!(b.has_conf());
        assert_eq!(
            b.conf().map(|c| c.address.clone()),
            Some(vec!["10.8.0.2/24".into(), "fd00::2/64".into()])
        );
    }

    #[test]
    fn edit_shows_masked_keys() {
        let mut b = band(true, Some(true));
        b.event(WgEvent::OpenEdit);
        let text = &b.editor().unwrap().text;
        assert!(!text.contains(K1) && !text.contains(K3));
        assert!(text.contains(crate::wgconf::MASK));
        assert!(text.contains(K2), "the public key stays");
        // Saved as it stands: the saved keys come back.
        let Some(WgRequest::Save { text: saved, apply, .. }) = b.event(WgEvent::Save) else {
            panic!("no save");
        };
        assert_eq!(saved, conf());
        assert!(apply);
    }

    #[test]
    fn a_bad_conf_stays_in_the_editor() {
        let mut b = band(false, None);
        b.event(WgEvent::OpenEdit);
        typed(&mut b, "[Interface]\nAddress = 1.2.3.4/32\n");
        assert_eq!(b.event(WgEvent::Save), None);
        let e = b.editor().unwrap();
        assert_eq!(e.error.as_deref(), Some("[Interface] has no PrivateKey"));
        assert!(!e.busy);
        assert!(!b.busy());
        // Typing again clears the complaint.
        typed(&mut b, "x");
        assert_eq!(b.editor().unwrap().error, None);
    }

    #[test]
    fn the_first_save_stores_what_was_shown() {
        let store = |has_conf: bool, enabled: Option<bool>| {
            let mut b = band(has_conf, enabled);
            b.event(WgEvent::OpenEdit);
            if !has_conf {
                typed(&mut b, &conf());
            }
            match b.event(WgEvent::Save) {
                Some(WgRequest::Save {
                    store_enabled, apply, ..
                }) => (store_enabled, apply),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(store(false, None), (Some(false), false));
        assert_eq!(store(true, None), (Some(true), true));
        assert_eq!(store(true, Some(false)), (None, false));
        assert_eq!(store(true, Some(true)), (None, true));
    }

    #[test]
    fn a_refused_save_keeps_the_editor() {
        let mut b = band(false, Some(false));
        b.event(WgEvent::OpenEdit);
        typed(&mut b, &conf());
        b.event(WgEvent::Save);
        b.saved(&conf(), Err(WgFail::Refused("Endpoint is not a host:port".into())));
        let e = b.editor().unwrap();
        assert_eq!(e.error.as_deref(), Some("Endpoint is not a host:port"));
        assert!(!e.busy);
        assert!(!b.has_conf());
        assert!(!b.busy());
        // Not saved is the same.
        b.event(WgEvent::Save);
        b.saved(&conf(), Err(WgFail::NotSaved("disk full".into())));
        assert_eq!(b.editor().unwrap().error.as_deref(), Some("disk full"));
        assert!(!b.has_conf());
        // Cancel leaves.
        b.event(WgEvent::CancelEdit);
        assert!(b.editor().is_none());
    }

    #[test]
    fn not_applied_closes_the_editor_and_shows_the_reason() {
        let mut b = band(false, None);
        b.event(WgEvent::OpenEdit);
        typed(&mut b, &conf());
        b.event(WgEvent::Save);
        b.saved(&conf(), Err(WgFail::NotApplied("wg-quick failed".into())));
        assert!(b.editor().is_none());
        assert!(b.has_conf());
        assert_eq!(b.error(), Some("wg-quick failed"));
        // What was shown is now stored.
        assert!(!b.enabled());
        assert_eq!(
            b.setup(),
            VpnSetup {
                conf: true,
                enabled: false
            }
        );
    }

    #[test]
    fn the_switch_is_disabled_without_conf() {
        let mut b = band(false, None);
        assert_eq!(b.event(WgEvent::Switch(true)), None);
        assert!(!b.enabled());
        let mut b = band(true, Some(false));
        assert_eq!(b.event(WgEvent::Switch(true)), Some(WgRequest::Switch(true)));
        assert!(b.enabled(), "on screen at once");
        assert!(b.busy());
    }

    #[test]
    fn a_failed_switch_save_reverts_an_unapplied_one_stays() {
        let mut b = band(true, Some(false));
        b.event(WgEvent::Switch(true));
        b.switched(true, Err(WgFail::NotSaved("disk full".into())));
        assert!(!b.enabled());
        assert_eq!(b.error(), Some("disk full"));
        assert!(!b.busy());
        b.event(WgEvent::Switch(true));
        assert_eq!(b.error(), None);
        b.switched(true, Err(WgFail::NotApplied("wg-quick failed".into())));
        assert!(b.enabled());
        assert_eq!(b.error(), Some("wg-quick failed"));
        b.event(WgEvent::Switch(false));
        b.switched(false, Ok(()));
        assert!(!b.enabled());
        assert_eq!(b.error(), None);
        assert!(!b.busy());
    }

    fn snapshot(time: u64, handshake: u64, endpoint: &str, errors: [u64; 4]) -> probe::Snapshot {
        let mut s = Series::default();
        s.push(Reading {
            time,
            wg: Some(WgLine {
                link: WgLink::Up,
                fwmark: None,
                errors,
            }),
            peers: vec![PeerLine {
                public_key: K2.into(),
                endpoint: Some(endpoint.into()),
                handshake,
                rx: 2048,
                tx: 1024,
            }],
            pings: Vec::new(),
        });
        s.snapshot()
    }

    fn row<'a>(rows: &'a [(&'static str, String, Tone)], label: &str) -> Option<&'a str> {
        rows.iter().find(|r| r.0 == label).map(|r| r.1.as_str())
    }

    #[test]
    fn rows_from_a_reading() {
        let b = band(true, Some(true));
        let snap = snapshot(1000, 950, "203.0.113.7:51820", [0, 0, 0, 0]);
        let rows = b.rows(Some(&snap), 1000);
        assert_eq!(row(&rows, "State"), Some("connected"));
        assert_eq!(row(&rows, "Address"), Some("10.8.0.2/24, fd00::2/64"));
        assert_eq!(row(&rows, "Endpoint"), Some("vpn.example:51820 (203.0.113.7:51820)"));
        assert_eq!(row(&rows, "Handshake"), Some("50 s ago"));
        assert_eq!(row(&rows, "Traffic"), Some("↓ 2.05 kB ↑ 1.02 kB"));
        assert_eq!(row(&rows, "Errors"), None, "only when a counter is above 0");
        // The endpoint as written stands alone when the probe agrees.
        let same = snapshot(1000, 950, "vpn.example:51820", [0, 0, 0, 0]);
        assert_eq!(row(&b.rows(Some(&same), 1000), "Endpoint"), Some("vpn.example:51820"));
        // Another peer's address is never shown as this endpoint's.
        let mut other = snapshot(1000, 950, "198.51.100.9:51820", [0, 0, 0, 0]);
        other.reading.as_mut().unwrap().peers[0].public_key = "SOMEONEELSE".into();
        assert_eq!(row(&b.rows(Some(&other), 1000), "Endpoint"), Some("vpn.example:51820"));
        // Errors: the non-zero counters only.
        let bad = snapshot(1000, 0, "203.0.113.7:51820", [3, 0, 0, 1]);
        let rows = b.rows(Some(&bad), 1000);
        assert_eq!(row(&rows, "Errors"), Some("rx errors 3, tx dropped 1"));
        assert_eq!(row(&rows, "Handshake"), Some("never"));
        // No fresh reading: the state, the address and the endpoint as written.
        let rows = b.rows(Some(&snap), 1100);
        let labels: Vec<_> = rows.iter().map(|r| r.0).collect();
        assert_eq!(labels, ["State", "Address", "Endpoint"]);
        assert_eq!(row(&rows, "State"), Some("no data"));
        // No conf: one row.
        let none = band(false, None);
        assert_eq!(
            none.rows(None, 1000),
            vec![("State", "No VPN set up".to_string(), Tone::Muted)]
        );
    }

    #[test]
    fn rows_with_pings() {
        let b = band(true, Some(true));
        let mut s = Series::default();
        let ping = |target: &str, rtt, sent, answered, ever| probe::PingLine {
            target: target.into(),
            address: "192.0.2.5".into(),
            rtt_us: rtt,
            sent,
            answered,
            answered_ever: ever,
        };
        s.push(Reading {
            time: 1000,
            wg: Some(WgLine {
                link: WgLink::Up,
                fwmark: None,
                errors: [0; 4],
            }),
            peers: vec![],
            pings: vec![
                ping("vpn-dns", Some(4200), 3, 3, true),
                ping("vpn-endpoint", None, 11, 0, false),
            ],
        });
        let snap = s.snapshot();
        let rows = b.rows(Some(&snap), 1000);
        assert_eq!(row(&rows, "Inside"), Some("4.2 ms"));
        assert_eq!(row(&rows, "Outside"), Some("no answer"));
        let tone = |l: &str| rows.iter().find(|r| r.0 == l).map(|r| r.2);
        assert_eq!(tone("Outside"), Some(Tone::Muted));
        // The targets vanish: muted, no live time.
        s.push(Reading {
            time: 1001,
            wg: snap.reading.as_ref().unwrap().wg.clone(),
            peers: vec![],
            pings: vec![],
        });
        let gone = s.snapshot();
        let rows = b.rows(Some(&gone), 1001);
        assert_eq!(row(&rows, "Inside"), Some("no data"));
        // None without a ping target.
        let none = snapshot(1000, 950, "203.0.113.7:51820", [0; 4]);
        let rows = b.rows(Some(&none), 1000);
        assert_eq!((row(&rows, "Inside"), row(&rows, "Outside")), (None, None));
    }

    #[test]
    fn events_are_ignored_while_busy() {
        let mut b = band(true, Some(true));
        assert_eq!(b.event(WgEvent::Switch(false)), Some(WgRequest::Switch(false)));
        assert_eq!(b.event(WgEvent::Switch(true)), None);
        assert_eq!(b.event(WgEvent::OpenEdit), None);
        assert!(b.editor().is_none());
        b.switched(false, Ok(()));
        // Likewise during a save.
        b.event(WgEvent::OpenEdit);
        assert!(matches!(b.event(WgEvent::Save), Some(WgRequest::Save { .. })));
        assert_eq!(b.event(WgEvent::Save), None);
        assert_eq!(b.event(WgEvent::CancelEdit), None);
        assert!(b.editor().is_some());
        typed(&mut b, "other");
        assert_ne!(b.editor().unwrap().text, "other");
        assert_eq!(b.event(WgEvent::Switch(true)), None);
    }
}
