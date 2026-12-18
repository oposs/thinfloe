//! The Network tab as a state machine: the files as read, the interfaces
//! and the networks in range as the tool reports them, and the draft the
//! person builds until Apply. No drawing here; the caller runs the
//! `NetRequest`s through `jobs` and feeds the results back, as for the
//! Upgrade screen.
//!
//! Changes collect until Apply (plan call 5). A file written by hand has no
//! draft part: it is shown, and can only be taken over. While an Apply
//! runs, every edit is ignored.

use std::time::{Duration, Instant};

use crate::jobs::ApplyFailed;
use crate::netdetail::Details;
use crate::netfiles::{self, Change, FileState, Net, WifiFile, Wired, WiredFile};
use crate::nettab::{self, Iface, InRange};
use crate::publicip::{self, PublicIpPrefs};

/// The status poll while the tab is open.
pub const POLL: Duration = Duration::from_secs(2);

/// What is on screen of the network state, for `NetTab::poll`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetView {
    /// Neither the Network tab nor the This machine tab.
    Hidden,
    /// The Network tab: the files and the status.
    Tab,
    /// The This machine tab: the status only.
    Facts,
}

/// The bands of the Network tab that change a file; a change names the
/// one it came from, so its error shows under that band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetBand {
    Wired,
    Wifi,
    Dns,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetEvent {
    /// The wired select: `true` is a fixed address.
    WiredMode(bool),
    WiredText {
        address: String,
        gateway: String,
    },
    /// The DNS servers field, for wired and WiFi in every wired mode.
    DnsText(String),
    /// Forget the saved network of this name.
    Forget(String),
    OpenAdd,
    CloseAdd,
    Rescan,
    /// A network in range was clicked in the add dialog.
    PickNetwork(String),
    AddText {
        ssid: String,
        password: String,
        hidden: bool,
    },
    Add,
    /// The Apply of one band: the typed Wired fields, the DNS servers, or
    /// the WiFi adapter.
    Apply(NetBand),
    ConfirmApply,
    CancelApply,
    /// *Let the menu manage it*: `"wifi"` or `"wired"`.
    TakeOver(&'static str),
    /// The public IP switch; saved at once.
    PublicIp(bool),
    /// The Time band; saved at once.
    Time(crate::timeband::TimeEvent),
    /// The FloeDrop band; saved at once.
    Share(crate::share_state::ShareEvent),
    /// The WireGuard band; works outside an Apply, like the Time band.
    Wireguard(crate::wgband::WgEvent),
    /// The lookup address field as typed. `commit`: it lost focus or took
    /// Enter, and the address is saved unless it is refused. The text
    /// rides along so a change and a commit of the same frame are one
    /// event.
    PublicIpUrl {
        text: String,
        commit: bool,
    },
    /// Escape in the lookup address field: the typed address goes, the
    /// saved one is shown again, nothing is saved.
    PublicIpUrlCancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetRequest {
    Load,
    Status,
    Scan,
    Apply(Change),
    TakeOver(&'static str),
    /// Write the public IP switch and lookup address.
    SavePublicIp(PublicIpPrefs),
    /// Write `[time]` and install it.
    SaveTime(crate::config::TimeCfg),
    /// Write `[share]`; the FloeDrop daemon follows it.
    SaveShare(crate::config::ShareCfg),
    /// Save the VPN configuration, or switch the tunnel.
    Wireguard(crate::wgband::WgRequest),
}

/// The wired part as the form shows it: the select and the two texts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WiredForm {
    pub fixed: bool,
    pub address: String,
    pub gateway: String,
}

impl WiredForm {
    fn of(w: &Wired) -> WiredForm {
        match w {
            Wired::Dhcp { .. } => WiredForm::default(),
            Wired::Static {
                address,
                prefix,
                gateway,
                ..
            } => WiredForm {
                fixed: true,
                address: format!("{address}/{prefix}"),
                gateway: gateway.map(|g| g.to_string()).unwrap_or_default(),
            },
        }
    }

    /// Two forms ask for the same: DHCP ignores the texts.
    fn same(&self, other: &WiredForm) -> bool {
        self.fixed == other.fixed && (!self.fixed || self == other)
    }

    /// The setting with the DNS servers field `dns`. On netboot DHCP keeps
    /// the servers it gives: the tab has no DNS row there, and
    /// generated/ethernet.yaml is not installed.
    fn wired(&self, dns: &str, netboot: bool) -> Result<Wired, String> {
        if self.fixed {
            nettab::parse_wired_form(&self.address, &self.gateway, dns)
        } else if netboot {
            Ok(Wired::dhcp())
        } else {
            nettab::parse_dns(dns).map(|dns| Wired::Dhcp { dns })
        }
    }
}

/// The DNS servers as the field shows them.
fn dns_text(w: &Wired) -> String {
    w.dns().iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")
}

/// The add dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddView {
    /// The networks in range, strongest first.
    pub in_range: Vec<InRange>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub ssid: String,
    pub password: String,
    pub hidden: bool,
    /// The name was picked from the scan: `Some(secured)`.
    pub picked: Option<bool>,
    /// The name field was typed in; it stays on screen, even emptied,
    /// until a row is picked or Hidden is unticked.
    pub typing: bool,
    pub error: Option<String>,
}

impl AddView {
    /// A picked open network: no password is asked for.
    pub fn open_network(&self) -> bool {
        self.picked == Some(false)
    }

    /// The picked network stands on screen as a chosen row: the list is
    /// drawn (no scan runs) and still holds the name.
    pub fn picked_row_shown(&self) -> bool {
        !self.scanning && self.picked.is_some() && self.in_range.iter().any(|n| n.ssid == self.ssid)
    }

    /// The name field is on screen: for a hidden network, and for any set
    /// name no chosen row shows. Add acts on `ssid`, so with this the
    /// dialog always shows the name Add saves.
    pub fn name_field_shown(&self) -> bool {
        self.hidden || self.typing || (!self.ssid.is_empty() && !self.picked_row_shown())
    }
}

#[derive(Debug)]
pub struct NetTab {
    netboot: bool,
    wifi: Option<WifiFile>,
    wired: Option<WiredFile>,
    devices: Vec<String>,
    ifaces: Vec<Iface>,
    /// The MAC, gateway, chip and DNS read with the last listed `ifaces`.
    details: Details,
    /// A status call has answered once, with a list or an error.
    status_known: bool,
    status_error: Option<String>,
    /// `None`: unchanged.
    draft_wired: Option<WiredForm>,
    draft_dns: Option<String>,
    add: Option<AddView>,
    /// A change held back until the person confirms it (a remote session runs).
    confirm: Option<(NetBand, Change)>,
    error: Option<(NetBand, String)>,
    load_due: bool,
    loading: bool,
    status_busy: bool,
    status_at: Option<Instant>,
    scan_busy: bool,
    /// The band whose change runs.
    applying: Option<NetBand>,
    pgid: Option<i32>,
    /// The file a take-over runs for: `"wifi"` or `"wired"`.
    taking_over: Option<&'static str>,
    /// The public IP settings on screen: the last saved ones, or the ones
    /// a running or queued save writes.
    public_ip: PublicIpPrefs,
    /// The public IP settings `config.toml` holds; a failed save goes back
    /// to them.
    public_ip_stored: PublicIpPrefs,
    /// The lookup address field as typed.
    public_ip_url_text: String,
    /// The reason the last public IP save failed, while `error` shows it.
    public_ip_error: Option<String>,
    /// The Time band.
    time: crate::timeband::TimeBand,
    /// The FloeDrop band.
    share: crate::share_state::ShareBand,
    /// The WireGuard band.
    wireguard: crate::wgband::WgBand,
}

impl NetTab {
    pub fn new(netboot: bool) -> NetTab {
        NetTab {
            netboot,
            wifi: None,
            wired: None,
            devices: Vec::new(),
            ifaces: Vec::new(),
            details: Details::default(),
            status_known: false,
            status_error: None,
            draft_wired: None,
            draft_dns: None,
            add: None,
            confirm: None,
            error: None,
            load_due: true,
            loading: false,
            status_busy: false,
            status_at: None,
            scan_busy: false,
            applying: None,
            pgid: None,
            taking_over: None,
            public_ip: PublicIpPrefs::default(),
            public_ip_stored: PublicIpPrefs::default(),
            public_ip_url_text: String::new(),
            public_ip_error: None,
            time: crate::timeband::TimeBand::default(),
            share: crate::share_state::ShareBand::default(),
            wireguard: crate::wgband::WgBand::default(),
        }
    }

    pub fn wireguard(&self) -> &crate::wgband::WgBand {
        &self.wireguard
    }

    pub fn wireguard_mut(&mut self) -> &mut crate::wgband::WgBand {
        &mut self.wireguard
    }

    pub fn share(&self) -> &crate::share_state::ShareBand {
        &self.share
    }

    pub fn share_mut(&mut self) -> &mut crate::share_state::ShareBand {
        &mut self.share
    }

    pub fn time(&self) -> &crate::timeband::TimeBand {
        &self.time
    }

    pub fn time_mut(&mut self) -> &mut crate::timeband::TimeBand {
        &mut self.time
    }

    /// The public IP settings as `config.toml` holds them.
    pub fn set_public_ip(&mut self, prefs: PublicIpPrefs) {
        self.public_ip_url_text = prefs.url.clone();
        self.public_ip_stored = prefs.clone();
        self.public_ip = prefs;
    }

    pub fn public_ip(&self) -> &PublicIpPrefs {
        &self.public_ip
    }

    pub fn public_ip_url_text(&self) -> &str {
        &self.public_ip_url_text
    }

    /// The typed lookup address is one the menu does not use; it is not
    /// saved.
    pub fn public_ip_url_refused(&self) -> bool {
        !self.public_ip_url_text.is_empty() && !publicip::url_ok(&self.public_ip_url_text)
    }

    /// The save of `prefs` ended. A failure shows where the Apply errors
    /// do, and the switch and the address go back to what `config.toml`
    /// holds, so the screen never shows a setting that is not in effect.
    pub fn public_ip_saved(&mut self, prefs: &PublicIpPrefs, r: Result<(), String>) {
        match r {
            Ok(()) => {
                self.public_ip_stored = prefs.clone();
                if self.public_ip_error.is_some()
                    && self.error.as_ref().map(|(_, e)| e) == self.public_ip_error.as_ref()
                {
                    self.error = None;
                }
                self.public_ip_error = None;
            }
            Err(e) => {
                self.public_ip = self.public_ip_stored.clone();
                // An address typed after the failed commit is the person's
                // next try, not yet committed: it stays in the field.
                if self.public_ip_url_text == prefs.url {
                    self.public_ip_url_text = self.public_ip_stored.url.clone();
                }
                // No band of its own: the line shows under the Wired band.
                self.error = Some((NetBand::Wired, e.clone()));
                self.public_ip_error = Some(e);
            }
        }
    }

    /// The public IP band: it has nothing to do with the network files, so
    /// it works before they are read and while an Apply or take-over runs.
    fn public_ip_event(&mut self, e: NetEvent) -> Option<NetRequest> {
        match e {
            NetEvent::PublicIp(on) => {
                self.public_ip.on = on;
                Some(NetRequest::SavePublicIp(self.public_ip.clone()))
            }
            NetEvent::PublicIpUrlCancel => {
                self.public_ip_url_text = self.public_ip.url.clone();
                None
            }
            NetEvent::PublicIpUrl { text, commit } => {
                self.public_ip_url_text = text;
                if !commit || self.public_ip_url_refused() || self.public_ip_url_text == self.public_ip.url {
                    return None;
                }
                self.public_ip.url = self.public_ip_url_text.clone();
                Some(NetRequest::SavePublicIp(self.public_ip.clone()))
            }
            _ => None,
        }
    }

    /// The menu may change this WiFi file (read, and not by hand).
    fn wifi_editable(&self) -> bool {
        self.wifi.as_ref().is_some_and(|w| w.state != FileState::Hand)
    }

    fn wired_editable(&self) -> bool {
        self.wired.as_ref().is_some_and(|w| w.state != FileState::Hand)
    }

    fn saved_networks(&self) -> &[Net] {
        self.wifi.as_ref().map_or(&[], |w| w.networks.as_slice())
    }

    fn saved_form(&self) -> WiredForm {
        self.wired.as_ref().map(|w| WiredForm::of(&w.wired)).unwrap_or_default()
    }

    fn wired_changed(&self) -> bool {
        self.draft_wired.as_ref().is_some_and(|d| !d.same(&self.saved_form()))
    }

    fn saved_dns(&self) -> String {
        self.wired.as_ref().map(|w| dns_text(&w.wired)).unwrap_or_default()
    }

    fn dns_changed(&self) -> bool {
        self.draft_dns.as_ref().is_some_and(|d| *d != self.saved_dns())
    }

    /// One click or text change. While an Apply or a take-over runs, and
    /// before the files are read, nothing is changed.
    pub fn event(&mut self, e: NetEvent, remote: bool) -> Option<NetRequest> {
        if matches!(
            e,
            NetEvent::PublicIp(_) | NetEvent::PublicIpUrl { .. } | NetEvent::PublicIpUrlCancel
        ) {
            return self.public_ip_event(e);
        }
        // The Time band, like the public IP band, needs no network file.
        if let NetEvent::Time(t) = e {
            return self.time.event(t).map(NetRequest::SaveTime);
        }
        // So is the FloeDrop band.
        if let NetEvent::Share(s) = e {
            return self.share.event(s).map(NetRequest::SaveShare);
        }
        // And the WireGuard band.
        if let NetEvent::Wireguard(w) = e {
            return self.wireguard.event(w).map(NetRequest::Wireguard);
        }
        if self.applying.is_some() || self.taking_over.is_some() || self.wifi.is_none() || self.wired.is_none() {
            return None;
        }
        match e {
            NetEvent::WiredMode(fixed) => {
                if !self.wired_editable() || (fixed && self.netboot) {
                    return None;
                }
                if fixed {
                    let mut form = self.wired_form();
                    form.fixed = true;
                    self.draft_wired = Some(form);
                    return None;
                }
                self.draft_wired = None;
                if !self.saved_form().fixed {
                    return None;
                }
                // DHCP is one click: it applies at once, with the saved servers.
                let mut form = self.saved_form();
                form.fixed = false;
                let change = form.wired(&self.saved_dns(), self.netboot).map(|w| Change {
                    wifi: None,
                    wired: Some(w),
                });
                self.act(NetBand::Wired, change, remote)
            }
            NetEvent::WiredText { address, gateway } => {
                // Netboot has no address fields to type in.
                if !self.wired_editable() || self.netboot {
                    return None;
                }
                let fixed = self.wired_form().fixed;
                self.draft_wired = Some(WiredForm {
                    fixed,
                    address,
                    gateway,
                });
                None
            }
            NetEvent::DnsText(dns) => {
                // The servers live in [network] (generated/ethernet.yaml); netboot has no row.
                if !self.wired_editable() || self.netboot {
                    return None;
                }
                self.draft_dns = Some(dns);
                None
            }
            NetEvent::Forget(ssid) => {
                if !self.wifi_editable() {
                    return None;
                }
                let mut list = self.networks().to_vec();
                list.retain(|n| n.ssid != ssid);
                if list.len() == self.networks().len() {
                    return None;
                }
                let change = Self::wifi_change(list);
                self.act(NetBand::Wifi, change, remote)
            }
            NetEvent::OpenAdd => {
                if !self.wifi_editable() || self.add.is_some() {
                    return None;
                }
                self.add = Some(AddView {
                    scanning: true,
                    ..AddView::default()
                });
                self.scan()
            }
            NetEvent::CloseAdd => {
                self.add = None;
                None
            }
            NetEvent::Rescan => {
                let view = self.add.as_mut()?;
                if view.scanning {
                    return None;
                }
                view.scanning = true;
                view.scan_error = None;
                self.scan()
            }
            NetEvent::PickNetwork(ssid) => {
                // Ruling 14: a network the menu cannot join is not picked;
                // the form keeps what it had.
                let view = self.add.as_mut()?;
                let found = view.in_range.iter().find(|n| n.ssid == ssid && n.supported)?;
                view.picked = Some(found.secured);
                view.typing = false;
                view.ssid = ssid;
                view.password.clear();
                view.hidden = false;
                view.error = None;
                None
            }
            NetEvent::AddText { ssid, password, hidden } => {
                let view = self.add.as_mut()?;
                // A changed name is no longer the network picked.
                if ssid != view.ssid || hidden {
                    view.picked = None;
                }
                // Unticking Hidden takes the name field off the dialog;
                // the name typed in it goes with it, so Add never acts on
                // a name the dialog does not show.
                let unticked = view.hidden && !hidden;
                // Only the name field changes the name.
                view.typing = !unticked && (view.typing || ssid != view.ssid);
                view.ssid = if unticked { String::new() } else { ssid };
                view.password = password;
                view.hidden = hidden;
                None
            }
            NetEvent::Add => {
                let view = self.add.as_mut()?;
                let net = match add_net(view) {
                    Ok(n) => n,
                    Err(e) => {
                        view.error = Some(e);
                        return None;
                    }
                };
                // Plan call 6: one row per name.
                let mut list = self.networks().to_vec();
                match list.iter_mut().find(|n| n.ssid == net.ssid) {
                    Some(old) => *old = net,
                    None => list.push(net),
                }
                let change = Self::wifi_change(list);
                self.act(NetBand::Wifi, change, remote)
            }
            NetEvent::Apply(band) => {
                if !self.band_dirty(band) {
                    return None;
                }
                let change = self.band_change(band);
                self.act(band, change, remote)
            }
            NetEvent::ConfirmApply => {
                let (band, change) = self.confirm.take()?;
                Some(self.send(band, change))
            }
            NetEvent::CancelApply => {
                self.confirm = None;
                None
            }
            NetEvent::TakeOver(which) => {
                let (state, manageable) = match which {
                    "wifi" => self.wifi.as_ref().map(|w| (w.state, w.manageable))?,
                    "wired" => self.wired.as_ref().map(|w| (w.state, w.manageable))?,
                    _ => return None,
                };
                if state != FileState::Hand || !manageable {
                    return None;
                }
                self.taking_over = Some(which);
                self.error = None;
                Some(NetRequest::TakeOver(which))
            }
            NetEvent::PublicIp(_)
            | NetEvent::PublicIpUrl { .. }
            | NetEvent::PublicIpUrlCancel
            | NetEvent::Time(_)
            | NetEvent::Share(_)
            | NetEvent::Wireguard(_) => None,
        }
    }

    fn scan(&mut self) -> Option<NetRequest> {
        if self.scan_busy {
            return None;
        }
        self.scan_busy = true;
        Some(NetRequest::Scan)
    }

    /// The WiFi list as a change, every network checked.
    fn wifi_change(list: Vec<Net>) -> Result<Change, String> {
        for n in &list {
            // Named, as take-over does, so the person knows which to forget.
            let named = |e: String| format!("{}: {e}", n.ssid);
            netfiles::check_ssid(&n.ssid).map_err(named)?;
            if let Some(p) = &n.password {
                netfiles::check_password(p).map_err(named)?;
            }
        }
        Ok(Change {
            wifi: Some(list),
            wired: None,
        })
    }

    /// The change a band's Apply sends. A band writes the other file from
    /// what is saved, never from the other band's typed text.
    fn band_change(&self, band: NetBand) -> Result<Change, String> {
        match band {
            NetBand::Wifi => Self::wifi_change(self.saved_networks().to_vec()),
            NetBand::Wired => Ok(Change {
                wifi: None,
                wired: Some(self.wired_form().wired(&self.saved_dns(), self.netboot)?),
            }),
            NetBand::Dns => {
                let wired = if self.dns_changed() {
                    self.saved_form().wired(&self.dns_text(), self.netboot)?
                } else if let Some(w) = &self.wired {
                    // Nothing typed, but WiFi has other servers: the saved
                    // wired setting goes out again and carries them to
                    // generated/wifi.yaml.
                    w.wired.clone()
                } else {
                    return Err("The wired settings are not read yet".into());
                };
                Ok(Change {
                    wifi: None,
                    wired: Some(wired),
                })
            }
        }
    }

    /// A checked change of `band`: sent, or held for the confirmation
    /// while a remote session runs, or refused with the reason in `error()`.
    fn act(&mut self, band: NetBand, change: Result<Change, String>, remote: bool) -> Option<NetRequest> {
        self.error = None;
        match change {
            // A refused Add keeps its dialog open with what was typed.
            Err(e) if band == NetBand::Wifi && self.add.is_some() => {
                if let Some(view) = self.add.as_mut() {
                    view.error = Some(e);
                }
                None
            }
            Err(e) => {
                self.error = Some((band, e));
                None
            }
            // The Add dialog stays under the question: Cancel goes back to
            // it with what was typed, Confirm (`send`) closes it.
            Ok(c) if remote => {
                self.confirm = Some((band, c));
                None
            }
            Ok(c) => Some(self.send(band, c)),
        }
    }

    fn send(&mut self, band: NetBand, change: Change) -> NetRequest {
        self.error = None;
        self.applying = Some(band);
        self.add = None;
        NetRequest::Apply(change)
    }

    /// Called on every frame with what shows the tab's state. The files
    /// are read when the tab first opens and after an Apply or a take-over;
    /// the status is asked for every `POLL` while the tab or the This
    /// machine tab, which shows the same facts, is open.
    pub fn poll(&mut self, now: Instant, view: NetView) -> Option<NetRequest> {
        if view == NetView::Hidden {
            return None;
        }
        if view == NetView::Tab && self.load_due && !self.loading {
            self.load_due = false;
            self.loading = true;
            return Some(NetRequest::Load);
        }
        if !self.status_busy && self.status_at.is_none_or(|at| now >= at) {
            self.status_busy = true;
            self.status_at = Some(now + POLL);
            return Some(NetRequest::Status);
        }
        None
    }

    /// The files as read. A part of the draft whose file is now written
    /// by hand is dropped.
    pub fn loaded(&mut self, wifi: WifiFile, wired: WiredFile, devices: Vec<String>) {
        self.loading = false;
        if wifi.state == FileState::Hand {
            self.add = None;
        }
        if wired.state == FileState::Hand {
            self.draft_wired = None;
            self.draft_dns = None;
        }
        self.wifi = Some(wifi);
        self.wired = Some(wired);
        self.devices = devices;
    }

    /// A failed call keeps the last list and the details read with it.
    pub fn status_done(&mut self, r: Result<Vec<Iface>, String>, details: Details) {
        self.status_busy = false;
        self.status_known = true;
        match r {
            Ok(list) => {
                self.ifaces = list;
                self.details = details;
                self.status_error = None;
            }
            Err(e) => self.status_error = Some(e),
        }
    }

    /// The scan ended; shown only while the dialog is open.
    pub fn scan_done(&mut self, r: Result<Vec<InRange>, String>) {
        self.scan_busy = false;
        let Some(view) = self.add.as_mut() else {
            return;
        };
        view.scanning = false;
        match r {
            Ok(mut list) => {
                list.sort_by_key(|n| std::cmp::Reverse(n.signal_dbm));
                // The picked network as the new list has it: its security
                // may have changed, or the menu can no longer join it. A
                // name the list lacks keeps what was known.
                if view.picked.is_some()
                    && let Some(n) = list.iter().find(|n| n.ssid == view.ssid)
                {
                    view.picked = n.supported.then_some(n.secured);
                }
                view.in_range = list;
                view.scan_error = None;
            }
            Err(e) => view.scan_error = Some(e),
        }
    }

    pub fn apply_started(&mut self, pgid: i32) {
        if self.applying.is_some() {
            self.pgid = Some(pgid);
        }
    }

    /// The Apply ended. `true`: the home changed and is to be saved, after
    /// a success or when a failed Apply could not put the home back.
    pub fn apply_done(&mut self, r: Result<(), ApplyFailed>) -> bool {
        let Some(band) = self.applying.take() else {
            return false;
        };
        self.pgid = None;
        match r {
            Ok(()) => {
                // Only the applied band's text is spent.
                match band {
                    NetBand::Wired => self.draft_wired = None,
                    NetBand::Dns => self.draft_dns = None,
                    NetBand::Wifi => {}
                }
                self.load_due = true;
                true
            }
            // The home was put back, or names what could not be: read
            // it again; the draft stays for another try.
            Err(e) => {
                self.error = Some((band, e.reason));
                self.load_due = true;
                e.home_changed
            }
        }
    }

    /// The take-over ended. `true`: the home changed and is to be saved.
    pub fn take_over_done(&mut self, r: Result<(), String>) -> bool {
        let Some(which) = self.taking_over.take() else {
            return false;
        };
        match r {
            Ok(()) => {
                self.load_due = true;
                true
            }
            Err(e) => {
                // It may have failed after the rename: read the files again.
                self.load_due = true;
                let band = if which == "wired" {
                    NetBand::Wired
                } else {
                    NetBand::Wifi
                };
                self.error = Some((band, e));
                false
            }
        }
    }

    /// The band's Apply has something to do.
    pub fn band_dirty(&self, band: NetBand) -> bool {
        match band {
            NetBand::Wired => self.wired_changed() && self.wired_form().fixed,
            NetBand::Dns => self.dns_changed() || self.wifi_dns_out_of_step(),
            NetBand::Wifi => self.adapter_changed(),
        }
    }

    pub fn applying(&self) -> bool {
        self.applying.is_some()
    }

    /// The band whose change runs.
    pub fn applying_band(&self) -> Option<NetBand> {
        self.applying
    }

    pub fn taking_over(&self) -> bool {
        self.taking_over.is_some()
    }

    /// The settings the running take-over is for.
    pub fn taking_over_name(&self) -> &'static str {
        match self.taking_over {
            Some("wired") => "The wired settings",
            _ => "The WiFi settings",
        }
    }

    /// The process group of the running Apply, once known.
    pub fn pgid(&self) -> Option<i32> {
        self.pgid
    }

    /// *Back*: forget what was not applied. `true`: something typed was
    /// dropped. A draft that is being applied is kept.
    pub fn drop_draft(&mut self) -> bool {
        if self.applying.is_some() {
            return false;
        }
        let dropped = self.wired_changed() || self.dns_changed();
        self.draft_wired = None;
        self.draft_dns = None;
        self.add = None;
        self.confirm = None;
        self.error = None;
        // A lookup address typed and not taken goes too; it was never saved.
        self.public_ip_url_text = self.public_ip.url.clone();
        // So do NTP servers typed and not taken.
        self.time.event(crate::timeband::TimeEvent::NtpCancel);
        dropped
    }

    pub fn netboot(&self) -> bool {
        self.netboot
    }

    /// The files as read; `None` until the first load.
    pub fn wifi_file(&self) -> Option<&WifiFile> {
        self.wifi.as_ref()
    }

    pub fn wired_file(&self) -> Option<&WiredFile> {
        self.wired.as_ref()
    }

    /// The machine's WiFi adapters.
    pub fn devices(&self) -> &[String] {
        &self.devices
    }

    pub fn ifaces(&self) -> &[Iface] {
        &self.ifaces
    }

    pub fn details(&self) -> &Details {
        &self.details
    }

    /// The interfaces are known: an empty list means there are none.
    pub fn status_known(&self) -> bool {
        self.status_known
    }

    /// Why the last status call failed.
    pub fn status_error(&self) -> Option<&str> {
        self.status_error.as_deref()
    }

    pub fn confirm_open(&self) -> bool {
        self.confirm.is_some()
    }

    /// Why the last change or take-over did not happen, and the band it
    /// came from.
    pub fn error(&self) -> Option<(NetBand, &str)> {
        self.error.as_ref().map(|(b, e)| (*b, e.as_str()))
    }

    pub fn add_view(&self) -> Option<&AddView> {
        self.add.as_ref()
    }

    /// The saved WiFi networks.
    pub fn networks(&self) -> &[Net] {
        self.saved_networks()
    }

    /// The wired form with the draft's changes.
    pub fn wired_form(&self) -> WiredForm {
        self.draft_wired.clone().unwrap_or_else(|| self.saved_form())
    }

    /// The DNS servers field with the draft's change.
    pub fn dns_text(&self) -> String {
        self.draft_dns.clone().unwrap_or_else(|| self.saved_dns())
    }

    /// The menu's WiFi file names an adapter this machine does not have
    /// (plan call 4): Apply writes the current one.
    pub fn adapter_changed(&self) -> bool {
        self.wifi
            .as_ref()
            .is_some_and(|w| nettab::adapter_changed(w, &self.devices))
    }

    /// The menu's WiFi setting (generated/wifi.yaml), which it can rewrite, carries other DNS
    /// servers than the wired setting gives it (after a take-over, or
    /// servers set before WiFi got them): Apply brings it back in step.
    /// Not on netboot, nor beside a wired setting kept as written (a hand ethernet.yaml) or one the
    /// menu cannot keep (see `netfiles::machine_dns`).
    pub fn wifi_dns_out_of_step(&self) -> bool {
        let (Some(w), Some(e)) = (&self.wifi, &self.wired) else {
            return false;
        };
        w.state == FileState::Menu
            && w.manageable
            && !w.networks.is_empty()
            && netfiles::machine_dns(e, self.netboot).is_some_and(|d| d != w.dns.as_slice())
            // A rewrite that would refuse a saved network fails every
            // time; Apply is not lit for it.
            && netfiles::check_saved(&w.networks).is_ok()
    }
}

/// The network the add dialog describes, checked. A picked open network
/// has no password; a typed name without one is an open network too.
fn add_net(view: &AddView) -> Result<Net, String> {
    netfiles::check_ssid(&view.ssid)?;
    let password = match view.picked {
        Some(false) => None,
        None if view.password.is_empty() => None,
        _ => {
            netfiles::check_password(&view.password)?;
            Some(view.password.clone())
        }
    };
    Ok(Net {
        ssid: view.ssid.clone(),
        hidden: view.hidden,
        password,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, password: Option<&str>) -> Net {
        Net {
            ssid: ssid.to_string(),
            hidden: false,
            password: password.map(String::from),
        }
    }

    fn wifi(state: FileState, device: Option<&str>, networks: Vec<Net>) -> WifiFile {
        WifiFile {
            state,
            device: device.map(String::from),
            networks,
            dns: Vec::new(),
            manageable: true,
            error: None,
        }
    }

    fn wired(state: FileState, w: Wired) -> WiredFile {
        WiredFile {
            state,
            wired: w,
            manageable: true,
            error: None,
        }
    }

    /// A tab on a stick-booted machine with menu-made settings: one saved
    /// network on adapter `wlp1`, wired by DHCP.
    fn tab() -> NetTab {
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        t
    }

    fn fixed(address: &str, gateway: &str) -> NetEvent {
        NetEvent::WiredText {
            address: address.into(),
            gateway: gateway.into(),
        }
    }

    fn add_text(ssid: &str, password: &str, hidden: bool) -> NetEvent {
        NetEvent::AddText {
            ssid: ssid.into(),
            password: password.into(),
            hidden,
        }
    }

    fn in_range(ssid: &str, dbm: i32, secured: bool, supported: bool) -> InRange {
        InRange {
            ssid: ssid.into(),
            signal_dbm: dbm,
            secured,
            supported,
            name_ok: true,
        }
    }

    /// The tab with a fixed address typed in: a draft that applies.
    fn with_fixed_draft() -> NetTab {
        let mut t = tab();
        assert_eq!(t.event(NetEvent::WiredMode(true), false), None);
        assert_eq!(t.event(fixed("192.168.1.10/24", "192.168.1.1"), false), None);
        t
    }

    fn fixed_change() -> Change {
        Change {
            wifi: None,
            wired: Some(nettab::parse_wired_form("192.168.1.10/24", "192.168.1.1", "").unwrap()),
        }
    }

    /// Two saved networks, for the Forget tests.
    fn tab_with_two() -> NetTab {
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(
                FileState::Menu,
                Some("wlp1"),
                vec![net("Home", Some("secret123")), net("Lab", Some("secret12"))],
            ),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        t
    }

    /// A tab whose saved wired setting is a fixed address with the server 9.9.9.9.
    fn tab_saved_fixed(netboot: bool) -> NetTab {
        let mut t = NetTab::new(netboot);
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]),
            wired(
                FileState::Menu,
                nettab::parse_wired_form("192.168.1.10/24", "192.168.1.1", "9.9.9.9").unwrap(),
            ),
            vec!["wlp1".to_string()],
        );
        t
    }

    #[test]
    fn first_poll_loads_then_status_every_two_seconds() {
        let mut t = NetTab::new(false);
        let t0 = Instant::now();
        assert_eq!(t.poll(t0, NetView::Tab), Some(NetRequest::Load));
        assert_eq!(t.poll(t0, NetView::Tab), Some(NetRequest::Status));
        assert_eq!(t.poll(t0, NetView::Tab), None, "a status call is in flight");
        t.status_done(Ok(Vec::new()), Details::default());
        assert_eq!(t.poll(t0 + Duration::from_secs(1), NetView::Tab), None);
        assert_eq!(t.poll(t0 + POLL, NetView::Tab), Some(NetRequest::Status));
        // The answer is late: no second call while one runs.
        assert_eq!(t.poll(t0 + POLL * 3, NetView::Tab), None);
        t.status_done(Err("timeout".into()), Details::default());
        assert_eq!(t.poll(t0 + POLL * 3, NetView::Tab), Some(NetRequest::Status));
        // Loaded once; not again on its own.
        t.loaded(
            wifi(FileState::Missing, None, Vec::new()),
            wired(FileState::Missing, Wired::dhcp()),
            Vec::new(),
        );
        t.status_done(Ok(Vec::new()), Details::default());
        assert_eq!(t.poll(t0 + POLL * 4, NetView::Tab), Some(NetRequest::Status));
    }

    #[test]
    fn no_status_poll_while_closed() {
        let mut t = NetTab::new(false);
        let t0 = Instant::now();
        assert_eq!(t.poll(t0, NetView::Hidden), None, "nothing before the tab opens");
        assert_eq!(t.poll(t0 + POLL * 10, NetView::Hidden), None);
        assert_eq!(t.poll(t0 + POLL * 10, NetView::Tab), Some(NetRequest::Load));
        assert_eq!(t.poll(t0 + POLL * 10, NetView::Tab), Some(NetRequest::Status));
        t.status_done(Ok(Vec::new()), Details::default());
        assert_eq!(t.poll(t0 + POLL * 20, NetView::Hidden), None);
    }

    #[test]
    fn apply_sends_the_change() {
        let mut t = with_fixed_draft();
        assert!(t.band_dirty(NetBand::Wired));
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Wired), false),
            Some(NetRequest::Apply(fixed_change()))
        );
        assert!(t.applying());
        assert_eq!(t.applying_band(), Some(NetBand::Wired));
        // A clean draft sends nothing.
        let mut t = tab();
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
        // Back to what is saved is not a change: DHCP ignores the texts.
        t.event(NetEvent::WiredMode(true), false);
        t.event(fixed("10.0.0.2/8", ""), false);
        assert_eq!(t.event(NetEvent::WiredMode(false), false), None);
        assert!(!t.band_dirty(NetBand::Wired));
    }

    #[test]
    fn forget_applies_at_once() {
        let mut t = tab_with_two();
        assert_eq!(
            t.event(NetEvent::Forget("Home".into()), false),
            Some(NetRequest::Apply(Change {
                wifi: Some(vec![net("Lab", Some("secret12"))]),
                wired: None
            }))
        );
        assert_eq!(t.applying_band(), Some(NetBand::Wifi));
    }

    #[test]
    fn add_applies_at_once_and_closes_the_dialog() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.event(add_text("Office", "longenough", false), false);
        assert_eq!(
            t.event(NetEvent::Add, false),
            Some(NetRequest::Apply(Change {
                wifi: Some(vec![net("Home", Some("secret123")), net("Office", Some("longenough"))]),
                wired: None
            }))
        );
        assert!(t.add_view().is_none());
        assert_eq!(t.applying_band(), Some(NetBand::Wifi));
    }

    /// A refused Add keeps the dialog open, with what was typed and the
    /// reason in it; nothing shows in the band's own error line.
    #[test]
    fn a_refused_add_keeps_its_dialog_and_text() {
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Old", Some("short"))]),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        t.event(NetEvent::OpenAdd, false);
        t.event(add_text("Office", "longenough", false), false);
        assert_eq!(t.event(NetEvent::Add, false), None);
        let view = t.add_view().expect("the dialog stays open");
        assert_eq!((view.ssid.as_str(), view.password.as_str()), ("Office", "longenough"));
        assert!(
            view.error.as_deref().is_some_and(|e| e.starts_with("Old: ")),
            "{:?}",
            view.error
        );
        assert_eq!(t.error(), None);
        assert!(!t.applying());
    }

    #[test]
    fn dhcp_keeps_saved_dns_and_the_dns_draft() {
        let mut t = tab_saved_fixed(false);
        t.event(NetEvent::DnsText("1.1.1.1".into()), false);
        assert_eq!(
            t.event(NetEvent::WiredMode(false), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::Dhcp {
                    dns: vec!["9.9.9.9".parse().unwrap()]
                })
            }))
        );
        assert_eq!(t.dns_text(), "1.1.1.1");
        assert_eq!(t.applying_band(), Some(NetBand::Wired));
    }

    #[test]
    fn fixed_address_waits_for_the_wired_apply() {
        let mut t = tab();
        assert_eq!(t.event(NetEvent::WiredMode(true), false), None);
        assert_eq!(t.event(fixed("192.168.1.10/24", "192.168.1.1"), false), None);
        assert!(t.band_dirty(NetBand::Wired));
        assert!(!t.applying());
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Wired), false),
            Some(NetRequest::Apply(fixed_change()))
        );
    }

    #[test]
    fn remote_cancel_drops_the_pending_change() {
        let mut t = tab_with_two();
        assert_eq!(t.event(NetEvent::Forget("Home".into()), true), None);
        assert!(t.confirm_open());
        assert!(!t.applying());
        assert_eq!(t.event(NetEvent::CancelApply, true), None);
        assert!(!t.confirm_open());
        assert_eq!(t.networks().len(), 2, "Home is still saved");
        t.event(NetEvent::OpenAdd, true);
        t.event(add_text("Office", "longenough", false), true);
        assert_eq!(t.event(NetEvent::Add, true), None);
        assert!(t.confirm_open());
        assert_eq!(t.event(NetEvent::CancelApply, true), None);
        assert_eq!(t.networks().len(), 2);
        // Back in the Add dialog, with what was typed.
        let view = t.add_view().expect("the Add dialog is back");
        assert_eq!((view.ssid.as_str(), view.password.as_str()), ("Office", "longenough"));
        // Confirmed, the Add goes out and its dialog closes.
        assert_eq!(t.event(NetEvent::Add, true), None);
        assert!(matches!(
            t.event(NetEvent::ConfirmApply, true),
            Some(NetRequest::Apply(_))
        ));
        assert!(t.add_view().is_none() && !t.confirm_open());
        // DHCP: the select goes back to the saved fixed address.
        let mut t = tab_saved_fixed(false);
        assert_eq!(t.event(NetEvent::WiredMode(false), true), None);
        assert!(t.confirm_open());
        t.event(NetEvent::CancelApply, true);
        assert!(t.wired_form().fixed);
        // Confirm sends the held change.
        let mut t = tab_with_two();
        t.event(NetEvent::Forget("Home".into()), true);
        assert_eq!(
            t.event(NetEvent::ConfirmApply, true),
            Some(NetRequest::Apply(Change {
                wifi: Some(vec![net("Lab", Some("secret12"))]),
                wired: None
            }))
        );
    }

    #[test]
    fn a_failed_change_names_its_band_and_keeps_the_draft() {
        let mut t = tab();
        t.event(NetEvent::DnsText("1.1.1.1".into()), false);
        assert!(t.event(NetEvent::Apply(NetBand::Dns), false).is_some());
        assert!(!t.apply_done(Err(ApplyFailed {
            reason: "netplan apply failed".into(),
            home_changed: false
        })));
        assert_eq!(t.error(), Some((NetBand::Dns, "netplan apply failed")));
        assert_eq!(t.dns_text(), "1.1.1.1");
    }

    #[test]
    fn adapter_change_has_its_own_apply() {
        let mut t = NetTab::new(false);
        let saved = vec![net("Home", Some("secret123"))];
        t.loaded(
            wifi(FileState::Menu, Some("wlp2s0"), saved.clone()),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp58s0".to_string()],
        );
        assert!(t.band_dirty(NetBand::Wifi));
        assert!(!t.band_dirty(NetBand::Wired) && !t.band_dirty(NetBand::Dns));
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Wifi), false),
            Some(NetRequest::Apply(Change {
                wifi: Some(saved),
                wired: None
            }))
        );
    }

    #[test]
    fn out_of_step_lights_the_dns_apply() {
        let fixed_dns = nettab::parse_wired_form("192.168.1.10/24", "", "1.1.1.1").unwrap();
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]),
            wired(FileState::Menu, fixed_dns.clone()),
            vec!["wlp1".to_string()],
        );
        assert!(t.band_dirty(NetBand::Dns));
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(fixed_dns)
            }))
        );
    }

    #[test]
    fn dns_apply_leaves_the_wired_text_out() {
        let mut t = tab_saved_fixed(false);
        t.event(fixed("10.0.0.2/8", ""), false);
        t.event(NetEvent::DnsText("1.1.1.1".into()), false);
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(nettab::parse_wired_form("192.168.1.10/24", "192.168.1.1", "1.1.1.1").unwrap())
            }))
        );
    }

    #[test]
    fn nothing_acts_while_a_change_runs() {
        let mut t = tab_with_two();
        assert!(t.event(NetEvent::Forget("Home".into()), false).is_some());
        for e in [
            NetEvent::Add,
            NetEvent::Forget("Lab".into()),
            NetEvent::WiredMode(false),
            NetEvent::Apply(NetBand::Wired),
            NetEvent::Apply(NetBand::Dns),
            NetEvent::Apply(NetBand::Wifi),
        ] {
            assert_eq!(t.event(e.clone(), false), None, "{e:?}");
        }
    }

    #[test]
    fn dhcp_takes_dns_servers() {
        let dns = |s: &str| NetEvent::DnsText(s.into());
        let mut t = tab();
        assert_eq!(t.event(dns("9.9.9.9 1.1.1.1"), false), None);
        assert!(!t.wired_form().fixed);
        assert!(t.band_dirty(NetBand::Dns), "the servers alone are a change");
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::Dhcp {
                    dns: vec!["9.9.9.9".parse().unwrap(), "1.1.1.1".parse().unwrap()]
                })
            }))
        );
        // Bad servers: the same message as for a fixed address.
        let mut t = tab();
        t.event(dns("1.1.1.1, nope"), false);
        assert_eq!(t.event(NetEvent::Apply(NetBand::Dns), false), None);
        assert_eq!(
            t.error(),
            Some((NetBand::Dns, "DNS servers: up to three IPv4 addresses"))
        );
        t.event(dns("1.1.1.1 2.2.2.2 3.3.3.3 4.4.4.4"), false);
        assert_eq!(t.event(NetEvent::Apply(NetBand::Dns), false), None);
        assert_eq!(
            t.error(),
            Some((NetBand::Dns, "DNS servers: up to three IPv4 addresses"))
        );
        // Emptied again: nothing to do.
        t.event(dns(""), false);
        assert!(!t.band_dirty(NetBand::Dns));
        // The saved servers are shown, and clearing them is a change.
        let mut t = NetTab::new(false);
        let saved = Wired::Dhcp {
            dns: vec!["1.1.1.1".parse().unwrap(), "9.9.9.9".parse().unwrap()],
        };
        t.loaded(
            wifi(FileState::Missing, None, Vec::new()),
            wired(FileState::Menu, saved),
            Vec::new(),
        );
        assert_eq!(t.dns_text(), "1.1.1.1, 9.9.9.9");
        t.event(dns(""), false);
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::dhcp())
            }))
        );
    }

    /// A menu-made WiFi setting whose servers differ from the wired ones (after a
    /// take-over, or a fixed address with servers from before WiFi got
    /// them): Apply brings the files back in step.
    #[test]
    fn wifi_dns_out_of_step_marks_the_dns_band() {
        let one: Vec<std::net::Ipv4Addr> = vec!["1.1.1.1".parse().unwrap()];
        let fixed_dns = nettab::parse_wired_form("192.168.1.10/24", "", "1.1.1.1").unwrap();
        let load = |netboot: bool, w: WifiFile, e: WiredFile| {
            let mut t = NetTab::new(netboot);
            t.loaded(w, e, vec!["wlp1".to_string()]);
            t
        };
        let menu_wifi = |dns: Vec<std::net::Ipv4Addr>| {
            let mut w = wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]);
            w.dns = dns;
            w
        };
        let mut t = load(false, menu_wifi(vec![]), wired(FileState::Menu, fixed_dns.clone()));
        assert!(t.band_dirty(NetBand::Dns));
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(fixed_dns.clone())
            }))
        );
        // No wired setting (no generated/ethernet.yaml): WiFi loses its servers.
        let mut t = load(false, menu_wifi(one.clone()), wired(FileState::Missing, Wired::dhcp()));
        assert!(t.band_dirty(NetBand::Dns));
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Dns), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::dhcp())
            }))
        );
        // In step, or nothing the menu brings in step.
        assert!(
            !load(false, menu_wifi(one.clone()), wired(FileState::Menu, fixed_dns.clone())).band_dirty(NetBand::Dns)
        );
        assert!(!load(true, menu_wifi(vec![]), wired(FileState::Menu, fixed_dns.clone())).band_dirty(NetBand::Dns));
        assert!(!load(false, menu_wifi(vec![]), wired(FileState::Hand, fixed_dns.clone())).band_dirty(NetBand::Dns));
        let mut unkept = menu_wifi(vec![]);
        unkept.manageable = false;
        assert!(!load(false, unkept, wired(FileState::Menu, fixed_dns.clone())).band_dirty(NetBand::Dns));
        let mut hand = menu_wifi(vec![]);
        hand.state = FileState::Hand;
        assert!(!load(false, hand, wired(FileState::Menu, fixed_dns.clone())).band_dirty(NetBand::Dns));
        let mut empty = menu_wifi(one.clone());
        empty.networks.clear();
        assert!(!load(false, empty, wired(FileState::Missing, Wired::dhcp())).band_dirty(NetBand::Dns));
        // A menu-made wired setting the menu cannot keep (a second address
        // reads as DHCP, added servers as DHCP with servers) is not a
        // source: no Apply that would delete it or turn it into DHCP.
        for parsed in [Wired::dhcp(), Wired::Dhcp { dns: one.clone() }] {
            let mut unkept = wired(FileState::Menu, parsed);
            unkept.manageable = false;
            let mut t = load(false, menu_wifi(vec!["9.9.9.9".parse().unwrap()]), unkept);
            assert!(!t.band_dirty(NetBand::Dns));
            assert_eq!(t.event(NetEvent::Apply(NetBand::Dns), false), None);
        }
        // A saved network the checks refuse: the rewrite would fail, so
        // Apply is not lit for it.
        let mut short = menu_wifi(vec![]);
        short.networks = vec![net("Home", Some("short12"))];
        assert!(!load(false, short, wired(FileState::Menu, fixed_dns.clone())).band_dirty(NetBand::Dns));
    }

    #[test]
    fn netboot_sends_no_dns_servers() {
        // A fixed address with servers left from a stick boot: back to
        // DHCP drops them, since there is no row to show them.
        let mut t = NetTab::new(true);
        let kept = nettab::parse_wired_form("192.168.1.10/24", "", "1.1.1.1").unwrap();
        t.loaded(
            wifi(FileState::Missing, None, Vec::new()),
            wired(FileState::Menu, kept),
            Vec::new(),
        );
        assert_eq!(
            t.event(NetEvent::WiredMode(false), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::dhcp())
            }))
        );
    }

    #[test]
    fn apply_with_remote_asks_first() {
        let mut t = with_fixed_draft();
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), true), None);
        assert!(t.confirm_open());
        assert!(!t.applying());
        assert_eq!(t.event(NetEvent::CancelApply, true), None);
        assert!(!t.confirm_open());
        assert!(t.band_dirty(NetBand::Wired), "the draft is kept");
        assert_eq!(t.event(NetEvent::ConfirmApply, true), None, "nothing to confirm");
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), true), None);
        assert_eq!(
            t.event(NetEvent::ConfirmApply, true),
            Some(NetRequest::Apply(fixed_change()))
        );
        assert!(!t.confirm_open());
        assert!(t.applying());
    }

    #[test]
    fn invalid_wired_text_blocks_apply() {
        let mut t = tab();
        t.event(NetEvent::WiredMode(true), false);
        t.event(fixed("192.168.1.10", ""), false);
        assert!(t.band_dirty(NetBand::Wired));
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
        assert_eq!(
            t.error(),
            Some((NetBand::Wired, "Address: use the form 192.168.1.10/24"))
        );
        assert!(!t.applying());
        // Also with a remote session: no question for a draft that fails.
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), true), None);
        assert!(!t.confirm_open());
        t.event(fixed("192.168.1.10/24", "10.0.0.1"), false);
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
        assert_eq!(
            t.error(),
            Some((NetBand::Wired, "Gateway: not in the network of the address"))
        );
        t.event(fixed("192.168.1.10/24", ""), false);
        assert!(t.event(NetEvent::Apply(NetBand::Wired), false).is_some());
        assert_eq!(t.error(), None);
    }

    #[test]
    fn invalid_saved_network_blocks_apply() {
        // A menu file read with a password the checks refuse: the list is
        // checked before it is sent.
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(
                FileState::Menu,
                Some("wlp1"),
                vec![net("Old", Some("short")), net("B", None)],
            ),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        assert_eq!(t.event(NetEvent::Forget("B".into()), false), None);
        // The refusal names the network, so the person knows what to forget.
        assert_eq!(
            t.error(),
            Some((NetBand::Wifi, "Old: The password needs 8 to 63 characters."))
        );
    }

    #[test]
    fn short_password_blocks_add() {
        let mut t = tab();
        assert_eq!(t.event(NetEvent::OpenAdd, false), Some(NetRequest::Scan));
        t.event(add_text("Office", "short", false), false);
        assert_eq!(t.event(NetEvent::Add, false), None);
        let view = t.add_view().expect("the dialog stays open");
        assert_eq!(view.error.as_deref(), Some("The password needs 8 to 63 characters."));
        assert!(!t.applying());
        t.event(add_text("", "longenough", true), false);
        t.event(NetEvent::Add, false);
        assert_eq!(
            t.add_view().unwrap().error.as_deref(),
            Some("The name needs 1 to 32 bytes.")
        );
        t.event(add_text("Office", "longenough", true), false);
        let sent = t.event(NetEvent::Add, false);
        assert!(t.add_view().is_none(), "added: the dialog closes");
        assert_eq!(
            sent,
            Some(NetRequest::Apply(Change {
                wifi: Some(vec![
                    net("Home", Some("secret123")),
                    Net {
                        ssid: "Office".into(),
                        hidden: true,
                        password: Some("longenough".into())
                    }
                ]),
                wired: None
            }))
        );
    }

    /// Unticking Hidden drops the name typed for the hidden network: the
    /// dialog no longer shows a field for it, so Add must not use it.
    #[test]
    fn unticking_hidden_drops_the_name() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        t.event(NetEvent::PickNetwork("Office".into()), false);
        assert_eq!(t.add_view().unwrap().picked, Some(true));
        // Tick: the picked name moves into the name field.
        t.event(add_text("Office", "", true), false);
        let v = t.add_view().unwrap();
        assert_eq!((v.ssid.as_str(), v.picked, v.hidden), ("Office", None, true));
        // Untick: no row is picked and no name field shows; no name is left.
        t.event(add_text("Office", "", false), false);
        let v = t.add_view().unwrap();
        assert_eq!((v.ssid.as_str(), v.picked, v.hidden), ("", None, false));
        // Add saves nothing, least of all Office as an open network.
        assert_eq!(t.event(NetEvent::Add, false), None);
        assert_eq!(t.networks(), [net("Home", Some("secret123"))]);
    }

    /// A rescan brings the picked name back with other security: Add acts
    /// on the new list, and a network now unsupported is no longer picked.
    #[test]
    fn a_rescan_takes_the_picked_network_from_the_new_list() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        t.event(NetEvent::PickNetwork("Office".into()), false);
        assert!(!t.add_view().unwrap().open_network());
        // Office is open now: no password is asked for, and Add saves it open.
        t.event(NetEvent::Rescan, false);
        t.scan_done(Ok(vec![in_range("Office", -50, false, true)]));
        let v = t.add_view().unwrap();
        assert_eq!(v.picked, Some(false));
        assert!(v.open_network() && v.picked_row_shown() && !v.name_field_shown());
        // And secured again: the password is asked for.
        t.event(NetEvent::Rescan, false);
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        assert_eq!(t.add_view().unwrap().picked, Some(true));
        // Now unsupported: not picked; the name stays in the name field.
        t.event(NetEvent::Rescan, false);
        t.scan_done(Ok(vec![in_range("Office", -50, true, false)]));
        let v = t.add_view().unwrap();
        assert_eq!(v.picked, None);
        assert!(!v.picked_row_shown() && v.name_field_shown() && v.ssid == "Office");
        // A typed name is not a pick, and a rescan does not make it one.
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.event(add_text("Office", "", true), false);
        t.scan_done(Ok(vec![in_range("Office", -50, false, true)]));
        assert_eq!(t.add_view().unwrap().picked, None);
    }

    /// Every way to set a name leaves it on screen: a chosen row, or the
    /// name field.
    #[test]
    fn the_name_add_saves_is_always_shown() {
        let shown = |t: &NetTab| {
            let v = t.add_view().unwrap();
            v.ssid.is_empty() || v.picked_row_shown() || v.name_field_shown()
        };
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        assert!(shown(&t));
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        t.event(NetEvent::PickNetwork("Office".into()), false);
        assert!(t.add_view().unwrap().picked_row_shown());
        assert!(!t.add_view().unwrap().name_field_shown());
        // A rescan: while it runs the list is not drawn, so the field shows.
        t.event(NetEvent::Rescan, false);
        assert!(!t.add_view().unwrap().picked_row_shown());
        assert!(t.add_view().unwrap().name_field_shown());
        // The new list has Office again: back to the chosen row.
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        assert!(t.add_view().unwrap().picked_row_shown());
        // A new list without Office: the field, with the name.
        t.event(NetEvent::Rescan, false);
        t.scan_done(Ok(vec![in_range("Cafe", -60, false, true)]));
        let v = t.add_view().unwrap();
        assert!(!v.picked_row_shown() && v.name_field_shown() && v.ssid == "Office");
        assert!(shown(&t));
        // Hidden ticked and unticked.
        t.event(add_text("Office", "", true), false);
        assert!(t.add_view().unwrap().name_field_shown());
        t.event(add_text("Office", "", false), false);
        assert!(shown(&t));
        // Cancel and reopen: an empty form.
        t.event(NetEvent::CloseAdd, false);
        t.event(NetEvent::OpenAdd, false);
        assert!(t.add_view().unwrap().ssid.is_empty());
    }

    /// Clearing the name field to type another name keeps the field: it
    /// goes only with a picked row or an unticked Hidden.
    #[test]
    fn a_cleared_name_field_stays_on_screen() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.scan_done(Ok(vec![in_range("Office", -50, true, true)]));
        t.event(NetEvent::PickNetwork("Office".into()), false);
        t.event(NetEvent::Rescan, false);
        t.scan_done(Ok(vec![in_range("Cafe", -60, false, true)]));
        assert!(t.add_view().unwrap().name_field_shown());
        t.event(add_text("O", "", false), false);
        t.event(add_text("", "", false), false);
        let v = t.add_view().unwrap();
        assert!(v.ssid.is_empty() && v.name_field_shown());
        t.event(add_text("Lab", "", false), false);
        assert!(t.add_view().unwrap().name_field_shown());
        // Picking a row takes the field away again.
        t.event(NetEvent::PickNetwork("Cafe".into()), false);
        let v = t.add_view().unwrap();
        assert!(v.picked_row_shown() && !v.name_field_shown());
        // As does unticking Hidden, which drops the name typed there.
        t.event(add_text("Cafe", "", true), false);
        t.event(add_text("", "", true), false);
        t.event(add_text("", "", false), false);
        assert!(!t.add_view().unwrap().name_field_shown());
    }

    #[test]
    fn add_replaces_same_name() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.event(add_text("Home", "newsecret", true), false);
        assert_eq!(
            t.event(NetEvent::Add, false),
            Some(NetRequest::Apply(Change {
                wifi: Some(vec![Net {
                    ssid: "Home".into(),
                    hidden: true,
                    password: Some("newsecret".into())
                }]),
                wired: None
            })),
            "one row per name, password and hidden flag replaced"
        );
    }

    #[test]
    fn pick_fills_the_form_for_supported_networks_only() {
        let mut t = tab();
        t.event(NetEvent::OpenAdd, false);
        t.scan_done(Ok(vec![
            in_range("Weak", -80, true, true),
            in_range("Cafe", -50, false, true),
            in_range("Old WEP", -40, true, false),
        ]));
        let names: Vec<&str> = t.add_view().unwrap().in_range.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["Old WEP", "Cafe", "Weak"], "strongest first");
        // Ruling 14: an unsupported network is not picked; the form stays.
        t.event(add_text("typed", "", false), false);
        assert_eq!(t.event(NetEvent::PickNetwork("Old WEP".into()), false), None);
        assert_eq!(t.add_view().unwrap().ssid, "typed");
        assert_eq!(t.event(NetEvent::PickNetwork("Not in range".into()), false), None);
        assert_eq!(t.add_view().unwrap().ssid, "typed");
        // An open network needs no password.
        t.event(NetEvent::PickNetwork("Cafe".into()), false);
        let v = t.add_view().unwrap();
        assert_eq!((v.ssid.as_str(), v.open_network(), v.hidden), ("Cafe", true, false));
        let Some(NetRequest::Apply(sent)) = t.event(NetEvent::Add, false) else {
            panic!("an added network applies at once");
        };
        assert!(sent.wifi.unwrap().contains(&net("Cafe", None)));
        t.apply_done(Ok(()));
        // A secured one does.
        t.event(NetEvent::OpenAdd, false);
        t.scan_done(Ok(vec![in_range("Weak", -80, true, true)]));
        t.event(NetEvent::PickNetwork("Weak".into()), false);
        t.event(NetEvent::Add, false);
        assert_eq!(
            t.add_view().unwrap().error.as_deref(),
            Some("The password needs 8 to 63 characters.")
        );
    }

    #[test]
    fn hand_file_ignores_edits() {
        let mut t = NetTab::new(false);
        t.loaded(
            wifi(FileState::Hand, Some("wlp1"), vec![net("Home", None)]),
            wired(FileState::Hand, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        t.event(NetEvent::WiredMode(true), false);
        t.event(fixed("192.168.1.10/24", ""), false);
        assert_eq!(t.event(NetEvent::Forget("Home".into()), false), None);
        assert_eq!(t.event(NetEvent::OpenAdd, false), None);
        assert!(t.add_view().is_none());
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
        assert_eq!(t.networks(), [net("Home", None)]);
        // Only the take-over is offered.
        assert_eq!(
            t.event(NetEvent::TakeOver("wired"), false),
            Some(NetRequest::TakeOver("wired"))
        );
        assert_eq!(t.event(NetEvent::TakeOver("wifi"), false), None, "one at a time");
        assert!(t.take_over_done(Ok(())), "a take-over saves the home");
        assert_eq!(t.poll(Instant::now(), NetView::Tab), Some(NetRequest::Load));
        assert_eq!(
            t.event(NetEvent::TakeOver("wifi"), false),
            Some(NetRequest::TakeOver("wifi"))
        );
        assert!(!t.take_over_done(Err("generated/wifi.yaml: busy".into())));
        assert_eq!(t.error(), Some((NetBand::Wifi, "generated/wifi.yaml: busy")));
        // A failed take-over may have changed the files: read them again.
        assert!(t.load_due);
        // A menu file or an unknown name is not taken over.
        let mut m = tab();
        assert_eq!(m.event(NetEvent::TakeOver("wifi"), false), None);
        assert_eq!(m.event(NetEvent::TakeOver("other"), false), None);
        // Nor a hand file the menu cannot manage.
        let mut n = NetTab::new(false);
        let mut w = wired(FileState::Hand, Wired::dhcp());
        w.manageable = false;
        n.loaded(wifi(FileState::Missing, None, Vec::new()), w, Vec::new());
        assert_eq!(n.event(NetEvent::TakeOver("wired"), false), None);
    }

    #[test]
    fn netboot_refuses_static() {
        let mut t = NetTab::new(true);
        t.loaded(
            wifi(FileState::Missing, None, Vec::new()),
            wired(FileState::Missing, Wired::dhcp()),
            Vec::new(),
        );
        assert_eq!(t.event(NetEvent::WiredMode(true), false), None);
        assert!(!t.wired_form().fixed);
        t.event(fixed("192.168.1.10/24", ""), false);
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
        // A fixed address left in the home from a stick boot: no text
        // edit turns it into a change; going back to DHCP is one.
        let mut t = NetTab::new(true);
        let kept = nettab::parse_wired_form("192.168.1.10/24", "", "").unwrap();
        t.loaded(
            wifi(FileState::Missing, None, Vec::new()),
            wired(FileState::Menu, kept),
            Vec::new(),
        );
        t.event(fixed("10.0.0.2/8", ""), false);
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(
            t.event(NetEvent::WiredMode(false), false),
            Some(NetRequest::Apply(Change {
                wifi: None,
                wired: Some(Wired::dhcp())
            }))
        );
    }

    #[test]
    fn edits_ignored_while_applying() {
        let mut t = with_fixed_draft();
        assert!(t.event(NetEvent::Apply(NetBand::Wired), false).is_some());
        assert_eq!(t.pgid(), None);
        t.apply_started(4242);
        assert_eq!(t.pgid(), Some(4242));
        let before = t.wired_form();
        for e in [
            NetEvent::WiredMode(false),
            fixed("10.0.0.2/8", ""),
            NetEvent::Forget("Home".into()),
            NetEvent::OpenAdd,
            NetEvent::Apply(NetBand::Wired),
            NetEvent::ConfirmApply,
            NetEvent::TakeOver("wifi"),
        ] {
            assert_eq!(t.event(e.clone(), false), None, "{e:?}");
        }
        assert_eq!(t.wired_form(), before);
        assert_eq!(t.networks(), [net("Home", Some("secret123"))]);
        assert!(t.add_view().is_none());
        assert!(!t.drop_draft(), "the draft in flight is not dropped");
        // Done: the draft is cleared, a Load is due, the home is saved.
        assert!(t.apply_done(Ok(())));
        assert!(!t.applying());
        assert_eq!(t.pgid(), None);
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(t.poll(Instant::now(), NetView::Tab), Some(NetRequest::Load));
    }

    #[test]
    fn apply_failure_keeps_the_draft() {
        let mut t = with_fixed_draft();
        t.event(NetEvent::Apply(NetBand::Wired), false);
        t.apply_started(7);
        assert!(!t.apply_done(Err(ApplyFailed {
            reason: "netplan apply failed".into(),
            home_changed: false
        })));
        assert!(!t.applying());
        assert_eq!(t.pgid(), None);
        assert_eq!(t.error(), Some((NetBand::Wired, "netplan apply failed")));
        assert!(t.band_dirty(NetBand::Wired));
        assert_eq!(t.wired_form().address, "192.168.1.10/24");
        // Tried again, the same change goes out.
        assert_eq!(
            t.event(NetEvent::Apply(NetBand::Wired), false),
            Some(NetRequest::Apply(fixed_change()))
        );
        assert_eq!(t.error(), None);
    }

    #[test]
    fn apply_failure_reloads_the_files() {
        let mut t = with_fixed_draft();
        let now = Instant::now();
        assert_eq!(t.poll(now, NetView::Tab), Some(NetRequest::Load));
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        t.event(NetEvent::Apply(NetBand::Wired), false);
        assert!(!t.apply_done(Err(ApplyFailed {
            reason: "x".into(),
            home_changed: false
        })));
        assert_eq!(
            t.poll(now, NetView::Tab),
            Some(NetRequest::Load),
            "the home was put back"
        );
        assert!(t.band_dirty(NetBand::Wired), "the draft is kept");
        assert_eq!(t.error(), Some((NetBand::Wired, "x")));
        t.loaded(
            wifi(FileState::Menu, Some("wlp1"), vec![net("Home", Some("secret123"))]),
            wired(FileState::Menu, Wired::dhcp()),
            vec!["wlp1".to_string()],
        );
        assert!(t.band_dirty(NetBand::Wired), "the draft outlives the reload");
        // The home could not be put back: it changed, and is saved.
        t.event(NetEvent::Apply(NetBand::Wired), false);
        assert!(t.apply_done(Err(ApplyFailed {
            reason: "x; generated/wifi.yaml could not be restored: busy".into(),
            home_changed: true
        })));
        assert_eq!(t.poll(now, NetView::Tab), Some(NetRequest::Load));
    }

    #[test]
    fn scan_failure_shows_in_dialog() {
        let mut t = tab();
        assert_eq!(t.event(NetEvent::OpenAdd, false), Some(NetRequest::Scan));
        assert!(t.add_view().unwrap().scanning);
        assert_eq!(t.event(NetEvent::Rescan, false), None, "a scan runs");
        t.scan_done(Err("No WiFi adapter found".into()));
        let v = t.add_view().unwrap();
        assert!(!v.scanning);
        assert_eq!(v.scan_error.as_deref(), Some("No WiFi adapter found"));
        assert_eq!(t.event(NetEvent::Rescan, false), Some(NetRequest::Scan));
        assert_eq!(t.add_view().unwrap().scan_error, None);
        t.scan_done(Ok(vec![in_range("A", -50, true, true)]));
        assert_eq!(t.event(NetEvent::CloseAdd, false), None);
        assert!(t.add_view().is_none());
        // A scan that ends after the dialog closed is dropped.
        t.event(NetEvent::OpenAdd, false);
        t.event(NetEvent::CloseAdd, false);
        t.scan_done(Ok(vec![in_range("A", -50, true, true)]));
        assert!(t.add_view().is_none());
    }

    #[test]
    fn drop_draft_says_whether_there_was_one() {
        let mut t = with_fixed_draft();
        t.event(NetEvent::Apply(NetBand::Wired), true);
        assert!(t.drop_draft());
        assert!(!t.band_dirty(NetBand::Wired));
        assert!(!t.confirm_open());
        assert!(!t.drop_draft());
    }

    #[test]
    fn nothing_before_the_files_are_loaded() {
        let mut t = NetTab::new(false);
        assert_eq!(t.event(NetEvent::WiredMode(true), false), None);
        assert_eq!(t.event(NetEvent::OpenAdd, false), None);
        assert!(!t.band_dirty(NetBand::Wired));
        assert_eq!(t.event(NetEvent::Apply(NetBand::Wired), false), None);
    }

    #[test]
    fn the_switch_saves_at_once_and_the_address_on_commit() {
        use crate::publicip::PublicIpPrefs;
        let mut t = tab();
        let prefs = |on: bool, url: &str| PublicIpPrefs { on, url: url.into() };
        assert_eq!(
            t.event(NetEvent::PublicIp(true), false),
            Some(NetRequest::SavePublicIp(prefs(true, "")))
        );
        assert_eq!(t.public_ip(), &prefs(true, ""));
        let url = |text: &str, commit: bool| NetEvent::PublicIpUrl {
            text: text.into(),
            commit,
        };
        assert_eq!(t.event(url("http://x", false), false), None);
        assert!(t.public_ip_url_refused());
        assert_eq!(t.public_ip_url_text(), "http://x");
        assert_eq!(t.event(url("http://x", true), false), None);
        assert_eq!(t.public_ip(), &prefs(true, ""), "a refused address is not taken");
        assert_eq!(t.event(url("https://ip.example.net", false), false), None);
        assert!(!t.public_ip_url_refused());
        assert_eq!(
            t.event(url("https://ip.example.net", true), false),
            Some(NetRequest::SavePublicIp(prefs(true, "https://ip.example.net")))
        );
        // The same address again is nothing to save.
        assert_eq!(t.event(url("https://ip.example.net", true), false), None);
        // Typed and committed in one frame: one event, saved.
        assert_eq!(
            t.event(url("https://ip2.example.net", true), false),
            Some(NetRequest::SavePublicIp(prefs(true, "https://ip2.example.net")))
        );
        // Emptied: the default address counts again.
        t.event(url("", false), false);
        assert!(!t.public_ip_url_refused());
        assert_eq!(
            t.event(url("", true), false),
            Some(NetRequest::SavePublicIp(prefs(true, "")))
        );
    }

    #[test]
    fn escape_in_the_lookup_address_puts_the_saved_one_back() {
        use crate::publicip::PublicIpPrefs;
        let mut t = tab();
        t.set_public_ip(PublicIpPrefs {
            on: true,
            url: "https://ip.example.net".into(),
        });
        let typed = NetEvent::PublicIpUrl {
            text: "https://other.example.net".into(),
            commit: false,
        };
        assert_eq!(t.event(typed, false), None);
        assert_eq!(t.event(NetEvent::PublicIpUrlCancel, false), None);
        assert_eq!(t.public_ip_url_text(), "https://ip.example.net");
        assert_eq!(t.public_ip().url, "https://ip.example.net");
        // A refused address goes the same way, and its note with it.
        t.event(
            NetEvent::PublicIpUrl {
                text: "http://x".into(),
                commit: false,
            },
            false,
        );
        assert!(t.public_ip_url_refused());
        t.event(NetEvent::PublicIpUrlCancel, false);
        assert!(!t.public_ip_url_refused());
    }

    #[test]
    fn a_failed_public_ip_save_shows_the_stored_settings_again() {
        use crate::publicip::PublicIpPrefs;
        let stored = PublicIpPrefs {
            on: false,
            url: "https://ip.example.net".into(),
        };
        let mut t = tab();
        t.set_public_ip(stored.clone());
        let Some(NetRequest::SavePublicIp(first)) = t.event(NetEvent::PublicIp(true), false) else {
            panic!("the switch saves");
        };
        t.public_ip_saved(&first, Ok(()));
        let Some(NetRequest::SavePublicIp(second)) = t.event(
            NetEvent::PublicIpUrl {
                text: "https://other.example.net".into(),
                commit: true,
            },
            false,
        ) else {
            panic!("the address saves");
        };
        t.public_ip_saved(&second, Err("disk full".into()));
        // Back to the last save that worked: on, with the old address.
        assert_eq!(t.public_ip(), &first);
        assert_eq!(t.public_ip_url_text(), "https://ip.example.net");
        assert_eq!(t.error(), Some((NetBand::Wired, "disk full")));
        // The next save that works clears the error it left.
        t.public_ip_saved(&first, Ok(()));
        assert_eq!(t.error(), None);
    }

    #[test]
    fn a_failed_save_keeps_an_address_typed_after_its_commit() {
        use crate::publicip::PublicIpPrefs;
        let mut t = tab();
        let Some(NetRequest::SavePublicIp(failing)) = t.event(
            NetEvent::PublicIpUrl {
                text: "https://ip.example.net".into(),
                commit: true,
            },
            false,
        ) else {
            panic!("the address saves");
        };
        // Typed on while the save runs, not committed.
        t.event(
            NetEvent::PublicIpUrl {
                text: "https://ip2.example.net".into(),
                commit: false,
            },
            false,
        );
        t.public_ip_saved(&failing, Err("disk full".into()));
        assert_eq!(t.public_ip(), &PublicIpPrefs::default(), "the stored settings");
        assert_eq!(t.public_ip_url_text(), "https://ip2.example.net");
        // Committed now, it is saved.
        assert_eq!(
            t.event(
                NetEvent::PublicIpUrl {
                    text: "https://ip2.example.net".into(),
                    commit: true,
                },
                false,
            ),
            Some(NetRequest::SavePublicIp(PublicIpPrefs {
                on: false,
                url: "https://ip2.example.net".into(),
            }))
        );
    }

    #[test]
    fn the_public_ip_band_works_outside_an_apply() {
        use crate::publicip::PublicIpPrefs;
        // Before the files are read.
        let mut t = NetTab::new(false);
        t.set_public_ip(PublicIpPrefs {
            on: true,
            url: "https://ip.example.net".into(),
        });
        assert_eq!(t.public_ip_url_text(), "https://ip.example.net");
        assert_eq!(
            t.event(NetEvent::PublicIp(false), false),
            Some(NetRequest::SavePublicIp(PublicIpPrefs {
                on: false,
                url: "https://ip.example.net".into()
            }))
        );
        // While an Apply runs.
        let mut t = tab();
        assert!(matches!(
            t.event(NetEvent::Forget("Home".into()), false),
            Some(NetRequest::Apply(_))
        ));
        assert!(t.applying());
        assert!(matches!(
            t.event(NetEvent::PublicIp(true), false),
            Some(NetRequest::SavePublicIp(_))
        ));
        // A failed save names itself where the Apply errors stand.
        t.public_ip_saved(&PublicIpPrefs::default(), Err("disk full".into()));
        assert_eq!(t.error(), Some((NetBand::Wired, "disk full")));
        // Back drops an address that was typed and not taken.
        let mut t = tab();
        t.event(
            NetEvent::PublicIpUrl {
                text: "http://x".into(),
                commit: false,
            },
            false,
        );
        t.drop_draft();
        assert_eq!(t.public_ip_url_text(), "");
        assert!(!t.public_ip_url_refused());
    }

    #[test]
    fn the_time_band_works_outside_an_apply() {
        use crate::config::TimeCfg;
        use crate::timeband::TimeEvent;
        let utc = TimeCfg {
            zone: Some("UTC".into()),
            ntp: Vec::new(),
        };
        // Before the files are read.
        let mut t = NetTab::new(false);
        assert_eq!(
            t.event(NetEvent::Time(TimeEvent::Region(1)), false),
            Some(NetRequest::SaveTime(utc.clone()))
        );
        // While an Apply runs.
        let mut t = tab();
        assert!(matches!(
            t.event(NetEvent::Forget("Home".into()), false),
            Some(NetRequest::Apply(_))
        ));
        assert!(t.applying());
        assert_eq!(
            t.event(NetEvent::Time(TimeEvent::Region(1)), false),
            Some(NetRequest::SaveTime(utc))
        );
        // Back drops servers that were typed and not taken.
        let mut t = tab();
        t.event(
            NetEvent::Time(TimeEvent::NtpText {
                text: "ntp.example.ch".into(),
                commit: false,
            }),
            false,
        );
        t.drop_draft();
        assert_eq!(t.time().ntp_text(), "");
    }

    #[test]
    fn the_wireguard_band_works_outside_an_apply() {
        use crate::config::WireguardCfg;
        use crate::wgband::{WgEvent, WgRequest};
        let load = |t: &mut NetTab| {
            t.wireguard_mut()
                .set_loaded(Some("[Interface]".into()), WireguardCfg { enabled: Some(false) })
        };
        let on = || Some(NetRequest::Wireguard(WgRequest::Switch(true)));
        // Before the files are read.
        let mut t = NetTab::new(false);
        load(&mut t);
        assert_eq!(t.event(NetEvent::Wireguard(WgEvent::Switch(true)), false), on());
        // While an Apply runs.
        let mut t = tab();
        load(&mut t);
        assert!(matches!(
            t.event(NetEvent::Forget("Home".into()), false),
            Some(NetRequest::Apply(_))
        ));
        assert!(t.applying());
        assert_eq!(t.event(NetEvent::Wireguard(WgEvent::Switch(true)), false), on());
    }
}
