//! The menu's state machine, apart from any drawing: which tile may be
//! activated, what activating it starts, and what it writes to the log.
//! Several programs run at once, in the background, next to at most one
//! save; nothing here blocks the event loop. The dialog shows only during
//! a logout.
//!
//! The Settings tile swaps the grid for the Settings screen, whose rows
//! start thinfloe-addon. A ticked add-on that failed to install is offered a
//! retry in a dialog over the grid, once per boot.
//!
//! Log out saves the home directory here, behind the dialog, before the
//! menu exits (decided 2026-10-02). thinfloe-session no longer saves after a
//! logout: by the time the menu exits 0 the save has been done, or it
//! failed and the person at the machine chose to log out anyway. Restart
//! and Power off take the same steps and exit 10 and 11. A running add-on
//! job is listed in the dialog too; it is waited for, never stopped.
//!
//! The FloeStore tile swaps the grid for the FloeStore screen: its ThinFloe
//! tab is the stick writer (`upgrade.rs`), its Apps tab the add-ons.
//! A stick write it started runs on when the person goes back to the grid,
//! and holds the session's end like an add-on job: Log out waits for it,
//! Restart anyway and Power off anyway send it SIGTERM, never SIGKILL. A
//! SIGKILL would reach only sudo, and the tool would go on holding its lock.

use crate::addons::{AddonState, AddonStatus, valid_id};
use crate::floestore::{AppsEvent, StoreEvent, StoreTab};
use crate::header::Header;
use crate::infopanel::{Line, Panel};
use crate::jobs::{JobId, JobResult, SaveOutcome, Signal};
use crate::keyboard::KeyboardTab;
use crate::log::{Kind, Log};
use crate::machine::MachineTab;
use crate::monitors::{MonEvent, MonRequest, MonTab};
use crate::netfiles;
use crate::network::{NetEvent, NetRequest, NetTab, NetView};
use crate::screentab::{self, ScreenTab};
use crate::settings::{RetryMarker, SettingsEvent, SettingsTab};
use crate::statustab::StatusEvent;
use crate::tiles::{Action, Grid, Origin, Tile};
use crate::upgrade::{Request, Upgrade, UpgradeEvent};
use crate::winkind::{Wanted, WinKind};
use std::time::{Duration, Instant};

/// How long "Home directory saved. Logging out." stays on screen.
pub const LOGOUT_PAUSE: Duration = Duration::from_millis(1500);

pub const RESTORE_FAILED_REASON: &str = "this boot's home restore failed, so saving would overwrite the stored home";

/// A screen timeout the running session did not take.
pub const NEXT_SESSION: &str = "The new screen timeout applies from the next session.";

/// How long programs get to end after SIGTERM before SIGKILL, at logout.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// How long Restart and Power off wait for the sticks to be released before
/// they offer to go on.
pub const EJECT_GRACE: Duration = Duration::from_secs(60);

/// An add-on job: `sudo -n thinfloe-addon <args>`, in a process group of
/// its own, because a stop signals the whole group, which would otherwise
/// be the menu's. sudo receives the SIGTERM and relays it to the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AddonRun {
    args: Vec<String>,
    /// Known once the worker reports the start.
    pgid: Option<i32>,
}

/// A program a tile started that has not ended yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub id: JobId,
    pub tile: usize,
    pub name: String,
    /// Known once the worker reports the start.
    pub pgid: Option<i32>,
}

/// The background save: one at a time, and one more at most queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveState {
    pub running: bool,
    pub again: bool,
}

/// The steps of a logout. While one is set the dialog is up and the grid
/// frozen behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Logout {
    /// Programs or add-on jobs still run: Stay, or Stop them and log out.
    Confirm,
    /// SIGTERM sent; SIGKILL at `kill_at` to what is left.
    Stopping { kill_at: Instant, killed: bool },
    /// The programs are gone; an add-on job or a stick write still runs.
    /// Log out does not stop it: the job runs as root, and a dpkg cut
    /// short leaves a half-installed package for the rest of the boot.
    /// Stay is offered, and for Restart and Power off also "Restart
    /// anyway": the rootfs is in RAM and goes away with the restart.
    WaitAddons,
    /// Restart or Power off anyway: SIGTERM went to the add-on jobs and the
    /// write; the menu goes on when they ended or at `go_at`, whichever
    /// comes first. The shutdown ends what is left; nothing gets SIGKILL.
    StoppingAddons { go_at: Instant },
    /// The programs are gone; a background save is still running.
    WaitSave,
    /// The logout save runs.
    Saving { since: Instant },
    /// Restart or Power off, saved: the sticks are flushed and released
    /// before the machine goes down.
    Ejecting { since: Instant },
    /// A stick is in use or the release failed: Stay, or go on anyway.
    EjectFailed { message: String },
    /// The logout save did not happen: Stay, or Log out anyway.
    Failed { message: String },
    /// Saved; the menu exits 0 at `until`.
    Leaving { until: Instant },
}

impl Logout {
    /// The steps without buttons drop input before egui sees it.
    fn refuses_input(&self) -> bool {
        !matches!(
            self,
            Logout::Confirm | Logout::WaitAddons | Logout::Failed { .. } | Logout::EjectFailed { .. }
        )
    }
}

/// The answers the logout dialog offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Stay,
    StopAndLeave,
    LeaveAnyway,
    /// A stick was not released: stay in the menu.
    EjectWait,
    /// A stick was not released: restart or power off anyway.
    EjectGoOn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Save,
    Run {
        id: JobId,
        name: String,
        argv: Vec<String>,
    },
    /// `sudo -n /usr/bin/thinfloe-addon <args>`. What it does is in the
    /// add-on log already, so its stdout is not logged a second time.
    Addon {
        args: Vec<String>,
    },
    /// `sudo -n /usr/bin/thinfloe-upgrade <args>`, a write.
    UpgradeWrite {
        args: Vec<String>,
    },
    /// `thinfloe-upgrade drives --no-size [--all]`.
    Drives {
        all: bool,
    },
    /// `thinfloe-upgrade contents --device DEV`.
    UpgradeContents {
        device: String,
        id: String,
    },
    /// `thinfloe-upgrade check [--source URL]`.
    UpgradeCheck {
        source: Option<String>,
    },
    /// `thinfloe-upgrade notes --to TO [--from FROM | --only]`.
    UpgradeNotes {
        from: Option<String>,
        to: String,
        only: bool,
    },
    /// Read the network files of the home and the machine's WiFi adapters.
    NetLoad,
    /// `thinfloe-network status`.
    NetStatus,
    /// `thinfloe-network scan`.
    NetScan,
    /// Save `change` into the home, then `sudo -n thinfloe-network apply`,
    /// in a process group of its own.
    NetApply {
        change: netfiles::Change,
    },
    /// *Let the menu manage it* for `"wifi"` or `"wired"`.
    NetTakeOver {
        which: &'static str,
    },
    /// Read `[monitors]` from the settings.
    MonLoad,
    /// Write the monitor layout and let kanshi apply it, undoably.
    MonApply {
        profiles: Vec<crate::kanshi::Profile>,
        menu_output: Option<String>,
        /// Kept as `generated/kanshi.prev` when there is no file.
        prev: Option<String>,
    },
    /// The new layout is confirmed: `profiles` go into `[monitors]`.
    MonKeep {
        profiles: Vec<crate::kanshi::Profile>,
    },
    /// Put the layout before the Apply back.
    MonRevert,
    /// Replace a kept hand-written kanshi file by the layout on screen.
    MonTakeOver {
        heads: Vec<crate::heads::Head>,
    },
    /// Write the status layout file with this text; `None` removes it, and
    /// the default list counts again.
    StatusSave(Option<String>),
    /// Write the public IP switch and lookup address.
    PublicIpSave(crate::publicip::PublicIpPrefs),
    /// Write `[time]` and install it as root.
    TimeSave(crate::config::TimeCfg),
    /// Check, keep and install the VPN configuration.
    WgSave {
        text: String,
        store_enabled: Option<bool>,
        apply: bool,
    },
    /// Write the VPN switch and start or stop the tunnel.
    WgSwitch(bool),
    /// Write the keyboard choice and tell the compositor.
    KeyboardApply(crate::config::Keyboard),
    /// Remove the migration report from `[notice]`.
    DismissReport,
    /// Read the GPUs from sysfs and the VA-API codecs from `vainfo`.
    Graphics,
    /// Read the This machine tab's facts from /proc and /sys.
    MachineFacts,
    /// Put this text on the clipboard with `wl-copy`.
    Copy(String),
    /// Release a stick or card: `thinfloe-automount eject <target>`, where
    /// the target is a disk name or `all`.
    Eject {
        target: String,
    },
}

/// The question over the grid: a ticked add-on that has no copy, because
/// its install or its check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retry {
    pub id: String,
    pub name: String,
    pub message: Option<String>,
}

/// The add-on id of a tile: its file name without `.desktop`.
pub fn addon_id(tile: &Tile) -> &str {
    tile.file.trim_end_matches(".desktop")
}

/// What the event loop must do after a state change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Start(Job),
    /// Send the signal to each of these process groups.
    Signal(Vec<i32>, Signal),
    Exit(i32),
    /// Keep this idle time in the settings, then report with
    /// `screen_written`.
    WriteScreen {
        idle: u32,
    },
    /// Keep the `[deskflow]` table or send the daemon a command, then
    /// report with `deskflow_written` or `deskflow_sent`.
    Deskflow(crate::deskflowtab::DeskflowRequest),
    /// Send the OSD this action (the Sound tab's slider or mute switch).
    Osd(crate::osd::Action),
    /// Keep the `[share]` table, then report with `share_written`.
    Share(crate::config::ShareCfg),
    /// Bring this window of the menu to the front (its tile was clicked
    /// while it is open).
    Raise(crate::winkind::WinKind),
}

/// What the Settings screen tells about the config directory, in the order
/// it is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigNotes {
    /// Problems the settings store reported when it opened (a broken or
    /// missing `config.toml`).
    pub broken: Vec<String>,
    /// Active lines of the user's `environment` that the menu overrides.
    pub dropped_env: Vec<String>,
    /// The migration report, until it is dismissed.
    pub report: Option<String>,
    /// The migration failed this boot: the settings are only read.
    pub legacy: Option<String>,
}

/// `ConfigNotes::legacy` when the migration failed this boot.
pub const LEGACY_NOTE: &str = "Your settings could not be moved to ~/.config/thinfloe; they stay as they were until the next start. See the session log.";

/// What the person asked of the Eject panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EjectEvent {
    /// Eject this disk.
    One(String),
    All,
    Close,
}

/// The Eject tile's state: the panel over the grid, the eject that runs and
/// what the last one said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EjectState {
    pub panel_open: bool,
    /// The target (a disk or `all`) the helper is working on.
    pub running: Option<String>,
    pub message: Option<String>,
    /// Disk, name and kind of each stick or card when the eject began: the
    /// helper removes them from its file before it ends.
    known: Vec<(String, String, crate::removable::Kind)>,
    /// How many sticks and cards the last finished eject began with: what a
    /// failed release names once the helper has dropped their lines.
    last: (usize, usize),
}

pub struct Menu {
    /// The tile cell and the short flag of the grid window's last draw, for
    /// the Status tab's preview in the Settings window (a window of its own,
    /// with a context of its own). `None` before the grid has drawn.
    pub grid_preview: std::cell::Cell<Option<(egui::Vec2, bool)>>,
    pub tiles: Vec<Tile>,
    pub banner: Vec<String>,
    pub jobs: Vec<Running>,
    pub save: SaveState,
    pub logout: Option<Logout>,
    /// The action that started the logout steps: Log out, Restart or Power
    /// off. Its exit code ends the menu.
    pub ending: Action,
    /// What happened, for the log under the grid.
    pub log: Log,
    restore_failed: bool,
    next_id: JobId,
    /// The last status of the add-ons. An add-on tile with no line here is
    /// not drawn.
    addons: Vec<AddonStatus>,
    /// The Settings window is open.
    pub settings_open: bool,
    /// The FloeStore window is open.
    pub store_open: bool,
    pub retry: Option<Retry>,
    /// Each add-on job that runs.
    addon_runs: Vec<AddonRun>,
    /// The devices the battery file lists; set by the app on every change.
    pub battery: Vec<crate::battery::Device>,
    /// When `battery` was set: the status area's battery pages count from
    /// here, so a new reading starts at the first page.
    pub battery_since: Option<Instant>,
    /// The sticks and cards the automount helper keeps mounted; set by the
    /// app on every change of its file.
    pub removable: Vec<crate::removable::Stick>,
    pub eject: EjectState,
    /// The status area: which elements show, at which size, in which order.
    pub status: crate::status::Area,
    /// The network sampler's last copy, set by the app before each frame.
    pub netstat: Option<crate::netstat::Snapshot>,
    /// The hardware sampler's last copy, set by the app before each frame.
    pub hardware: Option<crate::hardware::Snapshot>,
    /// The public IP lookup's last answer, set by the app before each frame.
    public_ip: Option<crate::publicip::Answer>,
    /// The VPN probe's last copy, set by the app before each frame; `None`
    /// while nothing wants it.
    probe: Option<crate::probe::Snapshot>,
    /// Whether a VPN is set up and switched on, set with `probe`.
    vpn_setup: crate::probe::VpnSetup,
    /// The remote desktop tracker's last copy, set by the app before each
    /// frame; `None` while no element wants it.
    remote: Option<crate::remote::Snapshot>,
    /// The frame's time on the wall clock and the machine's zone, set by the
    /// app before each frame, for the clock element.
    wall: Option<std::time::SystemTime>,
    zone: jiff::tz::TimeZone,
    /// Why the last write of the status layout failed; `None` after one
    /// that worked.
    pub status_error: Option<String>,
    /// A write of the status layout file runs. Writes run one at a time,
    /// and while one runs the file's re-read does not replace the layout.
    status_writing: bool,
    /// The write to start when the running one ends: the newest text, or
    /// `Some(None)` to remove the file.
    status_next: Option<Option<String>>,
    /// The public IP settings a running write writes; one write at a
    /// time, so the last click is the one that stays.
    public_ip_running: Option<crate::publicip::PublicIpPrefs>,
    /// The public IP write for when the running one ends.
    public_ip_next: Option<crate::publicip::PublicIpPrefs>,
    /// The time save that runs, and the one waiting for it.
    time_running: Option<crate::config::TimeCfg>,
    time_next: Option<crate::config::TimeCfg>,
    /// A WireGuard save or switch runs (the band lets one at a time).
    wg_running: bool,
    /// A Save-On-Exit program ended while the end-of-session question
    /// waited for an add-on job: the save is done only if the person stays.
    deferred_save: bool,
    /// When the add-ons were last checked, from the tool's last-check file.
    pub last_check: Option<u64>,
    retry_marker: RetryMarker,
    /// No retry is offered while set: at startup the status is read before
    /// the grid was ever on screen, and the dialog would dim an empty one.
    retry_held: bool,
    /// Windows folded away, as the compositor reports them; the strip
    /// below the log shows them.
    pub folded: Vec<crate::windows::Folded>,
    /// The Upgrade screen, and the write it runs.
    pub upgrade: Upgrade,
    /// The machine booted from a stick; on netboot the ThinFloe tab of
    /// FloeStore only says where the system comes from.
    usb_boot: bool,
    /// The tab the Settings screen shows; Packages each time it opens.
    pub settings_tab: SettingsTab,
    /// The tab FloeStore shows; chosen each time it opens.
    pub store_tab: StoreTab,
    /// The screen timeout, as the Screen tab shows it.
    pub screen_tab: ScreenTab,
    /// The Deskflow band of the Screen tab.
    pub deskflow: crate::deskflowtab::DeskflowTab,
    /// The Network tab, and the Apply it runs.
    pub network: NetTab,
    /// The monitors of the Screen tab, and the Apply it runs.
    pub monitors: MonTab,
    /// The Keyboard tab, and the apply it runs.
    pub keyboard: KeyboardTab,
    /// The Sound tab's slider and mute switch.
    pub sound: crate::soundtab::SoundTab,
    /// The Screen tab's graphics band; `None` until the job answers.
    pub graphics: Option<crate::graphics::Info>,
    /// The This machine tab.
    pub machine: MachineTab,
    /// Host name and version, as the header shows them; the This machine
    /// tab lists them too.
    header: Header,
    /// The graphics job was started: it runs once a session, as the GPU
    /// does not change and `vainfo` takes a moment.
    graphics_asked: bool,
    /// What the config directory has to say, shown on the Settings screen.
    pub config_notes: ConfigNotes,
}

impl Menu {
    /// `restore_failed` greys the save tile out with the reason, before
    /// anyone waits a minute for thinfloe-save-home to refuse.
    pub fn new(grid: Grid, restore_failed: bool) -> Menu {
        let mut tiles = grid.tiles;
        if restore_failed {
            for t in tiles.iter_mut().filter(|t| t.usable() && t.action == Action::SaveHome) {
                t.problem = Some(RESTORE_FAILED_REASON.to_string());
            }
        }
        let mut log = Log::default();
        for line in &grid.banner {
            log.note(Kind::Warn, line.clone());
        }
        Menu {
            grid_preview: std::cell::Cell::new(None),
            tiles,
            banner: grid.banner,
            jobs: Vec::new(),
            save: SaveState::default(),
            logout: None,
            ending: Action::Logout,
            log,
            restore_failed,
            next_id: 1,
            addons: Vec::new(),
            settings_open: false,
            store_open: false,
            retry: None,
            addon_runs: Vec::new(),
            battery: Vec::new(),
            battery_since: None,
            removable: Vec::new(),
            eject: EjectState::default(),
            status: crate::status::Area::default(),
            netstat: None,
            hardware: None,
            public_ip: None,
            probe: None,
            vpn_setup: crate::probe::VpnSetup::default(),
            remote: None,
            wall: None,
            zone: jiff::tz::TimeZone::UTC,
            status_error: None,
            status_writing: false,
            status_next: None,
            public_ip_running: None,
            public_ip_next: None,
            time_running: None,
            time_next: None,
            wg_running: false,
            deferred_save: false,
            last_check: None,
            retry_marker: RetryMarker::memory(),
            retry_held: false,
            folded: Vec::new(),
            upgrade: Upgrade::new(),
            usb_boot: false,
            settings_tab: SettingsTab::Network,
            store_tab: StoreTab::ThinFloe,
            screen_tab: ScreenTab::default(),
            deskflow: crate::deskflowtab::DeskflowTab::default(),
            // Until `set_usb_boot` says otherwise: netboot offers less.
            network: NetTab::new(true),
            monitors: MonTab::default(),
            // Until `build_menu` reads the config and the layout list.
            keyboard: KeyboardTab::new(
                crate::config::Keyboard::default(),
                Err("The keyboard layout list is not loaded.".into()),
            ),
            sound: crate::soundtab::SoundTab::default(),
            graphics: None,
            machine: MachineTab::default(),
            header: Header::default(),
            graphics_asked: false,
            config_notes: ConfigNotes::default(),
        }
    }

    pub fn set_usb_boot(&mut self, usb: bool) {
        self.usb_boot = usb;
        let public_ip = self.network.public_ip().clone();
        let time = std::mem::take(self.network.time_mut());
        let share = std::mem::take(self.network.share_mut());
        let wireguard = std::mem::take(self.network.wireguard_mut());
        self.network = NetTab::new(!usb);
        self.network.set_public_ip(public_ip);
        *self.network.time_mut() = time;
        *self.network.share_mut() = share;
        *self.network.wireguard_mut() = wireguard;
    }

    /// Show `tab` of the Settings screen. Leaving the Network tab is leaving
    /// its lookup address field: the address typed there is committed, as
    /// on a focus loss. The tab click is the frame's one event, so the
    /// field's own commit of that frame never arrives.
    fn switch_tab(&mut self, tab: SettingsTab) -> Option<Effect> {
        let left_network = self.settings_tab == SettingsTab::Network && tab != SettingsTab::Network;
        self.settings_tab = tab;
        if !left_network {
            return None;
        }
        let commit = NetEvent::PublicIpUrl {
            text: self.network.public_ip_url_text().to_string(),
            commit: true,
        };
        // Only the field that had the focus can hold uncommitted text.
        let ntp = NetEvent::Time(crate::timeband::TimeEvent::NtpText {
            text: self.network.time().ntp_text().to_string(),
            commit: true,
        });
        let name = NetEvent::Share(crate::share_state::ShareEvent::NameText {
            text: self.network.share().name_text().to_string(),
            commit: true,
        });
        let r = [commit, ntp, name]
            .into_iter()
            .find_map(|e| self.network.event(e, false))?;
        self.net_request(r)
    }

    /// A WireGuard job ended: a logout that waited for it goes on.
    fn after_wg(&mut self, now: Instant) -> Option<Effect> {
        match self.logout {
            Some(Logout::WaitSave) if !self.save.running => self.logout_after_jobs(now),
            _ => None,
        }
    }

    /// Start a time save, or keep it for when the running one ends; a
    /// later one replaces it, as for the public IP settings.
    fn write_time(&mut self, cfg: crate::config::TimeCfg) -> Option<Effect> {
        self.network.time_mut().set_busy(true);
        if self.time_running.is_some() {
            self.time_next = Some(cfg);
            return None;
        }
        self.time_running = Some(cfg.clone());
        Some(Effect::Start(Job::TimeSave(cfg)))
    }

    /// Start a public IP write, or keep it for when the running one ends;
    /// a later one replaces it. Two writes at once could end in either
    /// order, and the older click would stay in the file.
    fn write_public_ip(&mut self, prefs: crate::publicip::PublicIpPrefs) -> Option<Effect> {
        if self.public_ip_running.is_some() {
            self.public_ip_next = Some(prefs);
            return None;
        }
        self.public_ip_running = Some(prefs.clone());
        Some(Effect::Start(Job::PublicIpSave(prefs)))
    }

    fn net_request(&mut self, r: NetRequest) -> Option<Effect> {
        let job = match r {
            NetRequest::Load => Job::NetLoad,
            NetRequest::Status => Job::NetStatus,
            NetRequest::Scan => Job::NetScan,
            NetRequest::Apply(change) => Job::NetApply { change },
            NetRequest::TakeOver(which) => Job::NetTakeOver { which },
            NetRequest::SavePublicIp(prefs) => return self.write_public_ip(prefs),
            NetRequest::SaveTime(cfg) => return self.write_time(cfg),
            NetRequest::SaveShare(cfg) => return Some(Effect::Share(cfg)),
            NetRequest::Wireguard(r) => {
                self.wg_running = true;
                match r {
                    crate::wgband::WgRequest::Save {
                        text,
                        store_enabled,
                        apply,
                    } => Job::WgSave {
                        text,
                        store_enabled,
                        apply,
                    },
                    crate::wgband::WgRequest::Switch(on) => Job::WgSwitch(on),
                }
            }
        };
        Some(Effect::Start(job))
    }

    fn mon_request(r: MonRequest) -> Effect {
        Effect::Start(match r {
            MonRequest::Load => Job::MonLoad,
            MonRequest::Apply {
                profiles,
                menu_output,
                prev,
            } => Job::MonApply {
                profiles,
                menu_output,
                prev,
            },
            MonRequest::Keep { profiles } => Job::MonKeep { profiles },
            MonRequest::Revert => Job::MonRevert,
            MonRequest::TakeOver { heads } => Job::MonTakeOver { heads },
        })
    }

    /// The compositor reported the monitors.
    pub fn heads_changed(&mut self, heads: Vec<crate::heads::Head>) -> Option<Effect> {
        self.monitors.heads_changed(heads).map(Menu::mon_request)
    }

    /// Something on the monitor part of the Screen tab.
    pub fn monitors_event(&mut self, e: MonEvent, now: Instant) -> Option<Effect> {
        if self.logout.is_some() {
            return None;
        }
        self.monitors.event(e, now).map(Menu::mon_request)
    }

    /// A ThinLinc client runs; the Screen tab says so.
    fn thinlinc_running(&self) -> bool {
        self.jobs
            .iter()
            .any(|j| self.job_client(j) == Some(crate::remote::Client::ThinLinc))
    }

    /// The ThinLinc and OxuLnk jobs whose process group is known.
    pub fn remote_sessions(&self) -> Vec<crate::remote::Session> {
        self.jobs
            .iter()
            .filter_map(|j| {
                let client = self.job_client(j)?;
                Some(crate::remote::Session { client, pgid: j.pgid? })
            })
            .collect()
    }

    /// The remote desktop client a job runs, by its tile's add-on id.
    fn job_client(&self, j: &Running) -> Option<crate::remote::Client> {
        crate::remote::client_of_tile(addon_id(self.tiles.get(j.tile)?))
    }

    /// A ThinLinc or OxuLnk session runs: an Apply may cut it off.
    fn remote_running(&self) -> bool {
        self.jobs.iter().any(|j| self.job_client(j).is_some())
    }

    /// An Apply or a take-over changed the home: save it. While the
    /// end-of-session question is up the logout save follows, unless the
    /// person stays: then this one is owed.
    fn net_changed_home(&mut self) -> Option<Effect> {
        if self.logout.is_some() && !self.restore_failed {
            self.deferred_save = true;
            return None;
        }
        self.save_after_change()
    }

    /// This boot's home directory was not restored.
    pub fn restore_failed(&self) -> bool {
        self.restore_failed
    }

    /// Whether this machine booted from a stick.
    pub fn usb_boot(&self) -> bool {
        self.usb_boot
    }

    /// The release this machine runs, from `/etc/thinfloe/version`.
    pub fn set_installed(&mut self, v: Option<String>) {
        self.upgrade.installed = v;
    }

    /// The header's host name and version, for the This machine tab.
    pub fn set_header(&mut self, h: Header) {
        self.header = h;
    }

    /// The This machine tab's panels at `now`: the machine's facts, the
    /// installed add-ons (left out without one), the network and the
    /// graphics, as their tabs show them. The machine's panel says
    /// "Reading…" until its facts are read; the others show meanwhile.
    pub fn machine_panels(&self, now: Instant) -> Vec<Panel> {
        let row = |(label, value): (String, String)| Line::Row { label, value };
        let machine = match self.machine.facts() {
            Some(facts) => crate::machine::rows(facts, self.machine.uptime_at(now), &self.header, self.usb_boot)
                .into_iter()
                .map(row)
                .collect(),
            None => vec![Line::note("Reading…")],
        };
        // In tile order, as the Packages tab lists them.
        let addons: Vec<Line> = self
            .tiles
            .iter()
            .filter(|t| t.addon)
            .filter_map(|t| {
                let id = addon_id(t);
                let s = self.addons().iter().find(|a| a.id == id && a.present())?;
                Some(row((t.name.clone(), s.installed.clone()?)))
            })
            .collect();
        let net = &self.network;
        let mut panels = vec![Panel {
            title: crate::machine::TITLE,
            lines: machine,
        }];
        if !addons.is_empty() {
            panels.push(Panel {
                title: crate::machine::ADDONS_TITLE,
                lines: addons,
            });
        }
        panels.push(Panel {
            title: "Network",
            lines: crate::nettab::info_lines(net.ifaces(), net.details(), net.status_known(), net.status_error()),
        });
        panels.push(Panel {
            title: "Graphics",
            lines: crate::graphics::info_lines(self.graphics.as_ref()),
        });
        panels
    }

    /// A newer release than the installed one, when both are known.
    fn update_available(&self) -> Option<&str> {
        crate::release::update_available(&self.upgrade.release, self.upgrade.installed.as_deref())
    }

    /// A click on the FloeStore screen.
    pub fn store_event(&mut self, e: StoreEvent, now: Instant) -> Option<Effect> {
        if self.dialog() || !self.store_open {
            return None;
        }
        match e {
            StoreEvent::Back => self.upgrade_request(Request::Leave, now),
            StoreEvent::Tab(tab) => {
                self.store_tab = tab;
                None
            }
            StoreEvent::Upgrade(e) => self.upgrade_event(e, now),
            StoreEvent::Apps(e) => self.apps_event(e),
        }
    }

    /// A click on the Apps tab of FloeStore.
    fn apps_event(&mut self, event: AppsEvent) -> Option<Effect> {
        if self.logout.is_some() || self.store_tab != StoreTab::Apps {
            return None;
        }
        let (verb, id) = match event {
            // No ids: the tool then checks only the sources it may check by
            // itself. With ids it would also store what a manual-only source
            // offers, and the next boot would install that unattended.
            AppsEvent::CheckNow if self.checking() => return None,
            AppsEvent::CheckNow => return self.start_addon(vec!["check".into()]),
            AppsEvent::Tick { id, on: true } | AppsEvent::InstallNow(id) => ("install", id),
            AppsEvent::Tick { id, on: false } => ("remove", id),
            AppsEvent::UpdateNow(id) => ("update", id),
        };
        if !self.is_addon(&id) || self.addon_busy(&id) {
            return None;
        }
        self.start_addon(vec![verb.into(), id])
    }

    /// A click on the ThinFloe tab of FloeStore. On netboot the tab only
    /// says where the system comes from.
    pub fn upgrade_event(&mut self, e: UpgradeEvent, now: Instant) -> Option<Effect> {
        if self.dialog() || !self.store_open || self.store_tab != StoreTab::ThinFloe || !self.usb_boot {
            return None;
        }
        let r = self.upgrade.event(e, self.restore_failed, now)?;
        self.upgrade_request(r, now)
    }

    fn upgrade_request(&mut self, r: Request, now: Instant) -> Option<Effect> {
        match r {
            Request::Check { source } => Some(Effect::Start(Job::UpgradeCheck { source })),
            Request::Drives { all } => Some(Effect::Start(Job::Drives { all })),
            Request::Contents { device, id } => Some(Effect::Start(Job::UpgradeContents { device, id })),
            Request::Write { args } => Some(Effect::Start(Job::UpgradeWrite { args })),
            Request::Notes { from, to, only } => Some(Effect::Start(Job::UpgradeNotes { from, to, only })),
            // Not known yet: the signal goes out with UpgradeStarted.
            Request::Stop => self.upgrade.pgid().map(|p| Effect::Signal(vec![p], Signal::Term)),
            Request::Restart => self.begin_ending(Action::Reboot, now),
            Request::Leave => {
                self.store_open = false;
                self.offer_retry();
                None
            }
        }
    }

    /// The root jobs that run, for the end-of-session dialog: the add-on
    /// jobs, then the stick write, then a network Apply.
    pub fn root_jobs(&self) -> Vec<String> {
        let mut v = self.addon_jobs();
        v.extend(self.upgrade.job_name());
        if self.network.applying() {
            v.push(NET_APPLYING.to_string());
        }
        if let Some(target) = &self.eject.running {
            v.push(format!("Ejecting {}", self.eject_name(target)));
        }
        v
    }

    /// No add-on job, no stick write, no network Apply and no eject the
    /// person started runs.
    fn root_idle(&self) -> bool {
        self.addon_runs.is_empty()
            && !self.upgrade.writing()
            && !self.network.applying()
            && self.eject.running.is_none()
    }

    /// The known process groups of the root jobs.
    fn root_pgids(&self) -> Vec<i32> {
        self.addon_runs
            .iter()
            .filter_map(|a| a.pgid)
            .chain(self.upgrade.pgid())
            .chain(self.network.pgid())
            .collect()
    }

    /// The second line of the FloeStore tile while a newer release is out,
    /// "4.12.33 available", the version as the release names it; it stands
    /// in for the tile's comment.
    pub fn release_note(&self, index: usize) -> Option<String> {
        if self.tiles.get(index)?.action != Action::Upgrade {
            return None;
        }
        Some(format!("{} available", self.update_available()?))
    }

    /// Where the add-ons offered a retry in this boot are remembered.
    pub fn set_retry_marker(&mut self, marker: RetryMarker) {
        self.retry_marker = marker;
    }

    /// The status line of the add-on a tile belongs to.
    fn addon_of(&self, index: usize) -> Option<&AddonStatus> {
        let tile = self.tiles.get(index).filter(|t| t.addon)?;
        let id = addon_id(tile);
        self.addons.iter().find(|a| a.id == id)
    }

    pub fn addons(&self) -> &[AddonStatus] {
        &self.addons
    }

    /// Whether a check of every add-on runs.
    pub fn checking(&self) -> bool {
        self.addon_runs.iter().any(|a| a.args == ["check"])
    }

    /// Whether an add-on job for `id` runs, or a check of every add-on.
    pub fn addon_busy(&self, id: &str) -> bool {
        self.checking() || self.addon_runs.iter().any(|a| a.args.iter().skip(1).any(|x| x == id))
    }

    /// Whether thinfloe-addon takes the add-on of this tile. It refuses an
    /// id `valid_id` refuses, and one that differs from another add-on's
    /// only in case, since both would share one directory on the vfat ESP:
    /// shipped tiles win, then the user's in file-name order.
    pub fn addon_usable(&self, index: usize) -> bool {
        let Some(t) = self.tiles.get(index).filter(|t| t.addon) else {
            return false;
        };
        let id = addon_id(t);
        fn rank(t: &Tile) -> (bool, &str) {
            (t.origin == Origin::User, &t.file)
        }
        valid_id(id)
            && !self
                .tiles
                .iter()
                .any(|o| o.addon && valid_id(addon_id(o)) && rank(o) < rank(t) && addon_id(o).eq_ignore_ascii_case(id))
    }

    fn is_addon(&self, id: &str) -> bool {
        (0..self.tiles.len()).any(|i| self.addon_usable(i) && addon_id(&self.tiles[i]) == id)
    }

    /// What each running add-on job does, by the add-on's name, for the
    /// end-of-session dialog.
    pub fn addon_jobs(&self) -> Vec<String> {
        let name = |id: &str| {
            self.tiles
                .iter()
                .find(|t| t.addon && addon_id(t) == id)
                .map_or(id, |t| t.name.as_str())
                .to_string()
        };
        self.addon_runs
            .iter()
            .map(|a| match a.args.as_slice() {
                [verb, id] if verb == "install" => format!("Installing {}", name(id)),
                [verb, id] if verb == "update" => format!("Updating {}", name(id)),
                [verb, id] if verb == "remove" => format!("Removing {}", name(id)),
                _ => "Checking the add-ons".to_string(),
            })
            .collect()
    }

    /// Take the status layout, as read from its file (at the start and on
    /// every change). Each line of the file that was skipped or changed
    /// opens the log as a warning, once: the same file read again (the
    /// menu's own write fires the watch too) logs nothing new. Nothing is
    /// written here, so a refused file stays as it is until the person
    /// changes something.
    pub fn set_status_layout(&mut self, layout: crate::status::layout::Layout) {
        // A re-read while the Status tab writes would show an older file
        // than what is on screen, and a click then would build on it.
        if self.status_writing {
            return;
        }
        use crate::status::layout::note_key;
        // Keyed without the line number: the menu's rewrite of a hand-edited
        // file renumbers the lines.
        let seen: Vec<String> = self.status.layout.notes.iter().map(|n| note_key(n)).collect();
        for note in &layout.notes {
            if !seen.contains(&note_key(note)) {
                self.log.note(Kind::Warn, note.clone());
            }
        }
        self.status = crate::status::Area { layout };
    }

    /// Write the layout as it stands: every element, shown or hidden, and
    /// the lines of unknown ids. From here on the file is the menu's.
    pub fn save_status(&mut self) -> Option<Effect> {
        // The notes stay: the re-read of this write repeats those about
        // unknown ids, at the line numbers of the rewritten file, and
        // `set_status_layout` compares them without the number, so they do
        // not open the log again.
        let layout = &mut self.status.layout;
        layout.refused = false;
        let text = crate::status::layout::to_text(layout);
        self.write_status(Some(text))
    }

    /// Start a write of the status file, or keep it for when the running
    /// one ends; a later one replaces it.
    fn write_status(&mut self, text: Option<String>) -> Option<Effect> {
        if self.status_writing {
            self.status_next = Some(text);
            return None;
        }
        self.status_writing = true;
        Some(Effect::Start(Job::StatusSave(text)))
    }

    /// A change on the Status tab: taken at once and written. `Reset`
    /// removes the `lines` key from `[status]`, so the shipped list counts again.
    pub fn status_event(&mut self, event: StatusEvent) -> Option<Effect> {
        if event == StatusEvent::Reset {
            self.status = crate::status::Area::shipped();
            return self.write_status(None);
        }
        if !crate::statustab::apply(&mut self.status.layout, &event) {
            return None;
        }
        self.save_status()
    }

    /// The frame's time and the machine's zone, for the clock element.
    pub fn set_clock(&mut self, wall: std::time::SystemTime, zone: jiff::tz::TimeZone) {
        self.wall = Some(wall);
        self.zone = zone;
    }

    /// What the status elements draw from.
    pub fn status_sources(&self) -> crate::status::Data<'_> {
        crate::status::Data {
            battery: &self.battery,
            battery_since: self.battery_since,
            network: self.netstat.as_ref(),
            hardware: self.hardware.as_ref(),
            wall: self.wall,
            zone: Some(&self.zone),
            // The switch decides at once: an answer from before it went off
            // is not shown while the thread has yet to clear it.
            public_ip: self.public_ip.as_ref().filter(|_| self.network.public_ip().on),
            probe: self.probe.as_ref(),
            vpn_setup: self.vpn_setup,
            remote: self.remote.as_ref(),
        }
    }

    /// Take the public IP lookup's answer.
    pub fn set_public_ip(&mut self, answer: Option<crate::publicip::Answer>) {
        self.public_ip = answer;
    }

    /// Take the VPN probe's copy and what is known of the set-up.
    pub fn set_probe(&mut self, snap: Option<crate::probe::Snapshot>, setup: crate::probe::VpnSetup) {
        self.probe = snap;
        self.vpn_setup = setup;
    }

    /// Take the remote desktop tracker's copy.
    pub fn set_remote(&mut self, snap: Option<crate::remote::Snapshot>) {
        self.remote = snap;
    }

    /// The VPN probe's last copy.
    pub fn probe(&self) -> Option<&crate::probe::Snapshot> {
        self.probe.as_ref()
    }

    /// The Settings screen shows the Network tab (its VPN band wants the
    /// probe).
    pub fn network_tab_open(&self) -> bool {
        self.logout.is_none() && self.settings_open && self.settings_tab == SettingsTab::Network
    }

    /// Take the hardware sampler's copy.
    pub fn set_hardware(&mut self, snap: crate::hardware::Snapshot) {
        self.hardware = Some(snap);
    }

    /// Take the network sampler's copy.
    pub fn set_network(&mut self, snap: crate::netstat::Snapshot) {
        self.netstat = Some(snap);
    }

    /// Take the devices the battery file lists now.
    pub fn set_battery(&mut self, devices: Vec<crate::battery::Device>, now: Instant) {
        self.battery = devices;
        self.battery_since = Some(now);
    }

    fn start_addon(&mut self, args: Vec<String>) -> Option<Effect> {
        self.addon_runs.push(AddonRun {
            args: args.clone(),
            pgid: None,
        });
        Some(Effect::Start(Job::Addon { args }))
    }

    /// Close the Settings window: what was not applied goes with it. A
    /// running network change keeps its job.
    fn close_settings(&mut self) {
        if self.network.drop_draft() {
            self.log.note(Kind::Warn, NET_DROPPED);
        }
        self.settings_open = false;
    }

    /// Which windows beside the grid the state asks for.
    pub fn windows_wanted(&self) -> Wanted {
        Wanted {
            settings: self.settings_open,
            store: self.store_open,
            dialog: self.logout.is_some() || self.eject.panel_open,
        }
    }

    /// A click on the Settings screen.
    pub fn settings(&mut self, event: SettingsEvent) -> Option<Effect> {
        if self.logout.is_some() || !self.settings_open {
            return None;
        }
        // The migration failed this boot: Network, Screen, Keyboard and Status show the
        // old state and take no change (their bodies are disabled, too).
        if self.config_notes.legacy.is_some()
            && matches!(
                event,
                SettingsEvent::IdleTimeout(_)
                    | SettingsEvent::Network(_)
                    | SettingsEvent::Monitors(_)
                    | SettingsEvent::Deskflow(_)
                    | SettingsEvent::Status(_)
                    | SettingsEvent::Keyboard(_)
                    | SettingsEvent::Sound(_)
                    | SettingsEvent::DismissReport
            )
        {
            return None;
        }
        match event {
            SettingsEvent::Back => {
                self.close_settings();
                self.offer_retry();
                None
            }
            SettingsEvent::Tab(tab) => self.switch_tab(tab),
            SettingsEvent::TabAfterUrl(tab, e) => {
                // At most one of the two starts a write; a second queues.
                let first = self.network.event(e, false).and_then(|r| self.net_request(r));
                let second = self.switch_tab(tab);
                first.or(second)
            }
            SettingsEvent::IdleTimeout(idle) => (idle != self.screen_tab.idle).then_some(Effect::WriteScreen { idle }),
            SettingsEvent::Network(e) => {
                let r = self.network.event(e, self.remote_running())?;
                self.net_request(r)
            }
            SettingsEvent::Monitors(e) => {
                // One Screen dialog at a time.
                if matches!(e, crate::monitors::MonEvent::Select(_)) {
                    crate::deskflowtab::apply(&mut self.deskflow, crate::deskflowtab::DeskflowEvent::CloseDialog);
                }
                self.monitors_event(e, Instant::now())
            }
            SettingsEvent::Deskflow(e) => {
                use crate::deskflowtab::DeskflowEvent;
                if matches!(
                    e,
                    DeskflowEvent::Select(_) | DeskflowEvent::Attach { .. } | DeskflowEvent::ShowFingerprint
                ) {
                    self.monitors_event(crate::monitors::MonEvent::CloseDialog, Instant::now());
                }
                crate::deskflowtab::apply(&mut self.deskflow, e).map(Effect::Deskflow)
            }
            SettingsEvent::Status(e) => self.status_event(e),
            SettingsEvent::Keyboard(e) => {
                let kb = self.keyboard.event(e)?;
                Some(Effect::Start(Job::KeyboardApply(kb)))
            }
            SettingsEvent::Sound(e) => self.sound.event(e, Instant::now()).map(Effect::Osd),
            SettingsEvent::MachineCopy => {
                // Nothing to copy before the machine's facts are read.
                if self.machine.facts().is_none() || !self.machine.start_copy() {
                    return None;
                }
                let panels = self.machine_panels(Instant::now());
                Some(Effect::Start(Job::Copy(crate::infopanel::text(&panels))))
            }
            SettingsEvent::DismissReport => self
                .config_notes
                .report
                .is_some()
                .then_some(Effect::Start(Job::DismissReport)),
        }
    }

    /// Put up the retry question for the first ticked add-on without a copy
    /// whose install or check failed and that was not offered in this boot.
    /// The grid draws the question, and so does FloeStore while it is open
    /// (it covers the grid's copy); an answer in either window answers it.
    /// No window opens for it. It holds back the clicks of the windows that
    /// draw it, never those of Settings.
    fn offer_retry(&mut self) {
        if self.retry_held || self.retry.is_some() || self.logout.is_some() {
            return;
        }
        let failed: Vec<Retry> = self
            .tiles
            .iter()
            .filter(|t| t.addon)
            .filter_map(|t| {
                let id = addon_id(t);
                let s = self.addons.iter().find(|a| a.id == id)?;
                let failed = matches!(s.state, AddonState::Failed | AddonState::InstallFailed);
                (s.ticked && failed && s.installed.is_none() && !self.addon_busy(id) && !self.retry_marker.seen(id))
                    .then(|| Retry {
                        id: id.to_string(),
                        name: t.name.clone(),
                        message: s.message.clone(),
                    })
            })
            .collect();
        if let Some(r) = failed.into_iter().next() {
            self.retry_marker.record(&r.id);
            self.retry = Some(r);
        }
    }

    /// Hold back the retry question, or offer it now that it is let go.
    pub fn hold_retry(&mut self, held: bool) {
        self.retry_held = held;
        self.offer_retry();
    }

    pub fn retry_held(&self) -> bool {
        self.retry_held
    }

    /// Retry or Later in the retry dialog.
    pub fn answer_retry(&mut self, retry: bool) -> Option<Effect> {
        let r = self.retry.take()?;
        let effect = if retry && !self.addon_busy(&r.id) {
            self.start_addon(vec!["install".into(), r.id])
        } else {
            None
        };
        self.offer_retry();
        effect
    }

    /// Whether the grid draws the tile. An add-on tile is drawn while its
    /// add-on has a copy on this machine, a failed check included.
    pub fn visible(&self, index: usize) -> bool {
        match self.tiles.get(index) {
            Some(t) if t.addon => self.addon_of(index).is_some_and(AddonStatus::present),
            Some(t) if t.action == Action::Eject => !self.removable.is_empty(),
            Some(_) => true,
            None => false,
        }
    }

    /// The indices of the tiles the grid draws, in order.
    pub fn visible_tiles(&self) -> Vec<usize> {
        (0..self.tiles.len()).filter(|&i| self.visible(i)).collect()
    }

    /// Take a new status. Returns the add-on tiles whose installed version
    /// changed: their program and icon may have appeared or gone.
    pub fn set_addons(&mut self, status: Vec<AddonStatus>) -> Vec<usize> {
        let before: Vec<Option<String>> = (0..self.tiles.len())
            .map(|i| self.addon_of(i).and_then(|a| a.installed.clone()))
            .collect();
        self.addons = status;
        let changed = (0..self.tiles.len())
            .filter(|&i| self.tiles[i].addon && before[i] != self.addon_of(i).and_then(|a| a.installed.clone()))
            .collect();
        self.offer_retry();
        changed
    }

    /// Look again for the programs of the add-on tiles: they are installed
    /// while the menu runs. An add-on tile has no other reason to be
    /// disabled than its program.
    pub fn refresh_programs(&mut self, path: &std::ffi::OsStr) {
        for t in self.tiles.iter_mut().filter(|t| t.addon && t.action == Action::Run) {
            t.problem = None;
            crate::tiles::mark_missing_programs(std::slice::from_mut(t), path);
        }
    }

    /// Whether a question is up that holds back the clicks of the grid and
    /// FloeStore: the end of the session, the Eject panel, the retry
    /// question and *Keep this arrangement?*. They keep drawing; only the
    /// window that shows the question takes an answer.
    pub fn dialog(&self) -> bool {
        self.logout.is_some() || self.retry.is_some() || self.monitors.question_up() || self.eject.panel_open
    }

    /// Whether *Keep this arrangement?* is the one question up.
    fn only_keep_question(&self) -> bool {
        self.monitors.question_up() && self.logout.is_none() && self.retry.is_none() && !self.eject.panel_open
    }

    /// Whether input is dropped before egui sees it.
    pub fn refuses_input(&self) -> bool {
        self.logout.as_ref().is_some_and(Logout::refuses_input)
    }

    /// The tile whose program is the window's `app_id`, case-insensitively:
    /// its icon stands for the window on the strip.
    pub fn tile_for_app(&self, app_id: &str) -> Option<usize> {
        if app_id.is_empty() {
            return None;
        }
        self.tiles.iter().position(|t| {
            t.action == Action::Run
                && t.argv.first().is_some_and(|a| {
                    let name = a.rsplit('/').next().unwrap_or(a);
                    name.eq_ignore_ascii_case(app_id)
                })
        })
    }

    pub fn running(&self, tile: usize) -> usize {
        self.jobs.iter().filter(|j| j.tile == tile).count()
    }

    pub fn can_activate(&self, index: usize) -> bool {
        let Some(tile) = self.tiles.get(index) else {
            return false;
        };
        if !tile.usable() || !self.visible(index) {
            return false;
        }
        // *Keep this arrangement?* lives in Settings, which may be behind
        // another window or folded: its tile brings it back.
        if self.dialog() && !(tile.action == Action::Settings && self.only_keep_question()) {
            return false;
        }
        match tile.action {
            Action::Run => tile.multiple || self.running(index) == 0,
            Action::SaveHome => !self.save.running,
            Action::Logout | Action::Reboot | Action::Poweroff | Action::Settings => true,
            Action::Eject => self.eject.running.is_none(),
            // While a write runs, pressing it shows the progress.
            Action::Upgrade => true,
        }
    }

    /// Whether the tile is at work: a copy of its program runs, or, for
    /// the save tile, a save, or, for the FloeStore tile, a stick write.
    pub fn active(&self, index: usize) -> bool {
        let action = self.tiles.get(index).map(|t| t.action);
        self.running(index) > 0
            || (action == Some(Action::SaveHome) && self.save.running)
            || (action == Some(Action::Upgrade) && self.upgrade.writing())
            || (action == Some(Action::Eject) && self.eject.running.is_some())
    }

    /// Whether an add-on update waits for the next boot, independent of
    /// whether a copy runs now. The FloeStore tile has its `release_note`
    /// instead.
    pub fn pending_update(&self, index: usize) -> bool {
        self.addon_of(index).is_some_and(|a| a.state == AddonState::Pending)
    }

    /// A click on a tile's update mark: FloeStore at Apps, where the
    /// update is applied; an open FloeStore is switched to Apps and raised.
    /// Not under a dialog.
    pub fn open_packages(&mut self, now: Instant) -> Option<Effect> {
        if self.dialog() {
            return None;
        }
        self.open_store(Some(StoreTab::Apps), now)
    }

    /// Show FloeStore at `tab`, or at the tab `first_store_tab` picks. On a
    /// stick the ThinFloe tab's release check and drive poll start.
    /// An open FloeStore only changes tab (when asked) and is raised.
    fn open_store(&mut self, tab: Option<StoreTab>, now: Instant) -> Option<Effect> {
        if self.store_open {
            if let Some(tab) = tab {
                self.store_tab = tab;
            }
            return Some(Effect::Raise(WinKind::FloeStore));
        }
        self.store_open = true;
        self.store_tab = tab.unwrap_or_else(|| self.first_store_tab());
        if !self.usb_boot {
            return None;
        }
        let r = self.upgrade.open(now)?;
        self.upgrade_request(r, now)
    }

    /// ThinFloe, unless no newer release is known and an add-on update
    /// waits: then Apps, where it is applied.
    fn first_store_tab(&self) -> StoreTab {
        let app_update = (0..self.tiles.len()).any(|i| self.pending_update(i));
        if self.update_available().is_none() && app_update {
            StoreTab::Apps
        } else {
            StoreTab::ThinFloe
        }
    }

    /// Open Settings at the Network tab, or raise it when it is open.
    fn show_settings(&mut self) -> Option<Effect> {
        if self.settings_open {
            return Some(Effect::Raise(WinKind::Settings));
        }
        self.settings_open = true;
        self.settings_tab = SettingsTab::Network;
        None
    }

    pub fn activate(&mut self, index: usize, now: Instant) -> Option<Effect> {
        if !self.can_activate(index) {
            return None;
        }
        let tile = self.tiles[index].clone();
        match tile.action {
            Action::Run => {
                let id = self.next_id;
                self.next_id += 1;
                self.log.note(Kind::Event, format!("{} started.", tile.name));
                self.jobs.push(Running {
                    id,
                    tile: index,
                    name: tile.name.clone(),
                    pgid: None,
                });
                self.monitors.set_thinlinc(self.thinlinc_running());
                Some(Effect::Start(Job::Run {
                    id,
                    name: tile.name.clone(),
                    argv: crate::tiles::command_line(&tile),
                }))
            }
            Action::SaveHome => self.request_save(),
            Action::Settings => self.show_settings(),
            Action::Upgrade => self.open_store(None, now),
            Action::Eject => match self.removable.as_slice() {
                [only] => {
                    let disk = only.disk.clone();
                    self.start_eject(disk)
                }
                [] => None,
                _ => {
                    self.eject.panel_open = true;
                    self.eject.message = None;
                    None
                }
            },
            Action::Logout | Action::Reboot | Action::Poweroff => self.begin_ending(tile.action, now),
        }
    }

    /// Take the sticks the helper's file lists now. With none left there is
    /// nothing for the panel to show.
    pub fn set_removable(&mut self, sticks: Vec<crate::removable::Stick>) {
        self.removable = sticks;
        if self.removable.is_empty() {
            self.eject.panel_open = false;
        }
    }

    /// What the person did in the Eject panel.
    pub fn eject_event(&mut self, event: EjectEvent) -> Option<Effect> {
        match event {
            EjectEvent::Close => {
                self.eject.panel_open = false;
                self.eject.message = None;
                None
            }
            EjectEvent::One(disk) => self.start_eject(disk),
            EjectEvent::All => self.start_eject("all".to_string()),
        }
    }

    /// Ask the helper to release `target`: a disk the file lists, or `all`.
    /// One eject runs at a time.
    fn start_eject(&mut self, target: String) -> Option<Effect> {
        if self.eject.running.is_some() || self.removable.is_empty() {
            return None;
        }
        if target != "all" && !self.removable.iter().any(|s| s.disk == target) {
            return None;
        }
        self.eject.known = self
            .removable
            .iter()
            .map(|s| (s.disk.clone(), s.label().to_string(), s.kind))
            .collect();
        let what = self.eject_name(&target);
        self.log.note(Kind::Event, format!("Ejecting {what}."));
        self.eject.running = Some(target.clone());
        self.eject.message = None;
        Some(Effect::Start(Job::Eject { target }))
    }

    /// How the messages call `target`: the stick's first name, or each
    /// kind of "all" ("the sticks", "the stick and the card").
    fn eject_name(&self, target: &str) -> String {
        if target == "all" {
            let (sticks, cards) = self.kinds_of(target);
            return crate::removable::the_kinds(sticks, cards);
        }
        self.removable
            .iter()
            .find(|s| s.disk == target)
            .map(|s| s.label().to_string())
            .or_else(|| {
                self.eject
                    .known
                    .iter()
                    .find(|(d, _, _)| d == target)
                    .map(|(_, n, _)| n.clone())
            })
            .unwrap_or_else(|| target.to_string())
    }

    /// The helper ended. The message stays in the panel and in the log.
    pub fn eject_finished(&mut self, target: &str, r: crate::jobs::EjectResult, now: Instant) -> Option<Effect> {
        use crate::jobs::EjectResult;
        let done = matches!(r, EjectResult::Done);
        // One stick is called by its name even when "all" released it.
        let all = target == "all" && self.eject.known.len() != 1;
        let what = match self.eject.known.as_slice() {
            [(_, name, _)] if target == "all" => name.clone(),
            _ => self.eject_name(target),
        };
        let (sticks, cards) = self.kinds_of(target);
        let (kind, message) = match r {
            EjectResult::Done if all => (
                Kind::Event,
                format!("{} can be removed", crate::removable::counted(sticks, cards)),
            ),
            EjectResult::Done => (Kind::Event, format!("{what} can be removed")),
            EjectResult::Busy if all => (
                Kind::Warn,
                // The helper does not say which disk is busy.
                format!(
                    "{} is in use: close the files on it",
                    crate::removable::a_kind(sticks, cards)
                ),
            ),
            EjectResult::Busy => (Kind::Warn, format!("{what} is in use: close the files on it")),
            EjectResult::Failed(e) => (Kind::Warn, format!("Ejecting {what} failed: {e}")),
        };
        self.log.note(kind, format!("{message}."));
        self.eject.message = Some(message.clone());
        self.eject.running = None;
        self.eject.last = (sticks, cards);
        self.eject.known.clear();
        // The exit's release ended after EJECT_GRACE had put up "takes too
        // long": the dialog now says how it ended, and a release that
        // worked goes on to the exit the person chose.
        if matches!(self.logout, Some(Logout::Ejecting { .. } | Logout::EjectFailed { .. })) {
            // The eject of one disk ended first: the others still need theirs.
            if done && target != "all" && self.removable.iter().any(|s| s.disk != target) {
                return self.start_eject("all".to_string());
            }
            self.logout = Some(if done {
                Logout::Leaving {
                    until: now + LOGOUT_PAUSE,
                }
            } else {
                Logout::EjectFailed { message }
            });
            return None;
        }
        self.root_job_ended(now)
    }

    /// The names and kinds of the sticks and cards the exit flushes, for the dialog.
    fn flushing(&self) -> Vec<(&str, crate::removable::Kind)> {
        if self.eject.known.is_empty() {
            self.removable.iter().map(|s| (s.label(), s.kind)).collect()
        } else {
            self.eject.known.iter().map(|(_, n, k)| (n.as_str(), *k)).collect()
        }
    }

    pub fn flushing_names(&self) -> String {
        let names: Vec<&str> = self.flushing().into_iter().map(|(n, _)| n).collect();
        names.join(", ")
    }

    /// The flushed ones as the subject of a sentence: "The stick is",
    /// "The sticks are", "The stick and the card are".
    pub fn flushing_subject(&self) -> String {
        let (sticks, cards) = self.flushing_kinds();
        crate::removable::subject(sticks, cards)
    }

    /// What may have been left unreleased: "A stick", "A card", "A stick or card".
    pub fn flushing_noun(&self) -> &'static str {
        let (sticks, cards) = self.flushing_kinds();
        crate::removable::a_kind(sticks, cards)
    }

    /// What the running eject is about, for the panel: a stick's name or
    /// each kind of "all"; None while none runs.
    pub fn ejecting_what(&self) -> Option<String> {
        self.eject.running.as_deref().map(|t| self.eject_name(t))
    }

    /// How many sticks and how many cards the exit flushes: those of the
    /// eject that runs, else those still listed, else those of the last eject.
    fn flushing_kinds(&self) -> (usize, usize) {
        if self.eject.known.is_empty() && self.removable.is_empty() {
            return self.eject.last;
        }
        crate::removable::tally(self.flushing().into_iter().map(|(_, k)| k))
    }

    /// How many sticks and cards the running eject is about; none while
    /// none runs.
    pub fn ejecting_kinds(&self) -> (usize, usize) {
        self.eject.running.as_deref().map_or((0, 0), |t| self.kinds_of(t))
    }

    /// How many sticks and cards `target` is about: every disk known when
    /// the eject began for "all", else only the target's (`known` lists them all).
    fn kinds_of(&self, target: &str) -> (usize, usize) {
        crate::removable::tally(
            self.eject
                .known
                .iter()
                .filter(|(d, _, _)| target == "all" || d == target)
                .map(|(_, _, k)| *k),
        )
    }

    /// Restart and Power off release the sticks before they exit.
    fn flushes(&self) -> bool {
        matches!(self.ending, Action::Reboot | Action::Poweroff) && !self.removable.is_empty()
    }

    /// The home is saved (or the person goes on anyway): Restart and Power
    /// off first release the sticks, so what is cached reaches them; Log
    /// out leaves the machine running and does not.
    fn after_save(&mut self, now: Instant) -> Option<Effect> {
        if !self.flushes() {
            return self.leave(now);
        }
        self.logout = Some(Logout::Ejecting { since: now });
        // A user eject still running ends the step by itself.
        self.start_eject("all".to_string())
    }

    fn leave(&mut self, now: Instant) -> Option<Effect> {
        self.logout = Some(Logout::Leaving {
            until: now + LOGOUT_PAUSE,
        });
        None
    }

    /// Log out, Restart or Power off: ask while programs or root jobs run,
    /// else save at once.
    fn begin_ending(&mut self, action: Action, now: Instant) -> Option<Effect> {
        self.ending = action;
        self.close_settings();
        self.store_open = false;
        if self.jobs.is_empty() && self.root_idle() {
            self.logout_after_jobs(now)
        } else {
            self.logout = Some(Logout::Confirm);
            None
        }
    }

    /// The screen file was written, or could not be. `signalled` says the
    /// running session took the new timeout; else it waits for the next.
    /// The file lives in the home directory, so a change is saved.
    /// Called in the same `apply` as the effect, so no logout can have
    /// begun in between; hence no logout guard here.
    pub fn screen_written(&mut self, result: Result<ScreenTab, String>, signalled: bool) -> Option<Effect> {
        let tab = match result {
            Ok(tab) => tab,
            Err(message) => {
                self.log.note(Kind::Warn, message.clone());
                self.screen_tab.error = Some(message);
                return None;
            }
        };
        let text = match tab.idle {
            0 => "Screen never turns off.".to_string(),
            n => format!("Screen turns off after {}.", screentab::label(n)),
        };
        self.screen_tab = ScreenTab { error: None, ..tab };
        self.log.note(Kind::Event, text);
        if !signalled {
            self.log.note(Kind::Event, NEXT_SESSION);
        }
        self.save_after_change()
    }

    /// The `[deskflow]` write ended: `stored` is the table as the store
    /// holds it now, `error` why the write failed. `config.toml` lives in
    /// the home, so a change is saved, as `screen_written` does.
    pub fn deskflow_written(&mut self, stored: crate::config::DeskflowCfg, error: Option<String>) -> Option<Effect> {
        self.deskflow.cfg = stored;
        crate::deskflowtab::close_stale_dialogs(&mut self.deskflow);
        if let Some(message) = &error {
            self.log.note(Kind::Warn, message.clone());
        }
        let ok = error.is_none();
        self.deskflow.error = error;
        if ok { self.save_after_change() } else { None }
    }

    /// The `[share]` write ended, as `deskflow_written` for `[deskflow]`.
    pub fn share_written(&mut self, stored: crate::config::ShareCfg, error: Option<String>) -> Option<Effect> {
        if let Some(message) = &error {
            self.log.note(Kind::Warn, message.clone());
        }
        let ok = error.is_none();
        self.network.share_mut().written(stored, error);
        if ok { self.save_after_change() } else { None }
    }

    /// A command to the daemon was sent, or why not.
    pub fn deskflow_sent(&mut self, error: Option<String>) {
        self.deskflow.error = error;
    }

    /// A file of the home changed: save, or say why not.
    fn save_after_change(&mut self) -> Option<Effect> {
        if self.restore_failed {
            self.log.note(Kind::Warn, SaveOutcome::RestoreFailed.message());
            return None;
        }
        self.request_save()
    }

    /// Start a background save, or queue one more behind the running one.
    fn request_save(&mut self) -> Option<Effect> {
        if self.save.running {
            self.save.again = true;
            return None;
        }
        self.save.running = true;
        self.log.note(Kind::Event, SAVING);
        Some(Effect::Start(Job::Save))
    }

    /// The programs are gone: wait for the add-on jobs and the stick
    /// write, then go on.
    fn after_programs(&mut self, now: Instant) -> Option<Effect> {
        if self.root_idle() {
            return self.logout_after_jobs(now);
        }
        self.logout = Some(Logout::WaitAddons);
        None
    }

    /// The programs and add-on jobs are gone: wait for a background save,
    /// or save now.
    fn logout_after_jobs(&mut self, now: Instant) -> Option<Effect> {
        // The logout save covers a deferred Save-On-Exit.
        self.deferred_save = false;
        // A save that is refused anyway is not attempted: the person is
        // asked straight away.
        if self.restore_failed {
            let message = SaveOutcome::RestoreFailed.message();
            self.log.note(Kind::Warn, message.clone());
            self.logout = Some(Logout::Failed { message });
            return None;
        }
        if self.save.running
            || self.status_writing
            || self.public_ip_running.is_some()
            || self.time_running.is_some()
            || self.wg_running
        {
            // The logout save follows; a queued one would only repeat it.
            // A status layout or public IP write still running (or queued
            // behind one) ends first: the save started beside it and the
            // menu exited before the write reached the file, so the
            // archive kept the old setting.
            self.save.again = false;
            self.logout = Some(Logout::WaitSave);
            return None;
        }
        self.save.running = true;
        self.log.note(Kind::Event, SAVING);
        self.logout = Some(Logout::Saving { since: now });
        Some(Effect::Start(Job::Save))
    }

    /// An add-on job or the stick write ended: if it was the last thing the
    /// logout waited for, go on.
    fn root_job_ended(&mut self, now: Instant) -> Option<Effect> {
        let waiting = matches!(self.logout, Some(Logout::WaitAddons | Logout::StoppingAddons { .. }))
            || (self.logout == Some(Logout::Confirm) && self.jobs.is_empty());
        if waiting && self.root_idle() {
            return self.logout_after_jobs(now);
        }
        None
    }

    fn pgids(&self) -> Vec<i32> {
        self.jobs.iter().filter_map(|j| j.pgid).collect()
    }

    pub fn finished(&mut self, result: JobResult, now: Instant) -> Option<Effect> {
        match result {
            JobResult::Started { id, pgid } => {
                let job = self.jobs.iter_mut().find(|j| j.id == id)?;
                job.pgid = Some(pgid);
                // Stop was asked before this program's group was known.
                match self.logout {
                    Some(Logout::Stopping { killed, .. }) => {
                        let sig = if killed { Signal::Kill } else { Signal::Term };
                        Some(Effect::Signal(vec![pgid], sig))
                    }
                    _ => None,
                }
            }
            JobResult::Ran { id, status } => {
                let pos = self.jobs.iter().position(|j| j.id == id)?;
                let job = self.jobs.remove(pos);
                self.monitors.set_thinlinc(self.thinlinc_running());
                let (kind, text) = run_message(&job.name, &status);
                self.log.note(kind, text);
                if let Some(Logout::Stopping { .. }) = self.logout {
                    return if self.jobs.is_empty() {
                        self.after_programs(now)
                    } else {
                        None
                    };
                }
                // Log out was clicked and nothing is left to stop or wait
                // for: go on without asking. The logout save covers
                // Save-On-Exit.
                if self.logout == Some(Logout::Confirm) && self.jobs.is_empty() && self.root_idle() {
                    return self.logout_after_jobs(now);
                }
                if !self.tiles[job.tile].save_on_exit {
                    return None;
                }
                if self.restore_failed {
                    self.log.note(Kind::Warn, SaveOutcome::RestoreFailed.message());
                    return None;
                }
                // The question now waits only for an add-on job, and goes
                // on by itself when it ends: the logout save follows then.
                // Only Stay still needs this save.
                if self.logout == Some(Logout::Confirm) && self.jobs.is_empty() {
                    self.deferred_save = true;
                    return None;
                }
                self.request_save()
            }
            JobResult::UpgradeStarted { pgid } => {
                if !self.upgrade.writing() {
                    return None;
                }
                self.upgrade.started(pgid);
                // Restart anyway or Cancel came before the group was known.
                let stop = matches!(self.logout, Some(Logout::StoppingAddons { .. })) || self.upgrade.cancelling;
                stop.then(|| Effect::Signal(vec![pgid], Signal::Term))
            }
            JobResult::UpgradeMsg(m) => {
                self.upgrade.message(m, now);
                None
            }
            JobResult::UpgradeEnded { status } => {
                if !self.upgrade.writing() {
                    return None;
                }
                if let Err(e) = &status {
                    self.log.note(Kind::Warn, format!("{e}."));
                }
                self.upgrade.ended(status);
                self.root_job_ended(now)
            }
            JobResult::Drives { all, result } => {
                if let Some(line) = self.upgrade.drives_listed(all, result, now) {
                    self.log.note(Kind::Warn, line);
                }
                None
            }
            JobResult::Contents { device, id, contents } => {
                if contents == crate::upgrade::Contents::Failed {
                    self.log
                        .note(Kind::Warn, format!("the files on {device} could not be listed."));
                }
                self.upgrade.on_contents(&device, &id, contents);
                None
            }
            JobResult::Release { custom, result } => {
                self.upgrade.released(custom, result);
                None
            }
            JobResult::Notes { from, to, only, result } => {
                if let Err(e) = &result {
                    self.log.note(Kind::Warn, format!("release notes failed: {e}"));
                }
                self.upgrade.on_notes(from, to, only, result);
                None
            }
            JobResult::NetLoaded(wifi, wired, devices) => {
                self.network.loaded(wifi, wired, devices);
                None
            }
            JobResult::NetStatus(r, details) => {
                self.network.status_done(r, details);
                None
            }
            JobResult::NetScan(r) => {
                self.network.scan_done(r);
                None
            }
            JobResult::NetApplyStarted { pgid } => {
                if !self.network.applying() {
                    return None;
                }
                self.network.apply_started(pgid);
                // Restart anyway came before the group was known.
                matches!(self.logout, Some(Logout::StoppingAddons { .. }))
                    .then(|| Effect::Signal(vec![pgid], Signal::Term))
            }
            JobResult::NetApplied(r) => {
                if !self.network.applying() {
                    return None;
                }
                match &r {
                    Ok(()) => self.log.note(Kind::Event, "Network settings applied."),
                    Err(e) => self
                        .log
                        .note(Kind::Warn, format!("Network settings not applied: {}", e.reason)),
                }
                let save = self.network.apply_done(r);
                // The logout save, if the logout waited for this, covers it.
                if let Some(next) = self.root_job_ended(now) {
                    return Some(next);
                }
                if save { self.net_changed_home() } else { None }
            }
            JobResult::MonLoaded(profiles, source) => {
                self.monitors.loaded(profiles, source);
                None
            }
            JobResult::MonApplied(r) => {
                if let Err(e) = &r {
                    self.log
                        .note(Kind::Warn, format!("The monitor arrangement was not applied: {e}"));
                }
                self.monitors.applied(r).map(Menu::mon_request)
            }
            JobResult::KeyboardApplied { kb, result } => {
                match &result {
                    Err(e) => self
                        .log
                        .note(Kind::Warn, format!("The keyboard setting was not applied: {e}")),
                    Ok(crate::keyboard::KbOutcome::Saved(why)) => self.log.note(
                        Kind::Warn,
                        format!("The keyboard setting was saved, labwc does not use it yet: {why}"),
                    ),
                    Ok(_) => {}
                }
                let next = self.keyboard.done(&kb, result)?;
                Some(Effect::Start(Job::KeyboardApply(next)))
            }
            JobResult::MonKept(r) => {
                let ok = r.is_ok();
                match &r {
                    Ok(()) => self.log.note(Kind::Event, "Monitor arrangement kept."),
                    Err(e) => self.log.note(
                        Kind::Warn,
                        format!("The monitor arrangement could not be confirmed: {e}"),
                    ),
                }
                if !self.monitors.kept(r) {
                    return None;
                }
                if ok { self.net_changed_home() } else { None }
            }
            JobResult::MonReverted(r) => {
                match &r {
                    Ok(()) => self.log.note(Kind::Event, "The previous monitor arrangement is back."),
                    Err(e) => self.log.note(
                        Kind::Warn,
                        format!("The previous monitor arrangement could not be put back: {e}"),
                    ),
                }
                self.monitors.reverted(r).map(Menu::mon_request)
            }
            JobResult::ReportDismissed(r) => {
                match r {
                    Ok(()) => self.config_notes.report = None,
                    Err(e) => self
                        .log
                        .note(Kind::Warn, format!("The migration report could not be dismissed: {e}")),
                }
                None
            }
            JobResult::StatusSaved(r) => {
                if let Err(e) = &r {
                    self.log
                        .note(Kind::Warn, format!("The status layout could not be saved: {e}."));
                }
                self.status_error = r.err();
                self.status_writing = false;
                if let Some(next) = self.status_next.take() {
                    return self.write_status(next);
                }
                match self.logout {
                    Some(Logout::WaitSave) if !self.save.running => self.logout_after_jobs(now),
                    _ => None,
                }
            }
            JobResult::Graphics(info) => {
                // The band only says "not available"; the log keeps why. The
                // job runs once a session, so this line comes once too.
                if let crate::graphics::Vaapi::NotAvailable(why) = &info.vaapi {
                    self.log.push(crate::log::Line {
                        time: crate::log::local_time(),
                        source: Some("graphics".to_string()),
                        runs: vec![crate::log::Run::plain(format!("VA-API not available: {why}."))],
                        kind: Kind::Event,
                    });
                }
                self.graphics = Some(info);
                None
            }
            JobResult::MachineFacts(f) => {
                self.machine.facts_done(f, now);
                None
            }
            JobResult::Ejected { target, result } => self.eject_finished(&target, result, now),
            JobResult::Copied(r) => {
                if let Err(e) = &r {
                    self.log
                        .note(Kind::Warn, format!("Could not copy to the clipboard: {e}."));
                }
                self.machine.copy_done(r);
                None
            }
            JobResult::PublicIpSaved(r) => {
                if let Err(e) = &r {
                    self.log
                        .note(Kind::Warn, format!("The public IP setting could not be saved: {e}."));
                }
                // A result nobody waits for changes nothing.
                let ran = self.public_ip_running.take()?;
                // A click queued behind a failed write was made on settings
                // that are now put back on screen; it goes too.
                if r.is_err() {
                    self.public_ip_next = None;
                }
                self.network.public_ip_saved(&ran, r);
                if let Some(next) = self.public_ip_next.take() {
                    return self.write_public_ip(next);
                }
                match self.logout {
                    Some(Logout::WaitSave) if !self.save.running => self.logout_after_jobs(now),
                    _ => None,
                }
            }
            JobResult::TimeSaved(r) => {
                use crate::jobs::TimeSaveFail;
                match &r {
                    Err(TimeSaveFail::NotSaved(e)) => self
                        .log
                        .note(Kind::Warn, format!("The time setting could not be saved: {e}.")),
                    Err(TimeSaveFail::NotApplied(e)) => self
                        .log
                        .note(Kind::Warn, format!("The time setting was saved but not applied: {e}.")),
                    Ok(()) => {}
                }
                let ran = self.time_running.take()?;
                if matches!(r, Err(TimeSaveFail::NotSaved(_))) {
                    self.time_next = None;
                }
                self.network.time_mut().saved(&ran, r);
                if let Some(next) = self.time_next.take() {
                    return self.write_time(next);
                }
                self.network.time_mut().set_busy(false);
                match self.logout {
                    Some(Logout::WaitSave) if !self.save.running => self.logout_after_jobs(now),
                    _ => None,
                }
            }
            JobResult::WgSaved { text, result } => {
                use crate::jobs::WgFail;
                match &result {
                    Err(WgFail::Refused(e)) => self
                        .log
                        .note(Kind::Warn, format!("The VPN configuration was refused: {e}.")),
                    Err(WgFail::NotSaved(e)) => self
                        .log
                        .note(Kind::Warn, format!("The VPN configuration could not be saved: {e}.")),
                    Err(WgFail::NotApplied(e)) => self.log.note(
                        Kind::Warn,
                        format!("The VPN configuration was saved but not applied: {e}."),
                    ),
                    Ok(()) => {}
                }
                self.wg_running = false;
                self.network.wireguard_mut().saved(&text, result);
                self.after_wg(now)
            }
            JobResult::WgSwitched { on, result } => {
                use crate::jobs::WgFail;
                match &result {
                    Err(WgFail::Refused(e) | WgFail::NotSaved(e)) => self
                        .log
                        .note(Kind::Warn, format!("The VPN switch could not be saved: {e}.")),
                    Err(WgFail::NotApplied(e)) => self
                        .log
                        .note(Kind::Warn, format!("The VPN switch was saved but not applied: {e}.")),
                    Ok(()) => {}
                }
                self.wg_running = false;
                self.network.wireguard_mut().switched(on, result);
                self.after_wg(now)
            }
            JobResult::MonTakenOver(r) => {
                let ok = r.is_ok();
                match &r {
                    Ok(()) => self
                        .log
                        .note(Kind::Event, "The monitor arrangement is now managed by the menu."),
                    Err(e) => self.log.note(Kind::Warn, format!("{e}.")),
                }
                if !self.monitors.taken_over(r) {
                    return None;
                }
                if ok { self.net_changed_home() } else { None }
            }
            JobResult::NetTakenOver(r) => {
                if !self.network.taking_over() {
                    return None;
                }
                let what = self.network.taking_over_name();
                match &r {
                    Ok(()) => self
                        .log
                        .note(Kind::Event, format!("{what} are now managed by the menu.")),
                    Err(e) => self.log.note(Kind::Warn, format!("{e}.")),
                }
                if self.network.take_over_done(r) {
                    self.net_changed_home()
                } else {
                    None
                }
            }
            JobResult::AddonStarted { args, pgid } => {
                let run = self
                    .addon_runs
                    .iter_mut()
                    .find(|a| a.args == args && a.pgid.is_none())?;
                run.pgid = Some(pgid);
                // Restart anyway was chosen before this job's group was known.
                matches!(self.logout, Some(Logout::StoppingAddons { .. }))
                    .then(|| Effect::Signal(vec![pgid], Signal::Term))
            }
            JobResult::Addon { args, status } => {
                let pos = self.addon_runs.iter().position(|a| a.args == args)?;
                self.addon_runs.remove(pos);
                // Exit 1 is a failure the tool logged itself, 75 a check or
                // download that failed (the boot unit tries again).
                let line = match status {
                    Ok(Some(0 | 1 | 75)) => None,
                    Ok(Some(n)) => Some(format!("thinfloe-addon {} exited with status {n}.", args.join(" "))),
                    Ok(None) => Some(format!("thinfloe-addon {} was killed by a signal.", args.join(" "))),
                    Err(e) => Some(format!("{e}.")),
                };
                if let Some(line) = line {
                    self.log.note(Kind::Warn, line);
                }
                self.root_job_ended(now)
            }
            JobResult::Saved(outcome) => {
                self.save.running = false;
                let (kind, text) = save_message(&outcome);
                self.log.note(kind, text);
                match self.logout {
                    Some(Logout::Saving { .. }) => {
                        if outcome.saved() {
                            return self.after_save(now);
                        }
                        self.logout = Some(Logout::Failed {
                            message: outcome.message(),
                        });
                        None
                    }
                    Some(Logout::WaitSave) => self.logout_after_jobs(now),
                    // The logout save follows; a queued one would only repeat it.
                    Some(Logout::Stopping { .. } | Logout::WaitAddons | Logout::StoppingAddons { .. }) => {
                        self.save.again = false;
                        None
                    }
                    _ if self.save.again => {
                        self.save.again = false;
                        self.request_save()
                    }
                    _ => None,
                }
            }
        }
    }

    /// An answer in the logout dialog. Ignored when it does not fit the step.
    pub fn choose(&mut self, choice: Choice, now: Instant) -> Option<Effect> {
        match (&self.logout, choice) {
            (
                Some(Logout::Confirm | Logout::WaitAddons | Logout::Failed { .. } | Logout::EjectFailed { .. }),
                Choice::Stay | Choice::EjectWait,
            ) => {
                self.logout = None;
                self.offer_retry();
                if std::mem::take(&mut self.deferred_save) {
                    return self.request_save();
                }
                None
            }
            (Some(Logout::WaitAddons), Choice::LeaveAnyway) if self.ending != Action::Logout => {
                let names = self.root_jobs().join(", ");
                self.log.note(Kind::Warn, format!("Stopping {names}."));
                self.logout = Some(Logout::StoppingAddons {
                    go_at: now + STOP_GRACE,
                });
                // SIGTERM only, here and later: a write job is never killed.
                let pgids = self.root_pgids();
                (!pgids.is_empty()).then_some(Effect::Signal(pgids, Signal::Term))
            }
            (Some(Logout::Confirm), Choice::StopAndLeave) => {
                if self.jobs.is_empty() {
                    return self.after_programs(now);
                }
                let names: Vec<&str> = self.jobs.iter().map(|j| j.name.as_str()).collect();
                self.log.note(Kind::Event, format!("Stopping {}.", names.join(", ")));
                self.logout = Some(Logout::Stopping {
                    kill_at: now + STOP_GRACE,
                    killed: false,
                });
                Some(Effect::Signal(self.pgids(), Signal::Term))
            }
            // The failure is in the log already, from when it happened.
            // Sticks are still released first on the way out.
            (Some(Logout::Failed { .. }), Choice::LeaveAnyway) => {
                if self.flushes() {
                    return self.after_save(now);
                }
                self.ending.exit_code().map(Effect::Exit)
            }
            (Some(Logout::EjectFailed { .. }), Choice::EjectGoOn) => self.ending.exit_code().map(Effect::Exit),
            _ => None,
        }
    }

    /// Called on every frame: kills what did not stop in time, and ends the
    /// menu once "saved" has been shown for `LOGOUT_PAUSE`. On the Upgrade
    /// screen it also lists the drives when that is due.
    pub fn tick(&mut self, now: Instant) -> Option<Effect> {
        if let Some(r) = self.monitors.tick(now) {
            return Some(Menu::mon_request(r));
        }
        let on_tab = |tab| self.logout.is_none() && self.settings_open && self.settings_tab == tab;
        let (net_open, machine_open, screen_open, sound_open) = (
            on_tab(SettingsTab::Network),
            on_tab(SettingsTab::Machine),
            on_tab(SettingsTab::Screen),
            on_tab(SettingsTab::Sound),
        );
        if let Some(job) = self.machine.poll(machine_open) {
            return Some(Effect::Start(job));
        }
        if let Some(a) = self.sound.poll(now, sound_open) {
            return Some(Effect::Osd(a));
        }
        // Asked here rather than at the tab click: leaving the Network tab
        // may already answer that click with the public IP write. The This
        // machine tab shows the graphics too.
        if (screen_open || machine_open) && !self.graphics_asked {
            self.graphics_asked = true;
            return Some(Effect::Start(Job::Graphics));
        }
        let view = if net_open {
            NetView::Tab
        } else if machine_open {
            NetView::Facts
        } else {
            NetView::Hidden
        };
        if let Some(r) = self.network.poll(now, view) {
            return self.net_request(r);
        }
        if self.logout.is_none() && self.store_open && self.store_tab == StoreTab::ThinFloe && self.usb_boot {
            let r = self.upgrade.poll(now)?;
            return self.upgrade_request(r, now);
        }
        match self.logout {
            Some(Logout::Leaving { until }) if now >= until => self.ending.exit_code().map(Effect::Exit),
            // A release that hangs must not hold the restart for ever.
            Some(Logout::Ejecting { since }) if now >= since + EJECT_GRACE => {
                let (sticks, cards) = self.flushing_kinds();
                let message = format!(
                    "Releasing {} takes too long",
                    crate::removable::the_kinds(sticks, cards)
                );
                self.log.note(Kind::Warn, format!("{message}."));
                self.logout = Some(Logout::EjectFailed { message });
                None
            }
            // The shutdown ends what is left of the add-on jobs.
            Some(Logout::StoppingAddons { go_at }) if now >= go_at => {
                let jobs = self.root_jobs();
                let what = if jobs.is_empty() {
                    "The work".to_string()
                } else {
                    jobs.join(", ")
                };
                self.log
                    .note(Kind::Warn, format!("{what} did not stop in time; going on anyway."));
                self.logout_after_jobs(now)
            }
            Some(Logout::Stopping { kill_at, killed: false }) if now >= kill_at => {
                self.logout = Some(Logout::Stopping { kill_at, killed: true });
                self.log
                    .note(Kind::Warn, "Programs did not stop in time; killing them.");
                Some(Effect::Signal(self.pgids(), Signal::Kill))
            }
            _ => None,
        }
    }
}

const SAVING: &str = "Saving the home directory…";

/// *Back* dropped a network draft (plan call 5).
pub const NET_DROPPED: &str = "Network changes that were not applied were dropped.";

/// The network Apply as the end-of-session dialog names it.
pub const NET_APPLYING: &str = "Applying network settings";

fn run_message(name: &str, status: &Result<Option<i32>, String>) -> (Kind, String) {
    match status {
        Ok(Some(0)) => (Kind::Event, format!("{name} exited.")),
        Ok(Some(n)) => (Kind::Warn, format!("{name} exited with status {n}.")),
        Ok(None) => (Kind::Warn, format!("{name} was killed by a signal.")),
        Err(e) => (Kind::Warn, format!("{e}.")),
    }
}

fn save_message(outcome: &SaveOutcome) -> (Kind, String) {
    let kind = if outcome.saved() { Kind::Good } else { Kind::Warn };
    (kind, outcome.message())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop;
    use crate::floestore::{AppsEvent, StoreEvent, StoreTab};
    use crate::jobs::{JobId, Signal};
    use crate::log::Kind;
    use crate::screentab::ScreenTab;
    use crate::settings::{RetryMarker, RowButton, SettingsEvent, SettingsTab};
    use crate::tiles::{SourceFile, merge};
    use std::os::unix::fs::PermissionsExt as _;

    /// The log as (kind, text), oldest first.
    fn log(m: &Menu) -> Vec<(Kind, String)> {
        m.log.lines().map(|l| (l.kind, l.plain())).collect()
    }

    fn ev(t: &str) -> (Kind, String) {
        (Kind::Event, t.to_string())
    }

    fn good(t: &str) -> (Kind, String) {
        (Kind::Good, t.to_string())
    }

    fn warn(t: &str) -> (Kind, String) {
        (Kind::Warn, t.to_string())
    }

    fn grid() -> Grid {
        let f = |n: &str, t: &str| SourceFile {
            name: n.into(),
            entry: desktop::parse(t),
        };
        Grid {
            tiles: merge(
                &[
                    f(
                        "10-thinlinc.desktop",
                        "[Desktop Entry]\nName=ThinLinc\nExec=tlclient\nX-TF-Save-On-Exit=true\n",
                    ),
                    f(
                        "30-terminal.desktop",
                        "[Desktop Entry]\nName=Terminal\nExec=foot\nX-TF-Multiple=true\n",
                    ),
                    f(
                        "40-save-home.desktop",
                        "[Desktop Entry]\nName=Back up home\nX-TF-Action=save-home\n",
                    ),
                    f(
                        "80-logout.desktop",
                        "[Desktop Entry]\nName=Log out\nX-TF-Action=logout\n",
                    ),
                    f(
                        "80-reboot.desktop",
                        "[Desktop Entry]\nName=Restart\nX-TF-Action=reboot\n",
                    ),
                    f(
                        "81-poweroff.desktop",
                        "[Desktop Entry]\nName=Power off\nX-TF-Action=poweroff\n",
                    ),
                ],
                &[],
            ),
            banner: Vec::new(),
        }
    }

    fn started(m: &mut Menu, index: usize, now: Instant) -> JobId {
        let Some(Effect::Start(Job::Run { id, .. })) = m.activate(index, now) else {
            panic!("tile {index} did not start")
        };
        m.finished(
            JobResult::Started {
                id,
                pgid: 1000 + id as i32,
            },
            now,
        );
        id
    }

    #[test]
    fn remote_sessions_are_the_thinlinc_and_oxulnk_jobs() {
        use crate::remote::{Client, Session};
        let now = Instant::now();
        let mut m = Menu::new(grid(), false);
        assert!(m.remote_sessions().is_empty());
        let tl = started(&mut m, 0, now);
        started(&mut m, 1, now);
        assert_eq!(
            m.remote_sessions(),
            vec![Session {
                client: Client::ThinLinc,
                pgid: 1000 + tl as i32
            }]
        );
    }

    #[test]
    fn remote_sessions_take_oxulnk_and_need_a_process_group() {
        use crate::remote::{Client, Session};
        let f = |n: &str, t: &str| SourceFile {
            name: n.into(),
            entry: desktop::parse(t),
        };
        let g = Grid {
            tiles: merge(
                &[
                    f("10-thinlinc.desktop", "[Desktop Entry]\nName=ThinLinc\nExec=tlclient\n"),
                    f("20-oxulnk.desktop", "[Desktop Entry]\nName=OxuLnk\nExec=oxulnk\n"),
                ],
                &[],
            ),
            banner: Vec::new(),
        };
        let now = Instant::now();
        let mut m = Menu::new(g, false);
        // Started, but its process group not yet known: not a session.
        assert!(matches!(m.activate(0, now), Some(Effect::Start(_))));
        assert!(m.remote_sessions().is_empty());
        assert!(m.remote_running());
        let ox = started(&mut m, 1, now);
        assert_eq!(
            m.remote_sessions(),
            vec![Session {
                client: Client::OxuLnk,
                pgid: 1000 + ox as i32
            }]
        );
    }

    fn ran(m: &mut Menu, id: JobId, code: i32, now: Instant) -> Option<Effect> {
        m.finished(
            JobResult::Ran {
                id,
                status: Ok(Some(code)),
            },
            now,
        )
    }

    #[test]
    fn programs_run_side_by_side() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        let b = started(&mut m, 1, now);
        assert_eq!(m.jobs.len(), 2);
        assert!(m.can_activate(2), "save while programs run");
        assert!(!m.dialog());
        ran(&mut m, b, 0, now);
        assert_eq!(m.jobs.iter().map(|j| j.id).collect::<Vec<_>>(), [a]);
    }

    #[test]
    fn a_tile_without_multiple_runs_once() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        started(&mut m, 0, now);
        assert!(!m.can_activate(0));
        assert_eq!(m.activate(0, now), None);
        assert!(m.active(0));
        assert_eq!(m.running(0), 1);
    }

    #[test]
    fn a_multiple_tile_runs_again_and_counts() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        started(&mut m, 1, now);
        started(&mut m, 1, now);
        assert!(m.can_activate(1));
        assert_eq!(m.running(1), 2);
        assert!(!m.active(2));
    }

    #[test]
    fn save_on_exit_saves_in_the_background() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        assert_eq!(ran(&mut m, a, 1, now), Some(Effect::Start(Job::Save)));
        assert!(!m.dialog(), "no dialog for a background save");
        assert!(m.save.running);
        assert!(m.active(2) && m.running(2) == 0);
        assert!(!m.can_activate(2));
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::ServerUnreachable), now), None);
        assert!(!m.save.running);
        assert_eq!(
            log(&m),
            [
                ev("ThinLinc started."),
                warn("ThinLinc exited with status 1."),
                ev("Saving the home directory…"),
                warn("Not saved: the boot server cannot be reached."),
            ]
        );
    }

    #[test]
    fn requests_during_a_save_give_exactly_one_more() {
        let mut g = grid();
        // A second Save-On-Exit tile that may run twice.
        g.tiles[0].multiple = true;
        let mut m = Menu::new(g, false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        let b = started(&mut m, 0, now);
        let c = started(&mut m, 0, now);
        assert_eq!(ran(&mut m, a, 0, now), Some(Effect::Start(Job::Save)));
        assert_eq!(ran(&mut m, b, 0, now), None, "queued");
        assert_eq!(ran(&mut m, c, 0, now), None, "still one queued");
        assert_eq!(
            m.finished(JobResult::Saved(SaveOutcome::Saved), now),
            Some(Effect::Start(Job::Save)),
            "one more"
        );
        assert_eq!(
            m.finished(JobResult::Saved(SaveOutcome::Saved), now),
            None,
            "and no third"
        );
        assert!(!m.save.running);
    }

    #[test]
    fn failed_restore_greys_save_and_skips_save_on_exit() {
        let mut m = Menu::new(grid(), true);
        assert_eq!(m.tiles[2].problem.as_deref(), Some(RESTORE_FAILED_REASON));
        let now = Instant::now();
        assert!(!m.can_activate(2));
        let a = started(&mut m, 0, now);
        assert_eq!(ran(&mut m, a, 0, now), None);
        assert_eq!(
            log(&m),
            [
                ev("ThinLinc started."),
                ev("ThinLinc exited."),
                warn(&SaveOutcome::RestoreFailed.message())
            ]
        );
    }

    #[test]
    fn logout_with_nothing_running_saves_then_exits_zero_after_the_pause() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        assert_eq!(m.activate(3, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.logout, Some(Logout::Saving { since: now }));
        assert!(m.refuses_input());
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::Saved), now), None);
        assert_eq!(
            log(&m),
            [ev("Saving the home directory…"), good("Home directory saved.")]
        );
        assert_eq!(m.tick(now), None, "the result is shown first");
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(0)));
    }

    #[test]
    fn logout_with_programs_asks_and_stay_returns() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        started(&mut m, 1, now);
        assert_eq!(m.activate(3, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert!(m.dialog() && !m.refuses_input(), "the dialog has buttons");
        assert!(!m.can_activate(1), "the grid is frozen");
        assert_eq!(m.choose(Choice::Stay, now), None);
        assert_eq!(m.logout, None);
        assert_eq!(m.jobs.len(), 1, "nothing stopped");
    }

    #[test]
    fn stop_them_terms_each_group_then_saves() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        let b = started(&mut m, 1, now);
        m.activate(3, now);
        assert_eq!(
            m.choose(Choice::StopAndLeave, now),
            Some(Effect::Signal(vec![1000 + a as i32, 1000 + b as i32], Signal::Term))
        );
        assert_eq!(
            m.logout,
            Some(Logout::Stopping {
                kill_at: now + STOP_GRACE,
                killed: false
            })
        );
        assert_eq!(
            ran(&mut m, a, 0, now),
            None,
            "Save-On-Exit is not acted on while stopping"
        );
        assert!(!m.save.running);
        assert_eq!(
            m.finished(
                JobResult::Ran {
                    id: b,
                    status: Ok(None)
                },
                now
            ),
            Some(Effect::Start(Job::Save)),
            "the last one gone: the logout save"
        );
        assert_eq!(m.logout, Some(Logout::Saving { since: now }));
    }

    #[test]
    fn a_program_ignoring_term_is_killed_at_the_deadline() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 1, now);
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(m.tick(now + STOP_GRACE / 2), None);
        assert_eq!(
            m.tick(now + STOP_GRACE),
            Some(Effect::Signal(vec![1000 + a as i32], Signal::Kill))
        );
        assert_eq!(m.tick(now + STOP_GRACE * 2), None, "killed once");
        assert_eq!(
            m.finished(
                JobResult::Ran {
                    id: a,
                    status: Ok(None)
                },
                now
            ),
            Some(Effect::Start(Job::Save))
        );
    }

    #[test]
    fn a_program_started_late_is_stopped_when_its_group_is_known() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let Some(Effect::Start(Job::Run { id, .. })) = m.activate(1, now) else {
            panic!()
        };
        m.activate(3, now);
        assert_eq!(
            m.choose(Choice::StopAndLeave, now),
            Some(Effect::Signal(vec![], Signal::Term))
        );
        assert_eq!(
            m.finished(JobResult::Started { id, pgid: 77 }, now),
            Some(Effect::Signal(vec![77], Signal::Term))
        );
        m.tick(now + STOP_GRACE);
        let Some(Effect::Start(Job::Run { id: late, .. })) = ({
            m.logout = None;
            m.activate(1, now)
        }) else {
            panic!()
        };
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        m.tick(now + STOP_GRACE);
        assert_eq!(
            m.finished(JobResult::Started { id: late, pgid: 78 }, now),
            Some(Effect::Signal(vec![78], Signal::Kill)),
            "after the deadline, straight to SIGKILL"
        );
    }

    #[test]
    fn logout_waits_for_a_background_save_then_saves() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        assert_eq!(m.activate(2, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.activate(3, now), None);
        assert_eq!(m.logout, Some(Logout::WaitSave));
        assert_eq!(
            m.finished(JobResult::Saved(SaveOutcome::Saved), now),
            Some(Effect::Start(Job::Save)),
            "the logout's own save"
        );
        assert_eq!(m.logout, Some(Logout::Saving { since: now }));
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert!(matches!(m.logout, Some(Logout::Leaving { .. })));
    }

    #[test]
    fn failed_logout_save_asks_and_stay_returns_to_the_grid() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.activate(3, now);
        m.finished(JobResult::Saved(SaveOutcome::ServerUnreachable), now);
        assert_eq!(
            m.logout,
            Some(Logout::Failed {
                message: SaveOutcome::ServerUnreachable.message()
            })
        );
        assert_eq!(m.tick(now + LOGOUT_PAUSE * 10), None, "never exits by itself");
        assert_eq!(m.activate(1, now), None, "the grid is refused while asking");
        assert_eq!(m.choose(Choice::Stay, now), None);
        assert_eq!(m.logout, None);
    }

    #[test]
    fn failed_logout_save_can_log_out_anyway() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.activate(3, now);
        m.finished(JobResult::Saved(SaveOutcome::Failed), now);
        assert_eq!(m.choose(Choice::LeaveAnyway, now), Some(Effect::Exit(0)));
    }

    #[test]
    fn logout_after_a_failed_restore_asks_without_saving() {
        let mut m = Menu::new(grid(), true);
        let now = Instant::now();
        assert_eq!(m.activate(3, now), None, "no save job started");
        assert!(matches!(m.logout, Some(Logout::Failed { .. })));
        assert_eq!(log(&m), [warn(&SaveOutcome::RestoreFailed.message())]);
        assert_eq!(m.choose(Choice::LeaveAnyway, now), Some(Effect::Exit(0)));
    }

    #[test]
    fn restart_saves_then_exits_ten() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        assert_eq!(m.activate(4, now), Some(Effect::Start(Job::Save)));
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn restart_waits_for_the_status_writes_before_it_saves() {
        let mut m = Menu::new(grid(), false);
        m.set_status_layout(crate::status::Area::shipped().layout);
        let now = Instant::now();
        assert!(written(m.status_event(StatusEvent::Shown("clock".into(), false))).is_some());
        // A second change waits behind the running write.
        assert_eq!(m.status_event(StatusEvent::Shown("clock".into(), true)), None);
        // Restart a moment later: the home is not saved while a write runs.
        assert_eq!(m.activate(4, now), None);
        let queued = written(m.finished(JobResult::StatusSaved(Ok(())), now)).expect("the queued write");
        assert!(queued.unwrap().lines().any(|l| l == "clock 1x1"));
        assert_eq!(
            m.finished(JobResult::StatusSaved(Ok(())), now),
            Some(Effect::Start(Job::Save))
        );
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn public_ip_saves_run_one_at_a_time_and_a_restart_waits_for_them() {
        use crate::publicip::PublicIpPrefs;
        let mut m = net_menu(false);
        let now = Instant::now();
        let save = |on: bool| {
            Some(Effect::Start(Job::PublicIpSave(PublicIpPrefs {
                on,
                url: String::new(),
            })))
        };
        assert_eq!(net(&mut m, NetEvent::PublicIp(true)), save(true));
        // Two more flips while the first write runs: the last one follows it.
        assert_eq!(net(&mut m, NetEvent::PublicIp(false)), None);
        assert_eq!(net(&mut m, NetEvent::PublicIp(true)), None);
        assert_eq!(m.finished(JobResult::PublicIpSaved(Ok(())), now), save(true));
        // Restart while that one runs: the home is saved after it.
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.activate(4, now), None);
        assert_eq!(
            m.finished(JobResult::PublicIpSaved(Err("disk full".into())), now),
            Some(Effect::Start(Job::Save))
        );
        assert_eq!(m.network.error(), Some((crate::network::NetBand::Wired, "disk full")));
    }

    #[test]
    fn wireguard_requests_become_jobs() {
        use crate::jobs::WgFail;
        use crate::wgband::WgEvent;
        const K1: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
        const K2: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
        let text = format!(
            "[Interface]\nPrivateKey = {K1}\nAddress = 10.8.0.2/24\n\n\
             [Peer]\nPublicKey = {K2}\nEndpoint = vpn.example:51820\nAllowedIPs = 0.0.0.0/0\n"
        );
        let now = Instant::now();
        let mut m = net_menu(false);
        let wg = |m: &mut Menu, e: WgEvent| net(m, NetEvent::Wireguard(e));
        // The editor's first save stores what was shown.
        assert_eq!(wg(&mut m, WgEvent::OpenEdit), None);
        assert_eq!(wg(&mut m, WgEvent::EditText(text.clone())), None);
        assert_eq!(
            wg(&mut m, WgEvent::Save),
            Some(Effect::Start(Job::WgSave {
                text: text.clone(),
                store_enabled: Some(false),
                apply: false,
            }))
        );
        // A refused one keeps the editor; the note is in the log.
        assert_eq!(
            m.finished(
                JobResult::WgSaved {
                    text: text.clone(),
                    result: Err(WgFail::Refused("bad endpoint".into())),
                },
                now
            ),
            None
        );
        assert_eq!(
            m.network.wireguard().editor().and_then(|e| e.error.as_deref()),
            Some("bad endpoint")
        );
        assert!(wg(&mut m, WgEvent::Save).is_some());
        assert_eq!(
            m.finished(
                JobResult::WgSaved {
                    text: text.clone(),
                    result: Ok(()),
                },
                now
            ),
            None
        );
        assert!(m.network.wireguard().has_conf());
        // The switch.
        assert_eq!(
            wg(&mut m, WgEvent::Switch(true)),
            Some(Effect::Start(Job::WgSwitch(true)))
        );
        assert!(m.network.wireguard().enabled());
        // A restart while it runs saves the home once it has ended.
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.activate(4, now), None);
        assert_eq!(
            m.finished(
                JobResult::WgSwitched {
                    on: true,
                    result: Err(WgFail::NotSaved("disk full".into())),
                },
                now
            ),
            Some(Effect::Start(Job::Save))
        );
        assert!(!m.network.wireguard().enabled(), "the switch goes back");
        assert_eq!(m.network.wireguard().error(), Some("disk full"));
    }

    #[test]
    fn leaving_the_network_tab_commits_the_lookup_address() {
        use crate::publicip::PublicIpPrefs;
        let mut m = net_menu(false);
        let typed = NetEvent::PublicIpUrl {
            text: "https://ip.example.net".into(),
            commit: false,
        };
        assert_eq!(net(&mut m, typed), None);
        assert_eq!(
            m.settings(SettingsEvent::Tab(SettingsTab::Screen)),
            Some(Effect::Start(Job::PublicIpSave(PublicIpPrefs {
                on: false,
                url: "https://ip.example.net".into(),
            })))
        );
        // Nothing typed: changing tabs saves nothing.
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Network)), None);
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Keyboard)), None);
    }

    #[test]
    fn leaving_the_network_tab_commits_the_ntp_servers() {
        use crate::timeband::TimeEvent;
        let mut m = net_menu(false);
        let typed = NetEvent::Time(TimeEvent::NtpText {
            text: "ntp.example.ch".into(),
            commit: false,
        });
        assert_eq!(net(&mut m, typed), None);
        assert_eq!(
            m.settings(SettingsEvent::Tab(SettingsTab::Screen)),
            Some(Effect::Start(Job::TimeSave(crate::config::TimeCfg {
                zone: None,
                ntp: vec!["ntp.example.ch".into()],
            })))
        );
    }

    #[test]
    fn newer_time_save_waits_for_the_running_one() {
        use crate::config::TimeCfg;
        use crate::jobs::TimeSaveFail;
        use crate::timeband::TimeEvent;
        let now = Instant::now();
        let mut m = net_menu(false);
        let utc = TimeCfg {
            zone: Some("UTC".into()),
            ntp: Vec::new(),
        };
        assert_eq!(
            net(&mut m, NetEvent::Time(TimeEvent::Region(1))),
            Some(Effect::Start(Job::TimeSave(utc.clone())))
        );
        assert!(m.network.time().busy());
        // Automatic while UTC is applied: it waits, then starts.
        assert_eq!(net(&mut m, NetEvent::Time(TimeEvent::Region(0))), None);
        assert_eq!(
            m.finished(JobResult::TimeSaved(Ok(())), now),
            Some(Effect::Start(Job::TimeSave(TimeCfg::default())))
        );
        assert_eq!(
            m.finished(
                JobResult::TimeSaved(Err(TimeSaveFail::NotSaved("disk full".into()))),
                now
            ),
            None
        );
        assert!(!m.network.time().busy());
        assert_eq!(m.network.time().error(), Some("disk full"));
        assert_eq!(m.network.time().cfg(), &utc);
    }

    #[test]
    fn a_tab_click_after_the_field_commits_the_newest_text() {
        use crate::publicip::PublicIpPrefs;
        let mut m = net_menu(false);
        let typed = |text: &str| NetEvent::PublicIpUrl {
            text: text.into(),
            commit: false,
        };
        assert_eq!(net(&mut m, typed("https://ip.example.ne")), None);
        assert_eq!(
            m.settings(SettingsEvent::TabAfterUrl(
                SettingsTab::Screen,
                typed("https://ip.example.net")
            )),
            Some(Effect::Start(Job::PublicIpSave(PublicIpPrefs {
                on: false,
                url: "https://ip.example.net".into(),
            })))
        );
        assert_eq!(m.settings_tab, SettingsTab::Screen);
        // Escape on the frame of the tab click: nothing is saved.
        let mut m = net_menu(false);
        net(&mut m, typed("https://ip.example.net"));
        assert_eq!(
            m.settings(SettingsEvent::TabAfterUrl(
                SettingsTab::Screen,
                NetEvent::PublicIpUrlCancel
            )),
            None
        );
        assert_eq!(m.network.public_ip_url_text(), "");
        // A commit on that frame starts the one write.
        let mut m = net_menu(false);
        let commit = NetEvent::PublicIpUrl {
            text: "https://ip.example.net".into(),
            commit: true,
        };
        assert!(matches!(
            m.settings(SettingsEvent::TabAfterUrl(SettingsTab::Screen, commit)),
            Some(Effect::Start(Job::PublicIpSave(_)))
        ));
    }

    #[test]
    fn a_failed_public_ip_write_drops_the_click_queued_behind_it() {
        use crate::publicip::PublicIpPrefs;
        let mut m = net_menu(false);
        let now = Instant::now();
        assert!(net(&mut m, NetEvent::PublicIp(true)).is_some());
        assert_eq!(net(&mut m, NetEvent::PublicIp(false)), None);
        assert_eq!(m.finished(JobResult::PublicIpSaved(Err("disk full".into())), now), None);
        // The screen shows what config.toml holds: off, as before.
        assert_eq!(m.network.public_ip(), &PublicIpPrefs::default());
        // A result nobody waits for changes nothing.
        assert_eq!(m.finished(JobResult::PublicIpSaved(Ok(())), now), None);
    }

    #[test]
    fn the_public_ip_settings_survive_the_boot_kind() {
        use crate::publicip::PublicIpPrefs;
        let mut m = Menu::new(grid(), false);
        let prefs = PublicIpPrefs {
            on: true,
            url: "https://ip.example.net".into(),
        };
        m.network.set_public_ip(prefs.clone());
        m.set_usb_boot(true);
        assert_eq!(m.network.public_ip(), &prefs);
    }

    #[test]
    fn power_off_with_programs_stops_them_saves_and_exits_eleven() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let id = started(&mut m, 0, now);
        assert_eq!(m.activate(5, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(
            m.choose(Choice::StopAndLeave, now),
            Some(Effect::Signal(vec![1000 + id as i32], Signal::Term))
        );
        assert_eq!(ran(&mut m, id, 0, now), Some(Effect::Start(Job::Save)));
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(11)));
    }

    #[test]
    fn a_failed_save_can_restart_or_power_off_anyway() {
        for (tile, code) in [(4, 10), (5, 11)] {
            let mut m = Menu::new(grid(), false);
            let now = Instant::now();
            m.activate(tile, now);
            m.finished(JobResult::Saved(SaveOutcome::Failed), now);
            assert_eq!(m.choose(Choice::LeaveAnyway, now), Some(Effect::Exit(code)));
        }
    }

    #[test]
    fn stay_forgets_which_way_the_menu_was_leaving() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let id = started(&mut m, 0, now);
        m.activate(5, now);
        m.choose(Choice::Stay, now);
        ran(&mut m, id, 0, now);
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert_eq!(m.activate(3, now), Some(Effect::Start(Job::Save)));
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(0)));
    }

    #[test]
    fn choice_outside_the_question_is_ignored() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None);
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.logout, None);
    }

    #[test]
    fn unstartable_program_is_reported_and_removed() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let Some(Effect::Start(Job::Run { id, .. })) = m.activate(1, now) else {
            panic!()
        };
        m.finished(
            JobResult::Ran {
                id,
                status: Err("foot could not be started: x".into()),
            },
            now,
        );
        assert_eq!(log(&m)[1], warn("foot could not be started: x."));
        assert!(m.jobs.is_empty());
    }

    #[test]
    fn a_signal_is_a_warning() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let id = started(&mut m, 1, now);
        m.finished(JobResult::Ran { id, status: Ok(None) }, now);
        assert_eq!(log(&m)[1], warn("Terminal was killed by a signal."));
    }

    #[test]
    fn an_unknown_job_id_is_ignored() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        assert_eq!(
            m.finished(
                JobResult::Ran {
                    id: 99,
                    status: Ok(Some(0))
                },
                now
            ),
            None
        );
        assert_eq!(m.finished(JobResult::Started { id: 99, pgid: 5 }, now), None);
        assert!(log(&m).is_empty());
    }

    #[test]
    fn the_banner_opens_the_log_as_warnings() {
        let mut g = grid();
        g.banner = vec!["Your own tiles could not be read.".into()];
        let m = Menu::new(g, false);
        assert_eq!(log(&m), [warn("Your own tiles could not be read.")]);
        assert_eq!(m.banner.len(), 1, "--check still prints it");
    }

    #[test]
    fn a_queued_save_is_dropped_while_programs_are_stopped() {
        // The logout save follows; a queued one would only repeat it, and on
        // netboot each save can take a minute.
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 1, now);
        assert_eq!(m.activate(2, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.activate(2, now), None, "not clickable while saving");
        m.save.again = true;
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(
            m.finished(JobResult::Saved(SaveOutcome::Saved), now),
            None,
            "no queued save"
        );
        assert!(!m.save.running && !m.save.again);
        assert_eq!(
            m.finished(
                JobResult::Ran {
                    id: a,
                    status: Ok(None)
                },
                now
            ),
            Some(Effect::Start(Job::Save)),
            "the logout save, once"
        );
    }

    #[test]
    fn the_last_program_ending_during_the_question_continues_the_logout() {
        // The person asked to log out; with nothing left to stop there is
        // nothing to ask, and the logout save covers Save-On-Exit.
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        m.activate(3, now);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(ran(&mut m, a, 0, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.logout, Some(Logout::Saving { since: now }));
    }

    #[test]
    fn a_program_ending_during_the_question_with_others_left_still_saves() {
        // The person may still choose Stay, so Save-On-Exit acts as usual;
        // the logout then waits for that save.
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let a = started(&mut m, 0, now);
        let b = started(&mut m, 1, now);
        m.activate(3, now);
        assert_eq!(ran(&mut m, a, 0, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(ran(&mut m, b, 0, now), None);
        assert_eq!(m.logout, Some(Logout::WaitSave));
    }

    fn addon_menu(bin: &std::path::Path) -> Menu {
        let f = |n: &str, t: &str| SourceFile {
            name: n.into(),
            entry: desktop::parse(t),
        };
        let exec = bin.join("tlclient");
        let mut m = Menu::new(
            Grid {
                tiles: merge(
                    &[
                        f(
                            "10-thinlinc.desktop",
                            &format!(
                                "[Desktop Entry]\nName=ThinLinc\nExec={}\nX-TF-Source-URL=https://e.example/t.deb\n",
                                exec.display()
                            ),
                        ),
                        f("30-terminal.desktop", "[Desktop Entry]\nName=Terminal\nExec=foot\n"),
                    ],
                    &[],
                ),
                banner: Vec::new(),
            },
            false,
        );
        m.refresh_programs(bin.as_os_str());
        m
    }

    fn st(state: AddonState, installed: Option<&str>) -> AddonStatus {
        AddonStatus {
            id: "10-thinlinc".into(),
            ticked: true,
            state,
            installed: installed.map(String::from),
            pending: None,
            auto: true,
            message: None,
        }
    }

    #[test]
    fn uninstalled_addon_tile_hidden() {
        let bin = crate::testdir::TestDir::new("menu", "hidden");
        let mut m = addon_menu(&bin);
        // No status at all: hidden, and it cannot be activated.
        assert_eq!(m.visible_tiles(), [1]);
        assert!(!m.can_activate(0));
        for s in [
            st(AddonState::Absent, None),
            st(AddonState::InstallFailed, None),
            st(AddonState::Failed, None),
            st(AddonState::Installed, None),
        ] {
            m.set_addons(vec![s]);
            assert_eq!(m.visible_tiles(), [1]);
        }
        // A status line for another add-on does not draw it.
        let mut other = st(AddonState::Installed, Some("1"));
        other.id = "20-other".into();
        m.set_addons(vec![other]);
        assert_eq!(m.visible_tiles(), [1]);
        m.set_addons(vec![st(AddonState::Installed, Some("4.21.0"))]);
        assert_eq!(m.visible_tiles(), [0, 1]);
        assert!(!m.pending_update(0));
    }

    #[test]
    fn pending_addon_tile_has_marker() {
        let bin = crate::testdir::TestDir::new("menu", "pending");
        let mut m = addon_menu(&bin);
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        assert!(m.visible(0));
        assert!(m.pending_update(0));
        assert!(!m.pending_update(1));
    }

    #[test]
    fn a_download_gives_no_update_mark() {
        let bin = crate::testdir::TestDir::new("menu", "downloading");
        let mut m = addon_menu(&bin);
        m.set_addons(vec![st(AddonState::Downloading, Some("4.21.0"))]);
        assert!(m.visible(0));
        assert!(!m.pending_update(0));
    }

    // A click on the update mark started the add-on (2026-11-26); it opens
    // FloeStore at Apps, where "Update now" is.
    #[test]
    fn the_update_mark_opens_floestore_at_apps() {
        let bin = crate::testdir::TestDir::new("menu", "mark");
        let mut m = addon_menu(&bin);
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        m.store_tab = StoreTab::ThinFloe;
        assert_eq!(m.open_packages(Instant::now()), None);
        assert!(m.store_open);
        assert_eq!(m.store_tab, StoreTab::Apps);
        assert!(m.jobs.is_empty(), "nothing started");
        // An open FloeStore is switched to Apps and raised; a dialog blocks it.
        m.store_tab = StoreTab::ThinFloe;
        assert_eq!(m.open_packages(Instant::now()), Some(Effect::Raise(WinKind::FloeStore)));
        assert_eq!(m.store_tab, StoreTab::Apps);
        m.settings_open = false;
        m.store_open = false;
        m.eject.panel_open = true;
        m.open_packages(Instant::now());
        assert!(!m.settings_open && !m.store_open);
    }

    #[test]
    fn failed_check_keeps_installed_tile() {
        let bin = crate::testdir::TestDir::new("menu", "failed");
        let mut m = addon_menu(&bin);
        m.set_addons(vec![st(AddonState::Failed, Some("4.21.0"))]);
        assert!(m.visible(0));
        assert!(!m.pending_update(0));
    }

    #[test]
    fn a_program_installed_after_the_menu_started_enables_the_tile() {
        let bin = crate::testdir::TestDir::new("menu", "late");
        let mut m = addon_menu(&bin);
        assert!(m.tiles[0].problem.is_some());
        let changed = m.set_addons(vec![st(AddonState::Installed, Some("4.21.0"))]);
        assert_eq!(changed, [0]);
        // The status says installed, the program is not there yet.
        assert!(!m.can_activate(0));
        std::fs::write(bin.join("tlclient"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(bin.join("tlclient"), std::fs::Permissions::from_mode(0o755)).unwrap();
        m.refresh_programs(bin.as_os_str());
        assert!(m.tiles[0].usable());
        assert!(m.can_activate(0));
        // The same version again changes nothing.
        assert!(m.set_addons(vec![st(AddonState::Installed, Some("4.21.0"))]).is_empty());
        // A new version does.
        assert_eq!(m.set_addons(vec![st(AddonState::Pending, Some("4.22.0"))]), [0]);
    }

    fn addon(args: &[&str]) -> Option<Effect> {
        Some(Effect::Start(Job::Addon {
            args: args.iter().map(|s| s.to_string()).collect(),
        }))
    }

    fn addon_done(m: &mut Menu, args: &[&str], code: i32) -> Option<Effect> {
        m.finished(
            JobResult::Addon {
                args: args.iter().map(|s| s.to_string()).collect(),
                status: Ok(Some(code)),
            },
            Instant::now(),
        )
    }

    /// An event on the Apps tab of FloeStore.
    fn apps(m: &mut Menu, e: AppsEvent) -> Option<Effect> {
        m.store_open = true;
        m.settings_open = false;
        m.store_tab = StoreTab::Apps;
        m.store_event(StoreEvent::Apps(e), Instant::now())
    }

    /// The add-on menu with the settings tile, on the Settings screen.
    fn settings_menu(tag: &str) -> (crate::testdir::TestDir, Menu) {
        let bin = crate::testdir::TestDir::new("menu", tag);
        let mut m = addon_menu(&bin);
        m.tiles.push(
            merge(
                &[SourceFile {
                    name: "60-settings.desktop".into(),
                    entry: desktop::parse("[Desktop Entry]\nName=Settings\nX-TF-Action=settings\n"),
                }],
                &[],
            )
            .remove(0),
        );
        assert!(!m.settings_open && !m.store_open);
        assert_eq!(m.activate(2, Instant::now()), None);
        assert!(m.settings_open);
        (bin, m)
    }

    #[test]
    fn tick_starts_install() {
        let (_d, mut m) = settings_menu("tick");
        let mut s = st(AddonState::Absent, None);
        s.ticked = false;
        m.set_addons(vec![s]);
        assert_eq!(
            apps(
                &mut m,
                AppsEvent::Tick {
                    id: "10-thinlinc".into(),
                    on: true
                }
            ),
            addon(&["install", "10-thinlinc"])
        );
        // Install now does the same for an add-on that is not installed.
        assert_eq!(addon_done(&mut m, &["install", "10-thinlinc"], 0), None);
        assert_eq!(
            apps(&mut m, AppsEvent::InstallNow("10-thinlinc".into())),
            addon(&["install", "10-thinlinc"])
        );
        // An id that is no add-on tile starts nothing.
        assert_eq!(
            apps(
                &mut m,
                AppsEvent::Tick {
                    id: "30-terminal".into(),
                    on: true
                }
            ),
            None
        );
    }

    #[test]
    fn untick_starts_remove() {
        let (_d, mut m) = settings_menu("untick");
        m.set_addons(vec![st(AddonState::Installed, Some("4.21.0"))]);
        assert_eq!(
            apps(
                &mut m,
                AppsEvent::Tick {
                    id: "10-thinlinc".into(),
                    on: false
                }
            ),
            addon(&["remove", "10-thinlinc"])
        );
    }

    #[test]
    fn update_now_starts_update() {
        let (_d, mut m) = settings_menu("update");
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        let rows = crate::settings::rows(&m);
        assert_eq!(rows.len(), 1, "one row per add-on tile");
        assert_eq!(rows[0].button, Some(RowButton::UpdateNow));
        assert_eq!(
            apps(&mut m, AppsEvent::UpdateNow("10-thinlinc".into())),
            addon(&["update", "10-thinlinc"])
        );
    }

    #[test]
    fn check_now_checks_ticked() {
        // `check` with no ids: the tool checks every ticked add-on whose
        // source may be checked automatically, and only reports the others.
        let (_d, mut m) = settings_menu("check");
        m.set_addons(vec![st(AddonState::Installed, Some("4.21.0"))]);
        assert_eq!(apps(&mut m, AppsEvent::CheckNow), addon(&["check"]));
        assert!(m.checking());
        assert_eq!(apps(&mut m, AppsEvent::CheckNow), None, "one check at a time");
        assert_eq!(addon_done(&mut m, &["check"], 1), None);
        assert!(!m.checking());
        // 75: a check or download failed; the tool logged why.
        let lines = log(&m).len();
        apps(&mut m, AppsEvent::CheckNow);
        assert_eq!(addon_done(&mut m, &["check"], 75), None);
        assert_eq!(log(&m).len(), lines, "nothing logged for exit 75");
        assert_eq!(m.store_event(StoreEvent::Back, Instant::now()), None);
        assert!(!m.settings_open && !m.store_open);
    }

    #[test]
    fn buttons_disabled_while_job_runs() {
        let (_d, mut m) = settings_menu("busy");
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        assert!(!crate::settings::rows(&m)[0].busy);
        assert!(apps(&mut m, AppsEvent::UpdateNow("10-thinlinc".into())).is_some());
        assert!(crate::settings::rows(&m)[0].busy);
        for ev in [
            AppsEvent::UpdateNow("10-thinlinc".into()),
            AppsEvent::InstallNow("10-thinlinc".into()),
            AppsEvent::Tick {
                id: "10-thinlinc".into(),
                on: false,
            },
        ] {
            assert_eq!(apps(&mut m, ev), None);
        }
        assert_eq!(addon_done(&mut m, &["update", "10-thinlinc"], 0), None);
        assert!(!crate::settings::rows(&m)[0].busy);
        // A check of every add-on holds every row.
        apps(&mut m, AppsEvent::CheckNow);
        assert!(crate::settings::rows(&m)[0].busy);
        assert_eq!(apps(&mut m, AppsEvent::UpdateNow("10-thinlinc".into())), None);
    }

    #[test]
    fn an_addon_job_that_cannot_start_is_logged() {
        let (_d, mut m) = settings_menu("nostart");
        apps(&mut m, AppsEvent::CheckNow);
        m.finished(
            JobResult::Addon {
                args: vec!["check".into()],
                status: Err("sudo could not be started: x".into()),
            },
            Instant::now(),
        );
        assert_eq!(log(&m).last().unwrap(), &warn("sudo could not be started: x."));
        assert!(!m.checking());
    }

    fn failed_install(message: &str) -> AddonStatus {
        let mut s = st(AddonState::InstallFailed, None);
        s.message = Some(message.into());
        s
    }

    #[test]
    fn retry_dialog_once_per_boot() {
        let d = crate::testdir::TestDir::new("menu", "retry");
        let marker = d.join("retry-shown");
        let mut m = addon_menu(&d);
        m.set_retry_marker(RetryMarker::load(&marker));
        m.set_addons(vec![failed_install("HTTP 404")]);
        assert_eq!(
            m.retry,
            Some(Retry {
                id: "10-thinlinc".into(),
                name: "ThinLinc".into(),
                message: Some("HTTP 404".into()),
            })
        );
        assert!(m.dialog() && !m.refuses_input());
        assert!(!m.can_activate(1), "the grid is frozen");
        assert_eq!(m.answer_retry(true), addon(&["install", "10-thinlinc"]));
        assert_eq!(m.retry, None);
        addon_done(&mut m, &["install", "10-thinlinc"], 1);
        m.set_addons(vec![failed_install("HTTP 500")]);
        assert_eq!(m.retry, None, "not twice in one boot");
        // A menu started again in the same boot remembers it.
        let mut again = addon_menu(&d);
        again.set_retry_marker(RetryMarker::load(&marker));
        again.set_addons(vec![failed_install("HTTP 500")]);
        assert_eq!(again.retry, None);
        // Not for an add-on that is not ticked, has a copy, or did not fail.
        for s in [
            {
                let mut s = failed_install("x");
                s.ticked = false;
                s
            },
            st(AddonState::Failed, Some("4.21.0")),
            st(AddonState::Absent, None),
        ] {
            let mut fresh = addon_menu(&d);
            fresh.set_addons(vec![s]);
            assert_eq!(fresh.retry, None);
        }
        // A failed check with no copy asks too.
        let mut fresh = addon_menu(&d);
        fresh.set_addons(vec![st(AddonState::Failed, None)]);
        assert!(fresh.retry.is_some());
    }

    #[test]
    fn a_held_retry_is_offered_when_let_go() {
        let d = crate::testdir::TestDir::new("menu", "held");
        let mut m = addon_menu(&d);
        m.hold_retry(true);
        m.set_addons(vec![failed_install("x")]);
        assert_eq!(m.retry, None);
        assert!(!m.dialog());
        m.hold_retry(false);
        assert!(m.retry.is_some());
    }

    #[test]
    fn later_closes_retry() {
        let d = crate::testdir::TestDir::new("menu", "later");
        let mut m = addon_menu(&d);
        m.set_addons(vec![failed_install("dpkg failed")]);
        assert!(m.retry.is_some());
        assert_eq!(m.answer_retry(false), None);
        assert_eq!(m.retry, None);
        assert!(!m.dialog());
        assert!(m.can_activate(1));
        m.set_addons(vec![failed_install("dpkg failed")]);
        assert_eq!(m.retry, None);
        // An answer without the dialog does nothing.
        assert_eq!(m.answer_retry(true), None);
    }

    #[test]
    fn a_failure_seen_on_the_apps_tab_is_asked_at_once() {
        // The grid is always shown, so the question needs no wait for it.
        let (_d, mut m, i) = store_menu("seen");
        m.activate(i, Instant::now());
        m.store_tab = StoreTab::Apps;
        m.set_addons(vec![failed_install("x")]);
        assert!(m.retry.is_some());
        assert!(m.store_open, "the store stays open under the question");
        assert_eq!(m.answer_retry(false), None);
        m.store_event(StoreEvent::Back, Instant::now());
        assert!(!m.store_open);
        assert_eq!(m.retry, None);
    }

    #[test]
    fn settings_rows_follow_the_tools_id_rule() {
        // The same table as test_addon.py's case-twin and id tests: a row the
        // tool would refuse has no buttons, and a click on it starts nothing.
        let f = |n: &str| SourceFile {
            name: format!("{n}.desktop"),
            entry: desktop::parse(&format!(
                "[Desktop Entry]\nName={n}\nExec=true\nX-TF-Source-URL=https://e.example/{n}.deb\n"
            )),
        };
        let mut m = Menu::new(
            Grid {
                tiles: merge(
                    &[f("10-thinlinc")],
                    &[
                        f("10-ThinLinc"),
                        f("my+app"),
                        f("-lead"),
                        f("trail."),
                        f("A-B"),
                        f("a-b"),
                        f(&"x".repeat(64)),
                        f(&"y".repeat(65)),
                    ],
                ),
                banner: Vec::new(),
            },
            false,
        );
        m.settings_open = true;
        m.store_open = false;
        let rows = crate::settings::rows(&m);
        let usable: Vec<(&str, bool)> = rows.iter().map(|r| (r.id.as_str(), !r.unusable)).collect();
        let x64 = "x".repeat(64);
        let y65 = "y".repeat(65);
        let mut want = vec![
            ("-lead", false),
            ("10-ThinLinc", false),
            ("10-thinlinc", true),
            ("A-B", true),
            ("a-b", false),
            ("my+app", true),
            ("trail.", false),
            (x64.as_str(), true),
            (y65.as_str(), false),
        ];
        want.sort();
        let mut got = usable.clone();
        got.sort();
        assert_eq!(got, want);
        for r in rows.iter().filter(|r| r.unusable) {
            assert_eq!(r.button, None, "{}", r.id);
            assert_eq!(r.state, crate::settings::UNUSABLE_TEXT);
            assert_eq!(apps(&mut m, AppsEvent::InstallNow(r.id.clone())), None, "{}", r.id);
            assert_eq!(
                apps(
                    &mut m,
                    AppsEvent::Tick {
                        id: r.id.clone(),
                        on: true
                    }
                ),
                None
            );
        }
        // `+` reaches the tool, and its tile is drawn once installed.
        assert_eq!(
            apps(&mut m, AppsEvent::InstallNow("my+app".into())),
            addon(&["install", "my+app"])
        );
        let mut s = st(AddonState::Installed, Some("1"));
        s.id = "my+app".into();
        m.set_addons(vec![s]);
        let i = m.tiles.iter().position(|t| t.file == "my+app.desktop").unwrap();
        assert!(m.visible(i));
    }

    fn screen(idle: u32) -> ScreenTab {
        ScreenTab { idle, error: None }
    }

    #[test]
    fn settings_opens_on_network() {
        let (_d, mut m) = settings_menu("tabs");
        assert_eq!(m.settings_tab, SettingsTab::Network);
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Screen)), None);
        assert_eq!(m.settings_tab, SettingsTab::Screen);
        assert_eq!(m.settings(SettingsEvent::Back), None);
        assert_eq!(m.activate(2, Instant::now()), None);
        assert!(m.settings_open);
        assert_eq!(m.settings_tab, SettingsTab::Network);
    }

    #[test]
    fn idle_change_asks_for_a_write() {
        let (_d, mut m) = settings_menu("idle");
        m.screen_tab = screen(300);
        assert_eq!(
            m.settings(SettingsEvent::IdleTimeout(120)),
            Some(Effect::WriteScreen { idle: 120 })
        );
        assert_eq!(m.settings(SettingsEvent::IdleTimeout(300)), None, "unchanged");
        assert_eq!(
            m.settings(SettingsEvent::IdleTimeout(0)),
            Some(Effect::WriteScreen { idle: 0 })
        );
        m.logout = Some(Logout::Confirm);
        assert_eq!(m.settings(SettingsEvent::IdleTimeout(600)), None, "not during a logout");
    }

    #[test]
    fn screen_written_queues_one_save() {
        let mut m = Menu::new(grid(), false);
        assert_eq!(m.screen_written(Ok(screen(600)), true), Some(Effect::Start(Job::Save)));
        assert!(m.save.running && !m.save.again);
        assert_eq!(m.screen_written(Ok(screen(0)), true), None);
        assert!(m.save.again);
        assert_eq!(m.screen_tab, screen(0));
        assert_eq!(
            log(&m),
            [
                ev("Screen turns off after 10 minutes."),
                ev("Saving the home directory…"),
                ev("Screen never turns off."),
            ]
        );
    }

    #[test]
    fn screen_change_does_not_save_after_failed_restore() {
        let mut m = Menu::new(grid(), true);
        assert_eq!(m.screen_written(Ok(screen(300)), true), None);
        assert!(!m.save.running);
        assert_eq!(
            log(&m),
            [
                ev("Screen turns off after 5 minutes."),
                warn(&SaveOutcome::RestoreFailed.message()),
            ]
        );
    }

    #[test]
    fn screen_written_without_signal_says_next_session() {
        let mut m = Menu::new(grid(), false);
        assert_eq!(m.screen_written(Ok(screen(60)), false), Some(Effect::Start(Job::Save)));
        assert_eq!(
            log(&m),
            [
                ev("Screen turns off after 1 minute."),
                ev("The new screen timeout applies from the next session."),
                ev("Saving the home directory…"),
            ]
        );
    }

    #[test]
    fn screen_write_error_shows_on_the_tab() {
        let mut m = Menu::new(grid(), false);
        m.screen_tab = screen(300);
        assert_eq!(m.screen_written(Err("disk full".into()), true), None);
        assert_eq!(m.screen_tab.error.as_deref(), Some("disk full"));
        assert_eq!(m.screen_tab.idle, 300);
        assert!(!m.save.running);
        assert_eq!(log(&m), [warn("disk full")]);
        // A later write that works clears it.
        m.screen_written(Ok(screen(600)), true);
        assert_eq!(m.screen_tab.error, None);
    }

    /// The Settings menu with a Restart tile (index 3), back on the grid,
    /// with an install of ThinLinc running.
    fn installing_menu(tag: &str) -> (crate::testdir::TestDir, Menu) {
        let (d, mut m) = settings_menu(tag);
        m.tiles.push(
            merge(
                &[SourceFile {
                    name: "80-reboot.desktop".into(),
                    entry: desktop::parse("[Desktop Entry]\nName=Restart\nX-TF-Action=reboot\n"),
                }],
                &[],
            )
            .remove(0),
        );
        assert_eq!(
            apps(&mut m, AppsEvent::InstallNow("10-thinlinc".into())),
            addon(&["install", "10-thinlinc"])
        );
        m.store_event(StoreEvent::Back, Instant::now());
        assert!(!m.settings_open && !m.store_open);
        (d, m)
    }

    #[test]
    fn restart_waits_for_an_addon_job() {
        let (_d, mut m) = installing_menu("wait-addon");
        let now = Instant::now();
        assert_eq!(m.activate(3, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.addon_jobs(), ["Installing ThinLinc"]);
        assert!(!m.refuses_input());
        // Nothing to signal: the job is waited for.
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert!(!m.refuses_input(), "Stay stays available");
        assert_eq!(m.tick(now + STOP_GRACE * 2), None);
        assert_eq!(
            addon_done(&mut m, &["install", "10-thinlinc"], 0),
            Some(Effect::Start(Job::Save))
        );
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
    }

    #[test]
    fn stay_while_waiting_for_an_addon_job() {
        let (_d, mut m) = installing_menu("stay-addon");
        let now = Instant::now();
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(m.choose(Choice::Stay, now), None);
        assert_eq!(m.logout, None);
        // The job ending afterwards does not resume the restart.
        assert_eq!(addon_done(&mut m, &["install", "10-thinlinc"], 0), None);
        assert_eq!(m.logout, None);
    }

    #[test]
    fn an_addon_job_ending_while_asked_goes_on() {
        let (_d, mut m) = installing_menu("addon-ends");
        let now = Instant::now();
        m.activate(3, now);
        assert_eq!(
            addon_done(&mut m, &["install", "10-thinlinc"], 1),
            Some(Effect::Start(Job::Save))
        );
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
    }

    #[test]
    fn programs_are_stopped_and_addon_jobs_waited_for() {
        let (_d, mut m) = installing_menu("both");
        let now = Instant::now();
        let id = started(&mut m, 1, now);
        m.activate(3, now);
        assert_eq!(m.logout, Some(Logout::Confirm));
        // Only the program's group is signalled.
        assert_eq!(
            m.choose(Choice::StopAndLeave, now),
            Some(Effect::Signal(vec![1000 + id as i32], Signal::Term))
        );
        assert_eq!(ran(&mut m, id, 143, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(
            addon_done(&mut m, &["install", "10-thinlinc"], 0),
            Some(Effect::Start(Job::Save))
        );
        // A program ending while asked does not go on while the job runs.
        let (_d, mut m) = installing_menu("both-asked");
        let id = started(&mut m, 1, now);
        m.activate(3, now);
        assert_eq!(ran(&mut m, id, 0, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.addon_jobs(), ["Installing ThinLinc"]);
    }

    fn push_tile(m: &mut Menu, name: &str, text: &str) -> usize {
        m.tiles.push(
            merge(
                &[SourceFile {
                    name: name.into(),
                    entry: desktop::parse(text),
                }],
                &[],
            )
            .remove(0),
        );
        m.tiles.len() - 1
    }

    fn addon_started(m: &mut Menu, args: &[&str], pgid: i32) -> Option<Effect> {
        m.finished(
            JobResult::AddonStarted {
                args: args.iter().map(|s| s.to_string()).collect(),
                pgid,
            },
            Instant::now(),
        )
    }

    const INSTALL: [&str; 2] = ["install", "10-thinlinc"];

    #[test]
    fn restart_anyway_stops_the_addon_job() {
        let (_d, mut m) = installing_menu("anyway");
        let now = Instant::now();
        assert_eq!(addon_started(&mut m, &INSTALL, 4242), None);
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(
            m.choose(Choice::LeaveAnyway, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
        assert_eq!(
            m.logout,
            Some(Logout::StoppingAddons {
                go_at: now + STOP_GRACE
            })
        );
        assert!(m.refuses_input());
        assert_eq!(m.tick(now), None);
        assert_eq!(addon_done(&mut m, &INSTALL, 143), Some(Effect::Start(Job::Save)));
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
    }

    #[test]
    fn restart_anyway_goes_on_after_the_grace() {
        let (_d, mut m) = installing_menu("anyway-grace");
        let now = Instant::now();
        m.activate(3, now);
        m.choose(Choice::StopAndLeave, now);
        // The group is not known yet: it is signalled once it is.
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None);
        assert_eq!(
            addon_started(&mut m, &INSTALL, 4243),
            Some(Effect::Signal(vec![4243], Signal::Term))
        );
        assert_eq!(m.tick(now + STOP_GRACE), Some(Effect::Start(Job::Save)));
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
        // The job ending later changes nothing; the save ends the menu.
        assert_eq!(addon_done(&mut m, &INSTALL, 143), None);
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::Saved), now), None);
        assert_eq!(m.tick(now + STOP_GRACE + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn power_off_anyway_too_but_log_out_only_waits() {
        let (_d, mut m) = installing_menu("anyway-poweroff");
        let now = Instant::now();
        let off = push_tile(
            &mut m,
            "81-poweroff.desktop",
            "[Desktop Entry]\nName=Power off\nX-TF-Action=poweroff\n",
        );
        addon_started(&mut m, &INSTALL, 4244);
        m.activate(off, now);
        m.choose(Choice::StopAndLeave, now);
        assert!(m.choose(Choice::LeaveAnyway, now).is_some());
        assert!(matches!(m.logout, Some(Logout::StoppingAddons { .. })));
        let (_d, mut m) = installing_menu("anyway-logout");
        let out = push_tile(
            &mut m,
            "80-logout.desktop",
            "[Desktop Entry]\nName=Log out\nX-TF-Action=logout\n",
        );
        addon_started(&mut m, &INSTALL, 4245);
        m.activate(out, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(m.tick(now + STOP_GRACE * 10), None);
    }

    #[test]
    fn save_on_exit_while_only_an_addon_job_is_waited_for() {
        // N3: the logout save follows once the job ends, so no extra
        // background save; if the person stays, the save is done then.
        let (_d, mut m) = installing_menu("deferred");
        let now = Instant::now();
        let sx = push_tile(
            &mut m,
            "15-sx.desktop",
            "[Desktop Entry]\nName=SX\nExec=true\nX-TF-Save-On-Exit=true\n",
        );
        let id = started(&mut m, sx, now);
        m.activate(3, now);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(ran(&mut m, id, 0, now), None);
        assert!(!m.save.running);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(addon_done(&mut m, &INSTALL, 0), Some(Effect::Start(Job::Save)));
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));

        let (_d, mut m) = installing_menu("deferred-stay");
        let sx = push_tile(
            &mut m,
            "15-sx.desktop",
            "[Desktop Entry]\nName=SX\nExec=true\nX-TF-Save-On-Exit=true\n",
        );
        let id = started(&mut m, sx, now);
        m.activate(3, now);
        assert_eq!(ran(&mut m, id, 0, now), None);
        assert_eq!(m.choose(Choice::Stay, now), Some(Effect::Start(Job::Save)));
        assert_eq!(m.logout, None);
        // Stay again later owes nothing.
        m.finished(JobResult::Saved(SaveOutcome::Saved), now);
        m.activate(3, now);
        assert_eq!(m.choose(Choice::Stay, now), None);
    }

    // The Network tab and its jobs.

    use crate::jobs::ApplyFailed;
    use crate::netfiles::{FileState, Net, WifiFile, Wired, WiredFile};
    use crate::network::{NetEvent, POLL as NET_POLL};

    const DROPPED: &str = "Network changes that were not applied were dropped.";

    fn net_loaded() -> JobResult {
        JobResult::NetLoaded(
            WifiFile {
                state: FileState::Menu,
                device: Some("wlp1".into()),
                networks: vec![Net {
                    ssid: "Home".into(),
                    hidden: false,
                    password: Some("secret123".into()),
                }],
                dns: Vec::new(),
                manageable: true,
                error: None,
            },
            WiredFile {
                state: FileState::Menu,
                wired: Wired::dhcp(),
                manageable: true,
                error: None,
            },
            vec!["wlp1".into()],
        )
    }

    /// `grid()` on a stick-booted machine, on the Network tab, files read.
    fn net_menu(restore_failed: bool) -> Menu {
        let mut m = Menu::new(grid(), restore_failed);
        m.set_usb_boot(true);
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Network;
        assert_eq!(m.finished(net_loaded(), Instant::now()), None);
        m
    }

    fn net(m: &mut Menu, e: NetEvent) -> Option<Effect> {
        m.settings(SettingsEvent::Network(e))
    }

    /// Forget the saved network and Apply.
    fn net_apply(m: &mut Menu) {
        assert_eq!(
            net(m, NetEvent::Forget("Home".into())),
            Some(Effect::Start(Job::NetApply {
                change: netfiles::Change {
                    wifi: Some(Vec::new()),
                    wired: None
                }
            }))
        );
        assert!(m.network.applying());
    }

    #[test]
    fn the_tabs_are_in_order() {
        assert_eq!(
            SettingsTab::ALL,
            [
                SettingsTab::Network,
                SettingsTab::Screen,
                SettingsTab::Keyboard,
                SettingsTab::Sound,
                SettingsTab::Status,
                SettingsTab::Machine
            ]
        );
        assert_eq!(SettingsTab::Sound.label(), "Sound");
        assert_eq!(SettingsTab::Network.label(), "Network");
        assert_eq!(SettingsTab::Keyboard.label(), "Keyboard");
    }

    #[test]
    fn the_sound_tab_sends_its_actions_to_the_osd() {
        use crate::soundtab::{SoundEvent, Volume};
        let mut m = kb_menu();
        m.settings(SettingsEvent::Tab(SettingsTab::Sound));
        // Not known: nothing is sent.
        assert_eq!(m.settings(SettingsEvent::Sound(SoundEvent::Mute(true))), None);
        m.sound.set_file(
            Some(Volume {
                percent: 40,
                muted: false,
                on: true,
                speaker: true,
            }),
            Instant::now(),
        );
        assert_eq!(
            m.settings(SettingsEvent::Sound(SoundEvent::Mute(true))),
            Some(Effect::Osd(crate::osd::Action::VolumeMuteSet(true)))
        );
        assert_eq!(
            m.settings(SettingsEvent::Sound(SoundEvent::Level {
                percent: 55,
                done: true
            })),
            Some(Effect::Osd(crate::osd::Action::VolumeSet(55)))
        );
        // A value the throttle held back goes out from the tick.
        m.settings(SettingsEvent::Sound(SoundEvent::Level {
            percent: 60,
            done: false,
        }));
        let later = Instant::now() + crate::soundtab::SEND_EVERY;
        assert_eq!(m.tick(later), Some(Effect::Osd(crate::osd::Action::VolumeSet(60))));
    }

    fn kb_menu() -> Menu {
        let mut m = Menu::new(grid(), false);
        m.settings_open = true;
        m.store_open = false;
        m.keyboard = KeyboardTab::new(crate::config::Keyboard::default(), Err("no list".into()));
        m
    }

    #[test]
    fn a_keyboard_event_starts_the_job() {
        use crate::config::Compose;
        use crate::keyboard::KbEvent;
        let mut m = kb_menu();
        let Some(Effect::Start(Job::KeyboardApply(kb))) =
            m.settings(SettingsEvent::Keyboard(KbEvent::Compose(Compose::Menu)))
        else {
            panic!("no job");
        };
        assert_eq!(kb.compose, Compose::Menu);
        assert!(m.keyboard.applying);
        // A second change waits; the result starts it.
        assert_eq!(m.settings(SettingsEvent::Keyboard(KbEvent::CapsAsCtrl(false))), None);
        let r = JobResult::KeyboardApplied {
            kb,
            result: Ok(crate::keyboard::KbOutcome::Live),
        };
        let Some(Effect::Start(Job::KeyboardApply(next))) = m.finished(r, Instant::now()) else {
            panic!("no second job");
        };
        assert!(!next.caps_as_ctrl);
    }

    #[test]
    fn a_keyboard_event_is_ignored_after_a_failed_migration() {
        use crate::keyboard::KbEvent;
        let mut m = kb_menu();
        m.config_notes.legacy = Some("old layout".into());
        assert_eq!(m.settings(SettingsEvent::Keyboard(KbEvent::CapsAsCtrl(false))), None);
        assert!(!m.keyboard.applying);
    }

    #[test]
    fn a_failed_keyboard_apply_is_logged() {
        let mut m = kb_menu();
        let kb = crate::config::Keyboard::default();
        m.finished(
            JobResult::KeyboardApplied {
                kb,
                result: Err("boom".into()),
            },
            Instant::now(),
        );
        assert_eq!(m.keyboard.note.as_deref(), Some("boom"));
    }

    #[test]
    fn a_saved_but_not_live_keyboard_apply_is_logged_as_saved() {
        use crate::keyboard::{KbEvent, KbOutcome};
        let mut m = kb_menu();
        let Some(Effect::Start(Job::KeyboardApply(kb))) =
            m.settings(SettingsEvent::Keyboard(KbEvent::CapsAsCtrl(false)))
        else {
            panic!("no job");
        };
        let r = JobResult::KeyboardApplied {
            kb,
            result: Ok(KbOutcome::Saved("the composer failed".into())),
        };
        assert_eq!(m.finished(r, Instant::now()), None);
        let lines = log(&m);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let (kind, text) = &lines[0];
        assert_eq!(*kind, Kind::Warn);
        assert!(text.contains("saved"), "{text}");
        assert!(!text.contains("not applied"), "{text}");
        assert!(text.contains("the composer failed"), "{text}");
        // Undoing the change writes the old value again.
        let undo = m.settings(SettingsEvent::Keyboard(KbEvent::CapsAsCtrl(true)));
        assert!(matches!(undo, Some(Effect::Start(Job::KeyboardApply(_)))), "{undo:?}");
    }

    #[test]
    fn back_drops_the_draft_with_a_line() {
        let mut m = net_menu(false);
        net(&mut m, NetEvent::WiredMode(true));
        // Another tab keeps the draft.
        m.settings(SettingsEvent::Tab(SettingsTab::Screen));
        assert!(m.network.band_dirty(crate::network::NetBand::Wired));
        m.settings(SettingsEvent::Back);
        assert!(!m.network.band_dirty(crate::network::NetBand::Wired));
        assert_eq!(log(&m), [warn(DROPPED)]);
        // Nothing to drop: no line.
        m.settings_open = true;
        m.store_open = false;
        m.settings(SettingsEvent::Back);
        assert_eq!(log(&m), [warn(DROPPED)]);
    }

    #[test]
    fn network_events_only_on_the_settings_screen() {
        let mut m = net_menu(false);
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(net(&mut m, NetEvent::Forget("Home".into())), None);
        assert!(!m.network.applying());
        m.settings_open = true;
        m.store_open = false;
        m.logout = Some(Logout::Confirm);
        assert_eq!(net(&mut m, NetEvent::Forget("Home".into())), None);
        assert!(!m.network.applying());
    }

    #[test]
    fn apply_while_thinlinc_runs_asks_first() {
        let mut m = net_menu(false);
        let now = Instant::now();
        m.settings_open = false;
        m.store_open = false;
        started(&mut m, 0, now);
        m.settings_open = true;
        m.store_open = false;
        assert_eq!(net(&mut m, NetEvent::Forget("Home".into())), None);
        assert!(m.network.confirm_open());
        assert!(matches!(
            net(&mut m, NetEvent::ConfirmApply),
            Some(Effect::Start(Job::NetApply { .. }))
        ));
        // A Terminal is no remote session.
        let mut m = net_menu(false);
        m.settings_open = false;
        m.store_open = false;
        started(&mut m, 1, now);
        m.settings_open = true;
        m.store_open = false;
        assert!(matches!(
            net(&mut m, NetEvent::Forget("Home".into())),
            Some(Effect::Start(Job::NetApply { .. }))
        ));
    }

    #[test]
    fn the_machine_tab_reads_its_facts_when_it_opens() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Sound;
        assert_eq!(m.tick(now), None, "Sound tab");
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Machine)), None);
        assert_eq!(m.tick(now), Some(Effect::Start(Job::MachineFacts)));
        // It shows the graphics and the network too.
        assert_eq!(m.tick(now), Some(Effect::Start(Job::Graphics)));
        assert_eq!(m.tick(now), Some(Effect::Start(Job::NetStatus)));
        assert_eq!(m.tick(now), None, "asked already");
        // No answer yet: the other bands show, this one waits.
        let panels = m.machine_panels(now);
        let titles: Vec<&str> = panels.iter().map(|p| p.title).collect();
        assert_eq!(titles, ["This machine", "Network", "Graphics"]);
        assert_eq!(panels[0].lines, [Line::note("Reading…")]);
        let f = crate::machine::Facts {
            kernel: Some("7.0.0".into()),
            ..Default::default()
        };
        assert_eq!(m.finished(JobResult::MachineFacts(f), now), None);
        let panels = m.machine_panels(now);
        let titles: Vec<&str> = panels.iter().map(|p| p.title).collect();
        assert_eq!(titles, ["This machine", "Network", "Graphics"], "no add-on installed");
        assert!(panels[0].lines.contains(&Line::row("Kernel", "7.0.0")));
        // Each opening reads again: the tab is left and opened again.
        m.settings(SettingsEvent::Tab(SettingsTab::Keyboard));
        assert_eq!(m.tick(now), None);
        m.settings(SettingsEvent::Tab(SettingsTab::Machine));
        assert_eq!(m.tick(now), Some(Effect::Start(Job::MachineFacts)));
        // And when the Settings screen opens again on it.
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.tick(now), None);
        m.settings_open = true;
        m.store_open = false;
        assert_eq!(m.tick(now), Some(Effect::Start(Job::MachineFacts)));
    }

    #[test]
    fn the_machine_tab_follows_the_network_status_but_never_reads_its_files() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.settings_open = true;
        m.store_open = false;
        m.settings(SettingsEvent::Tab(SettingsTab::Machine));
        let mut seen = Vec::new();
        for i in 0..6 {
            let at = now + crate::network::POLL * i;
            while let Some(e) = m.tick(at) {
                if e == Effect::Start(Job::NetStatus) {
                    m.finished(JobResult::NetStatus(Ok(Vec::new()), Default::default()), at);
                }
                seen.push(e);
            }
        }
        let status = seen.iter().filter(|e| **e == Effect::Start(Job::NetStatus)).count();
        assert_eq!(status, 6, "one status call per POLL: {seen:?}");
        assert!(!seen.contains(&Effect::Start(Job::NetLoad)), "{seen:?}");
        let graphics = seen.iter().filter(|e| **e == Effect::Start(Job::Graphics)).count();
        assert_eq!(graphics, 1, "{seen:?}");
        // The Network tab opened later still reads its files.
        m.settings(SettingsEvent::Tab(SettingsTab::Network));
        let later = now + crate::network::POLL * 10;
        assert_eq!(m.tick(later), Some(Effect::Start(Job::NetLoad)));
    }

    #[test]
    fn copy_sends_the_panels_to_the_clipboard() {
        let bin = crate::testdir::TestDir::new("menu", "machinecopy");
        let mut m = addon_menu(&bin);
        m.set_usb_boot(true);
        m.set_header(crate::header::Header {
            host: "thinfloe-a1b2c3".into(),
            version: Some("4.4.0".into()),
        });
        m.set_addons(vec![st(AddonState::Installed, Some("4.19.0"))]);
        m.settings_open = true;
        m.store_open = false;
        m.settings(SettingsEvent::Tab(SettingsTab::Machine));
        let now = Instant::now();
        // Nothing read yet: nothing to copy.
        assert_eq!(m.settings(SettingsEvent::MachineCopy), None);
        assert_eq!(m.tick(now), Some(Effect::Start(Job::MachineFacts)));
        let f = crate::machine::Facts {
            maker: Some("HP".into()),
            ..Default::default()
        };
        m.finished(JobResult::MachineFacts(f), now);
        let text = crate::infopanel::text(&m.machine_panels(now));
        assert_eq!(
            text,
            "This machine\nMaker: HP\nThinFloe version: 4.4.0\nBoot: USB\nHostname: thinfloe-a1b2c3\n\n\
             Add-ons\nThinLinc: 4.19.0\n\n\
             Network\nLooking for network adapters…\n\n\
             Graphics\nReading…\n"
        );
        // With the network and the graphics read, Copy takes them along.
        let wifi = crate::nettab::Iface {
            name: "wlp2s0".into(),
            kind: crate::nettab::IfKind::Wifi,
            state: crate::nettab::IfState::Connected,
            addresses: vec!["10.0.0.7/24".into()],
            ssid: Some("Home".into()),
            signal_dbm: None,
            handshake_age_s: None,
        };
        let details = crate::netdetail::Details {
            ifaces: vec![crate::netdetail::IfDetail {
                name: "wlp2s0".into(),
                driver: Some("iwlwifi".into()),
                ..Default::default()
            }],
            dns_in_use: vec!["192.168.1.1".into()],
            ..Default::default()
        };
        m.finished(JobResult::NetStatus(Ok(vec![wifi]), details), now);
        m.finished(
            JobResult::Graphics(crate::graphics::Info {
                gpus: vec![crate::graphics::Gpu {
                    card: "card1".into(),
                    ids: (0x8086, 0x1616),
                    name: None,
                    driver: Some("i915".into()),
                }],
                vaapi: crate::graphics::Vaapi::Codecs(vec![crate::graphics::Codec {
                    name: "H.264",
                    decode: true,
                    encode: false,
                }]),
            }),
            now,
        );
        let text = crate::infopanel::text(&m.machine_panels(now));
        assert!(
            text.ends_with(
                "Network\nWiFi wlp2s0\n  State: connected\n  Network: Home\n  Address: 10.0.0.7/24\n  \
                 Driver: iwlwifi\nDNS in use: 192.168.1.1\n\n\
                 Graphics\nGPU: 8086:1616\nDriver: i915\nVideo processing\n  H.264: decode\n"
            ),
            "{text}"
        );
        assert_eq!(
            m.settings(SettingsEvent::MachineCopy),
            Some(Effect::Start(Job::Copy(text)))
        );
        // The answer shows on the tab; a failure also reaches the log.
        m.finished(JobResult::Copied(Err("wl-copy: no Wayland".into())), now);
        assert_eq!(m.machine.copied, Some(Err("wl-copy: no Wayland".into())));
        assert!(
            m.log
                .lines()
                .any(|l| l.kind == Kind::Warn && l.plain().contains("no Wayland"))
        );
    }

    #[test]
    fn a_second_copy_click_waits_for_the_running_copy() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.settings_open = true;
        m.store_open = false;
        m.settings(SettingsEvent::Tab(SettingsTab::Machine));
        assert_eq!(m.tick(now), Some(Effect::Start(Job::MachineFacts)));
        m.finished(JobResult::MachineFacts(crate::machine::Facts::default()), now);
        assert!(matches!(
            m.settings(SettingsEvent::MachineCopy),
            Some(Effect::Start(Job::Copy(_)))
        ));
        assert!(m.machine.copying(), "the button is off");
        assert_eq!(m.settings(SettingsEvent::MachineCopy), None, "no second job");
        m.finished(JobResult::Copied(Ok(())), now);
        assert!(!m.machine.copying());
        assert!(matches!(
            m.settings(SettingsEvent::MachineCopy),
            Some(Effect::Start(Job::Copy(_)))
        ));
    }

    #[test]
    fn the_graphics_are_read_once_when_the_screen_tab_first_opens() {
        use crate::graphics::{Info, Vaapi};
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Sound;
        assert_eq!(m.tick(now), None, "Sound tab");
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Screen)), None);
        assert_eq!(m.tick(now), Some(Effect::Start(Job::Graphics)));
        assert_eq!(m.tick(now), None, "asked already");
        assert_eq!(m.graphics, None, "no answer yet");
        let info = Info {
            gpus: Vec::new(),
            vaapi: Vaapi::NotAvailable("vainfo exited with status 1".into()),
        };
        assert_eq!(m.finished(JobResult::Graphics(info.clone()), now), None);
        assert_eq!(m.graphics.as_ref(), Some(&info));
        // The cause is logged once, under its source.
        let logged: Vec<_> = m
            .log
            .lines()
            .filter(|l| l.source.as_deref() == Some("graphics"))
            .map(|l| (l.kind, l.plain()))
            .collect();
        assert_eq!(logged, [ev("VA-API not available: vainfo exited with status 1.")]);
        // Codecs found: nothing to log.
        let mut ok = Menu::new(grid(), false);
        let codecs = Info {
            gpus: Vec::new(),
            vaapi: Vaapi::Codecs(Vec::new()),
        };
        ok.finished(JobResult::Graphics(codecs), now);
        assert!(ok.log.lines().all(|l| l.source.as_deref() != Some("graphics")));
        // Back on the tab later: the answer stands, nothing runs again.
        m.settings(SettingsEvent::Tab(SettingsTab::Keyboard));
        assert_eq!(m.tick(now), None);
        m.settings(SettingsEvent::Tab(SettingsTab::Screen));
        assert_eq!(m.tick(now), None);
        // Nor once the Settings screen opens again.
        m.settings_open = false;
        m.store_open = false;
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Screen;
        assert_eq!(m.tick(now), None);
        // The This machine tab shares the one reading.
        m.settings(SettingsEvent::Tab(SettingsTab::Machine));
        while let Some(e) = m.tick(now) {
            assert_ne!(e, Effect::Start(Job::Graphics));
            if e == Effect::Start(Job::NetStatus) {
                break;
            }
        }
    }

    #[test]
    fn tick_polls_only_on_the_network_tab() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Sound;
        assert_eq!(m.tick(now), None, "Sound tab");
        m.settings_tab = SettingsTab::Network;
        assert_eq!(m.tick(now), Some(Effect::Start(Job::NetLoad)));
        assert_eq!(m.tick(now), Some(Effect::Start(Job::NetStatus)));
        assert_eq!(m.tick(now), None);
        m.finished(JobResult::NetStatus(Ok(Vec::new()), Default::default()), now);
        assert_eq!(m.tick(now + NET_POLL), Some(Effect::Start(Job::NetStatus)));
        m.finished(JobResult::NetStatus(Ok(Vec::new()), Default::default()), now);
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.tick(now + NET_POLL * 2), None);
    }

    #[test]
    fn restart_waits_for_network_apply() {
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        // Back during the Apply drops nothing: the change is in flight.
        m.settings(SettingsEvent::Back);
        assert!(!log(&m).contains(&warn(DROPPED)));
        assert_eq!(m.activate(4, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.root_jobs(), ["Applying network settings"]);
        assert_eq!(m.finished(JobResult::NetApplyStarted { pgid: 4242 }, now), None);
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(
            m.choose(Choice::LeaveAnyway, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
        // Ended: the logout save follows, and covers the change.
        assert_eq!(
            m.finished(JobResult::NetApplied(Ok(())), now),
            Some(Effect::Start(Job::Save))
        );
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
        assert!(!m.deferred_save);
    }

    #[test]
    fn stay_after_a_network_apply_saves() {
        // A program still runs while the Apply ends: the logout save may
        // never come, so Stay saves.
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        m.settings(SettingsEvent::Back);
        started(&mut m, 1, now);
        let i = m.tiles.iter().position(|t| t.action == Action::Logout).unwrap();
        assert_eq!(m.activate(i, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.finished(JobResult::NetApplied(Ok(())), now), None);
        assert!(!m.save.running);
        assert_eq!(m.choose(Choice::Stay, now), Some(Effect::Start(Job::Save)));
    }

    #[test]
    fn restart_anyway_stops_an_apply_started_late() {
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        m.settings(SettingsEvent::Back);
        m.activate(4, now);
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None, "no group known yet");
        assert_eq!(
            m.finished(JobResult::NetApplyStarted { pgid: 77 }, now),
            Some(Effect::Signal(vec![77], Signal::Term))
        );
    }

    #[test]
    fn network_apply_queues_one_save() {
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        assert_eq!(m.finished(JobResult::NetApplyStarted { pgid: 9 }, now), None);
        assert_eq!(m.root_jobs(), ["Applying network settings"]);
        assert_eq!(
            m.finished(JobResult::NetApplied(Ok(())), now),
            Some(Effect::Start(Job::Save))
        );
        assert!(m.save.running && !m.save.again);
        assert!(m.root_jobs().is_empty());
        // The files are read again.
        assert_eq!(m.tick(now), Some(Effect::Start(Job::NetLoad)));
        // A take-over while that save runs queues one more.
        m.finished(
            JobResult::NetLoaded(
                WifiFile {
                    state: FileState::Hand,
                    device: None,
                    networks: Vec::new(),
                    dns: Vec::new(),
                    manageable: true,
                    error: None,
                },
                WiredFile {
                    state: FileState::Menu,
                    wired: Wired::dhcp(),
                    manageable: true,
                    error: None,
                },
                Vec::new(),
            ),
            now,
        );
        assert_eq!(
            net(&mut m, NetEvent::TakeOver("wifi")),
            Some(Effect::Start(Job::NetTakeOver { which: "wifi" }))
        );
        assert_eq!(m.finished(JobResult::NetTakenOver(Ok(())), now), None);
        assert!(m.save.again);
        assert_eq!(
            log(&m),
            [
                ev("Network settings applied."),
                ev("Saving the home directory…"),
                ev("The WiFi settings are now managed by the menu."),
            ]
        );
    }

    #[test]
    fn network_apply_failure_is_logged_and_not_saved() {
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        assert_eq!(
            m.finished(
                JobResult::NetApplied(Err(ApplyFailed {
                    reason: "no link".into(),
                    home_changed: false
                })),
                now
            ),
            None
        );
        assert!(!m.save.running);
        assert_eq!(m.network.error(), Some((crate::network::NetBand::Wifi, "no link")));
        assert_eq!(log(&m), [warn("Network settings not applied: no link")]);
        // An answer nobody asked for is dropped.
        assert_eq!(m.finished(JobResult::NetApplied(Ok(())), now), None);
        assert_eq!(m.finished(JobResult::NetApplyStarted { pgid: 3 }, now), None);
        assert_eq!(m.network.pgid(), None);
    }

    #[test]
    fn a_home_not_put_back_is_saved() {
        let mut m = net_menu(false);
        let now = Instant::now();
        net_apply(&mut m);
        let failed = ApplyFailed {
            reason: "x; generated/wifi.yaml could not be restored: busy".into(),
            home_changed: true,
        };
        assert_eq!(
            m.finished(JobResult::NetApplied(Err(failed)), now),
            Some(Effect::Start(Job::Save))
        );
        assert_eq!(
            log(&m),
            [
                warn("Network settings not applied: x; generated/wifi.yaml could not be restored: busy"),
                ev("Saving the home directory…"),
            ]
        );
    }

    #[test]
    fn network_apply_after_failed_restore_does_not_save() {
        let mut m = net_menu(true);
        let now = Instant::now();
        net_apply(&mut m);
        assert_eq!(m.finished(JobResult::NetApplied(Ok(())), now), None);
        assert!(!m.save.running);
        assert_eq!(
            log(&m),
            [
                ev("Network settings applied."),
                warn(&SaveOutcome::RestoreFailed.message())
            ]
        );
    }

    #[test]
    fn screen_written_still_saves() {
        let mut m = Menu::new(grid(), false);
        assert_eq!(m.screen_written(Ok(screen(300)), true), Some(Effect::Start(Job::Save)));
        let mut m = Menu::new(grid(), true);
        assert_eq!(m.screen_written(Ok(screen(300)), true), None);
        assert_eq!(
            log(&m),
            [
                ev("Screen turns off after 5 minutes."),
                warn(&SaveOutcome::RestoreFailed.message())
            ]
        );
    }

    #[test]
    fn netboot_offers_no_fixed_address() {
        let mut m = Menu::new(grid(), false);
        m.settings_open = true;
        m.store_open = false;
        m.finished(net_loaded(), Instant::now());
        net(&mut m, NetEvent::WiredMode(true));
        assert!(
            !m.network.band_dirty(crate::network::NetBand::Wired),
            "netboot is the default"
        );
        m.set_usb_boot(true);
        m.finished(net_loaded(), Instant::now());
        net(&mut m, NetEvent::WiredMode(true));
        assert!(m.network.band_dirty(crate::network::NetBand::Wired));
    }

    // The Upgrade screen and its write job.

    use crate::drives::{Drive, Mode};
    use crate::release::Release;
    use crate::upgrade::{Outcome, POLL, Stage};
    use crate::upgrade_proto::Msg;

    /// The index of the FloeStore tile in `upgrade_menu`.
    const UPGRADE: usize = 6;
    const REBOOT: usize = 4;
    const LOGOUT: usize = 3;

    fn shipped_upgrade_text() -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        std::fs::read_to_string(dir.join("50-upgrade-image.desktop")).unwrap()
    }

    /// `grid()` with the shipped FloeStore tile, booted from a stick, 4.0.0.
    fn upgrade_menu() -> Menu {
        let mut g = grid();
        g.tiles.push(
            merge(
                &[SourceFile {
                    name: "50-upgrade-image.desktop".into(),
                    entry: desktop::parse(&shipped_upgrade_text()),
                }],
                &[],
            )
            .remove(0),
        );
        assert_eq!(g.tiles[UPGRADE].action, Action::Upgrade);
        let mut m = Menu::new(g, false);
        m.set_usb_boot(true);
        m.set_installed(Some("4.0.0".into()));
        m
    }

    fn usb_stick(device: &str, id: &str) -> Drive {
        Drive {
            device: device.into(),
            model: "SanDisk Cruzer".into(),
            size_bytes: 16_008_609_792,
            serial: Some("AA1".into()),
            transport: Some("usb".into()),
            removable: true,
            mounted: false,
            automounted: false,
            is_boot: false,
            is_thinfloe: false,
            has_tl_old: false,
            has_tl_new: false,
            examined: true,
            id: id.into(),
            fits: Some(true),
            version: None,
        }
    }

    fn boot_stick() -> Drive {
        Drive {
            is_boot: true,
            mounted: true,
            is_thinfloe: true,
            ..usb_stick("/dev/sda", "sn-B:1:1")
        }
    }

    fn release() -> Release {
        Release {
            latest: Some("4.1.0".into()),
            image_bytes: Some(3_100_000_000),
            ..Release::default()
        }
    }

    /// Press the tile, answer the check and one drive list.
    fn opened(m: &mut Menu, drives: Vec<Drive>, now: Instant) {
        assert_eq!(
            m.activate(UPGRADE, now),
            Some(Effect::Start(Job::UpgradeCheck { source: None }))
        );
        assert!(m.store_open);
        let rel = JobResult::Release {
            custom: false,
            result: Ok(release()),
        };
        assert_eq!(m.finished(rel, now), None);
        assert_eq!(m.tick(now), Some(Effect::Start(Job::Drives { all: false })));
        let list = JobResult::Drives {
            all: false,
            result: Ok(drives),
        };
        assert_eq!(m.finished(list, now), None);
    }

    /// Choose `drive` and `mode` and confirm; the write job is asked for.
    fn confirmed(m: &mut Menu, drive: Drive, mode: Mode, now: Instant) {
        let device = drive.device.clone();
        opened(m, vec![drive], now);
        assert_eq!(m.upgrade_event(UpgradeEvent::Choose(device), now), None);
        assert_eq!(m.upgrade_event(UpgradeEvent::Mode(mode), now), None);
        let Some(Effect::Start(Job::UpgradeWrite { args })) = m.upgrade_event(UpgradeEvent::Confirm, now) else {
            panic!("no write started")
        };
        assert!(args.contains(&"--expect-id".to_string()), "{args:?}");
        assert!(m.upgrade.writing());
    }

    /// A write of `drive` runs, in process group 4242.
    fn writing(m: &mut Menu, drive: Drive, mode: Mode, now: Instant) {
        confirmed(m, drive, mode, now);
        assert_eq!(m.finished(JobResult::UpgradeStarted { pgid: 4242 }, now), None);
    }

    fn fresh_write(m: &mut Menu, now: Instant) {
        writing(m, usb_stick("/dev/sdb", "sn-A:1:1"), Mode::Fresh, now);
        assert!(m.upgrade.fresh_running());
    }

    fn msg(m: &mut Menu, msg: Msg) -> Option<Effect> {
        m.finished(JobResult::UpgradeMsg(msg), Instant::now())
    }

    fn upgrade_ended(m: &mut Menu, status: Result<Option<i32>, String>) -> Option<Effect> {
        m.finished(JobResult::UpgradeEnded { status }, Instant::now())
    }

    fn no_kill(e: &Option<Effect>) -> bool {
        !matches!(e, Some(Effect::Signal(_, Signal::Kill)))
    }

    // The title "Upgrade to 4.1.0" did not fit the tile (2026-11-26): the
    // name stays, the release goes on the second line.
    #[test]
    fn a_newer_release_gives_the_tile_a_note_and_keeps_its_name() {
        let mut m = upgrade_menu();
        // No release known yet.
        assert_eq!(m.release_note(UPGRADE), None);
        assert!(!m.pending_update(UPGRADE));
        m.upgrade.release_file(release());
        assert_eq!(m.upgrade.installed.as_deref(), Some("4.0.0"));
        assert_eq!(m.release_note(UPGRADE).as_deref(), Some("4.1.0 available"));
        assert_eq!(m.tiles[UPGRADE].name, "FloeStore");
        // The note replaces the update mark on this tile.
        assert!(!m.pending_update(UPGRADE));
        assert_eq!(m.release_note(0), None);
        assert!(!m.pending_update(0));
        // Only the new release, as it names itself.
        m.set_installed(Some("4.0.3".into()));
        assert_eq!(m.release_note(UPGRADE).as_deref(), Some("4.1.0 available"));
        // The installed version is not known: no note.
        m.set_installed(None);
        assert_eq!(m.upgrade.installed, None);
        assert_eq!(m.release_note(UPGRADE), None);
        // Already on it.
        m.set_installed(Some("4.1.0".into()));
        assert_eq!(m.release_note(UPGRADE), None);
        // A reworded tile keeps its name and gets the note.
        m.set_installed(Some("4.0.0".into()));
        let shipped = SourceFile {
            name: "50-upgrade-image.desktop".into(),
            entry: desktop::parse(&shipped_upgrade_text()),
        };
        let user = SourceFile {
            name: "50-upgrade-image.desktop".into(),
            entry: desktop::parse("[Desktop Entry]\nName=Neu\n"),
        };
        m.tiles[UPGRADE] = merge(&[shipped], &[user]).remove(0);
        assert_eq!(m.tiles[UPGRADE].name, "Neu");
        assert_eq!(m.release_note(UPGRADE).as_deref(), Some("4.1.0 available"));
        assert!(!m.pending_update(UPGRADE));
    }

    #[test]
    fn pressing_the_tile_checks_and_then_polls() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        assert_eq!(
            m.activate(UPGRADE, now),
            Some(Effect::Start(Job::UpgradeCheck { source: None }))
        );
        assert!(m.store_open);
        assert!(m.can_activate(0), "the grid stays usable beside the panel");
        assert_eq!(m.tick(now), Some(Effect::Start(Job::Drives { all: false })));
        assert_eq!(m.tick(now), None, "one list at a time");
        let list = JobResult::Drives {
            all: false,
            result: Ok(vec![usb_stick("/dev/sdb", "sn-A:1:1")]),
        };
        assert_eq!(m.finished(list, now), None);
        assert_eq!(m.upgrade.drives.len(), 1);
        assert_eq!(m.tick(now), None);
        assert_eq!(m.tick(now + POLL), Some(Effect::Start(Job::Drives { all: false })));
        // Back on the grid nothing is polled.
        assert_eq!(m.upgrade_event(UpgradeEvent::Back, now), None);
        assert!(!m.settings_open && !m.store_open);
        let list = JobResult::Drives {
            all: false,
            result: Ok(vec![]),
        };
        m.finished(list, now);
        assert_eq!(m.tick(now + POLL * 5), None);
    }

    #[test]
    fn a_drive_list_that_cannot_start_keeps_polling() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        m.activate(UPGRADE, now);
        assert_eq!(m.tick(now), Some(Effect::Start(Job::Drives { all: false })));
        let failed = JobResult::Drives {
            all: false,
            result: Err("sudo could not be started: No such file or directory".into()),
        };
        assert_eq!(m.finished(failed, now), None);
        assert!(
            log(&m).contains(&warn(
                "drive list failed: sudo could not be started: No such file or directory"
            )),
            "{:?}",
            log(&m)
        );
        assert_eq!(m.tick(now + POLL), Some(Effect::Start(Job::Drives { all: false })));
    }

    #[test]
    fn a_check_that_cannot_start_can_be_asked_again() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        m.activate(UPGRADE, now);
        let failed = JobResult::Release {
            custom: false,
            result: Err("sudo could not be started: denied".into()),
        };
        assert_eq!(m.finished(failed, now), None);
        assert_eq!(
            m.upgrade.release.error.as_deref(),
            Some("sudo could not be started: denied")
        );
        assert_eq!(
            m.upgrade_event(UpgradeEvent::CheckNow, now),
            Some(Effect::Start(Job::UpgradeCheck { source: None }))
        );
    }

    #[test]
    fn a_write_that_cannot_start_ends_the_job() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        confirmed(&mut m, usb_stick("/dev/sdb", "sn-A:1:1"), Mode::Fresh, now);
        assert!(m.active(UPGRADE));
        assert_eq!(
            upgrade_ended(&mut m, Err("sudo could not be started: denied".into())),
            None
        );
        assert!(!m.upgrade.writing());
        assert!(!m.active(UPGRADE));
        assert!(matches!(m.upgrade.stage, Stage::Finished(Outcome::NoResult { .. })));
        assert!(
            log(&m).contains(&warn("sudo could not be started: denied.")),
            "{:?}",
            log(&m)
        );
        // Nothing holds the session's end any more.
        m.upgrade_event(UpgradeEvent::Back, now);
        assert_eq!(m.activate(REBOOT, now), Some(Effect::Start(Job::Save)));
    }

    #[test]
    fn cancel_signals_the_write_once_its_group_is_known() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        let mut d = usb_stick("/dev/sdb", "sn-A:1:1");
        d.is_thinfloe = true;
        confirmed(&mut m, d, Mode::Upgrade, now);
        // Not known yet: the signal goes out with the start.
        assert_eq!(m.upgrade_event(UpgradeEvent::Cancel, now), None);
        assert_eq!(
            m.finished(JobResult::UpgradeStarted { pgid: 4242 }, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
        // A fresh install asks first.
        let mut m = upgrade_menu();
        fresh_write(&mut m, now);
        assert_eq!(m.upgrade_event(UpgradeEvent::Cancel, now), None);
        assert_eq!(
            m.upgrade_event(UpgradeEvent::CancelYes, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
    }

    #[test]
    fn restart_waits_for_the_write_and_anyway_warns_on_fresh() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        fresh_write(&mut m, now);
        assert_eq!(m.upgrade_event(UpgradeEvent::Back, now), None);
        assert!(!m.settings_open && !m.store_open);
        let prog = started(&mut m, 1, now);
        assert_eq!(m.activate(REBOOT, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.root_jobs(), ["Writing SanDisk Cruzer"]);
        // Only the program's group is stopped, and only it is killed.
        assert_eq!(
            m.choose(Choice::StopAndLeave, now),
            Some(Effect::Signal(vec![1000 + prog as i32], Signal::Term))
        );
        assert_eq!(
            m.tick(now + STOP_GRACE),
            Some(Effect::Signal(vec![1000 + prog as i32], Signal::Kill))
        );
        assert_eq!(ran(&mut m, prog, 137, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert!(!m.refuses_input(), "Stay and Restart anyway are offered");
        assert_eq!(m.tick(now + STOP_GRACE * 4), None, "the write is waited for");
        // The dialog can say the stick will not start: a fresh install has
        // written to it.
        assert!(!m.upgrade.fresh_touched());
        assert_eq!(msg(&mut m, Msg::Touched), None);
        assert!(m.upgrade.fresh_touched());
        assert_eq!(
            m.choose(Choice::LeaveAnyway, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
        assert_eq!(
            m.logout,
            Some(Logout::StoppingAddons {
                go_at: now + STOP_GRACE
            })
        );
        for t in [now, now + STOP_GRACE / 2] {
            let e = m.tick(t);
            assert!(no_kill(&e), "{e:?}");
        }
        assert_eq!(
            msg(
                &mut m,
                Msg::Result {
                    ok: false,
                    reason: "cancelled".into()
                }
            ),
            None
        );
        assert_eq!(upgrade_ended(&mut m, Ok(Some(130))), Some(Effect::Start(Job::Save)));
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
        assert!(
            m.upgrade
                .outcome_text()
                .0
                .contains("will not start until it is written again")
        );

        // A write that does not end within the grace is never killed: the
        // menu goes on, the shutdown ends it.
        let mut m = upgrade_menu();
        fresh_write(&mut m, now);
        m.upgrade_event(UpgradeEvent::Back, now);
        m.activate(REBOOT, now);
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(
            m.choose(Choice::LeaveAnyway, now),
            Some(Effect::Signal(vec![4242], Signal::Term))
        );
        let job = m.upgrade.job_name().unwrap();
        assert_eq!(m.tick(now + STOP_GRACE), Some(Effect::Start(Job::Save)));
        assert!(
            log(&m).contains(&(Kind::Warn, format!("{job} did not stop in time; going on anyway."))),
            "{:?}",
            log(&m)
        );
        for k in 1..20 {
            let e = m.tick(now + STOP_GRACE * k);
            assert!(no_kill(&e), "{e:?}");
        }
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::Saved), now), None);
        for k in 1..20 {
            let e = m.tick(now + STOP_GRACE * k + LOGOUT_PAUSE);
            assert!(no_kill(&e), "{e:?}");
        }
        assert_eq!(m.tick(now + STOP_GRACE + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn restart_anyway_before_the_write_group_is_known() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        confirmed(&mut m, usb_stick("/dev/sdb", "sn-A:1:1"), Mode::Fresh, now);
        m.upgrade_event(UpgradeEvent::Back, now);
        m.activate(REBOOT, now);
        m.choose(Choice::StopAndLeave, now);
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None);
        assert_eq!(
            m.finished(JobResult::UpgradeStarted { pgid: 4243 }, now),
            Some(Effect::Signal(vec![4243], Signal::Term))
        );
    }

    #[test]
    fn log_out_only_waits_for_the_write() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        let mut d = usb_stick("/dev/sdb", "sn-A:1:1");
        d.is_thinfloe = true;
        writing(&mut m, d, Mode::Upgrade, now);
        m.upgrade_event(UpgradeEvent::Back, now);
        assert_eq!(m.activate(LOGOUT, now), None);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(m.root_jobs(), ["Upgrading SanDisk Cruzer"]);
        assert_eq!(m.choose(Choice::StopAndLeave, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        assert_eq!(m.choose(Choice::LeaveAnyway, now), None);
        assert_eq!(m.logout, Some(Logout::WaitAddons));
        for k in 0..20 {
            assert_eq!(m.tick(now + STOP_GRACE * k), None);
        }
        msg(
            &mut m,
            Msg::Result {
                ok: true,
                reason: String::new(),
            },
        );
        assert_eq!(upgrade_ended(&mut m, Ok(Some(0))), Some(Effect::Start(Job::Save)));
        assert!(matches!(m.logout, Some(Logout::Saving { .. })));
        // The write ending while the question is still up goes on, too.
        let mut m = upgrade_menu();
        fresh_write(&mut m, now);
        m.upgrade_event(UpgradeEvent::Back, now);
        m.activate(LOGOUT, now);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(upgrade_ended(&mut m, Ok(Some(1))), Some(Effect::Start(Job::Save)));
    }

    #[test]
    fn back_while_writing_keeps_the_job_and_the_tile_shows_it() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        fresh_write(&mut m, now);
        assert_eq!(m.upgrade.stage, Stage::Running);
        assert_eq!(m.upgrade_event(UpgradeEvent::Back, now), None);
        assert!(!m.settings_open && !m.store_open);
        assert!(m.upgrade.writing());
        assert_eq!(m.upgrade.pgid(), Some(4242));
        assert!(m.active(UPGRADE));
        assert!(m.can_activate(UPGRADE));
        m.activate(UPGRADE, now);
        assert!(m.store_open);
        assert_eq!(m.upgrade.stage, Stage::Running);
        assert_eq!(m.tick(now + POLL), None, "no drive list while writing");
    }

    #[test]
    fn restart_now_after_a_boot_stick_upgrade_takes_the_restart_steps() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        writing(&mut m, boot_stick(), Mode::Upgrade, now);
        msg(
            &mut m,
            Msg::Result {
                ok: true,
                reason: String::new(),
            },
        );
        assert_eq!(upgrade_ended(&mut m, Ok(Some(0))), None);
        assert_eq!(
            m.upgrade.stage,
            Stage::Finished(Outcome::Done {
                boot_stick: true,
                late_cancel: false
            })
        );
        assert_eq!(
            m.upgrade_event(UpgradeEvent::RestartNow, now),
            Some(Effect::Start(Job::Save))
        );
        assert_eq!(m.ending, Action::Reboot);
        assert_eq!(m.logout, Some(Logout::Saving { since: now }));
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::Saved), now), None);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn the_retry_dialog_is_offered_beside_the_open_store() {
        let d = crate::testdir::TestDir::new("menu", "upgrade-retry");
        let mut m = addon_menu(&d);
        let up = push_tile(&mut m, "50-upgrade-image.desktop", &shipped_upgrade_text());
        m.set_usb_boot(true);
        let now = Instant::now();
        assert!(m.activate(up, now).is_some());
        assert!(m.store_open);
        m.set_addons(vec![failed_install("HTTP 404")]);
        assert_eq!(m.retry.as_ref().map(|r| r.id.as_str()), Some("10-thinlinc"));
        assert!(m.store_open);
    }

    fn mon_head(name: &str, x: i32) -> crate::heads::Head {
        crate::heads::Head {
            name: name.into(),
            make: "Dell".into(),
            model: "U".into(),
            serial: String::new(),
            phys_mm: (0, 0),
            enabled: true,
            modes: vec![crate::heads::Mode {
                w: 1920,
                h: 1080,
                refresh_mhz: 60_000,
                preferred: true,
            }],
            current: Some(0),
            pos: (x, 0),
            rotation: crate::heads::Rotation::Normal,
        }
    }

    /// `grid()` with two monitors reported and no layout file.
    fn mon_menu() -> Menu {
        let mut m = Menu::new(grid(), false);
        let heads = vec![mon_head("DP-1", 0), mon_head("DP-2", 1920)];
        assert_eq!(m.heads_changed(heads), Some(Effect::Start(Job::MonLoad)));
        assert_eq!(
            m.finished(
                JobResult::MonLoaded(Ok(None), crate::monitors::MonSource::Missing),
                Instant::now()
            ),
            None
        );
        m
    }

    #[test]
    fn the_monitor_apply_runs_as_jobs_and_reverts_from_the_tick() {
        let now = Instant::now();
        let mut m = mon_menu();
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Screen;
        m.monitors_event(MonEvent::Select("DP-2".into()), now);
        assert_eq!(m.monitors_event(MonEvent::MenuHere, now), None);
        let Some(Effect::Start(Job::MonApply {
            profiles, menu_output, ..
        })) = m.monitors_event(MonEvent::Apply, now)
        else {
            panic!("no Apply job")
        };
        assert_eq!(profiles[0].menu_output.as_deref(), Some("DP-2"));
        assert_eq!(menu_output.as_deref(), Some("DP-2"));
        assert_eq!(m.finished(JobResult::MonApplied(Ok(())), now), None);
        // The countdown runs on whatever the screen shows.
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.tick(now + Duration::from_secs(14)), None);
        assert_eq!(
            m.tick(now + Duration::from_secs(15)),
            Some(Effect::Start(Job::MonRevert))
        );
        assert_eq!(m.finished(JobResult::MonReverted(Ok(())), now), None);
        assert_eq!(
            m.log.last().unwrap().plain(),
            "The previous monitor arrangement is back."
        );
        assert_eq!(m.monitors.menu_output(), None);
    }

    #[test]
    fn under_the_keep_question_the_settings_tile_raises_settings() {
        let now = Instant::now();
        let mut m = mon_menu();
        m.tiles.extend(merge(
            &[SourceFile {
                name: "20-settings.desktop".into(),
                entry: desktop::parse("[Desktop Entry]\nName=Settings\nX-TF-Action=settings\n"),
            }],
            &[],
        ));
        let settings = m.tiles.len() - 1;
        assert_eq!(m.activate(settings, now), None, "opens Settings");
        assert!(m.settings_open);
        m.settings_tab = SettingsTab::Screen;
        m.monitors_event(MonEvent::Select("DP-2".into()), now);
        m.monitors_event(MonEvent::MenuHere, now);
        assert!(matches!(
            m.monitors_event(MonEvent::Apply, now),
            Some(Effect::Start(Job::MonApply { .. }))
        ));
        assert_eq!(m.finished(JobResult::MonApplied(Ok(())), now), None);
        assert!(m.monitors.question_up() && m.dialog());
        assert!(!m.can_activate(1), "the Terminal tile waits for the answer");
        assert!(m.can_activate(settings));
        assert_eq!(m.activate(settings, now), Some(Effect::Raise(WinKind::Settings)));
        // Beside another question it waits too.
        m.eject.panel_open = true;
        assert!(!m.can_activate(settings));
    }

    #[test]
    fn a_keep_that_fails_is_logged_and_saves_nothing() {
        let now = Instant::now();
        let mut m = mon_menu();
        assert!(m.monitors_event(MonEvent::Apply, now).is_some());
        assert_eq!(m.finished(JobResult::MonApplied(Ok(())), now), None);
        assert!(matches!(
            m.monitors_event(MonEvent::Keep, now),
            Some(Effect::Start(Job::MonKeep { .. }))
        ));
        assert_eq!(m.finished(JobResult::MonKept(Err("EISDIR".into())), now), None);
        assert!(m.log.last().unwrap().plain().contains("could not be confirmed: EISDIR"));
    }

    #[test]
    fn a_kept_monitor_layout_saves_the_home() {
        let now = Instant::now();
        let mut m = mon_menu();
        m.settings_open = true;
        m.store_open = false;
        assert!(matches!(
            m.settings(SettingsEvent::Monitors(MonEvent::Apply)),
            Some(Effect::Start(Job::MonApply { .. }))
        ));
        assert_eq!(m.finished(JobResult::MonApplied(Ok(())), now), None);
        assert!(matches!(
            m.monitors_event(MonEvent::Keep, now),
            Some(Effect::Start(Job::MonKeep { .. }))
        ));
        assert_eq!(
            m.finished(JobResult::MonKept(Ok(())), now),
            Some(Effect::Start(Job::Save))
        );
        // A failed Apply says why in the log.
        assert!(m.monitors_event(MonEvent::Apply, now).is_some());
        assert_eq!(
            m.finished(JobResult::MonApplied(Err("kanshi stopped at once".into())), now),
            None
        );
        assert!(m.log.last().unwrap().plain().contains("kanshi stopped at once"));
    }

    #[test]
    fn the_screen_tab_notes_a_running_thinlinc() {
        let now = Instant::now();
        let mut m = mon_menu();
        assert!(!m.monitors.thinlinc_note());
        let id = started(&mut m, 0, now);
        assert!(m.monitors.thinlinc_note());
        ran(&mut m, id, 0, now);
        assert!(!m.monitors.thinlinc_note());
        // A Terminal is no ThinLinc.
        started(&mut m, 1, now);
        assert!(!m.monitors.thinlinc_note());
    }

    #[test]
    fn skipped_status_lines_open_the_log_once() {
        let mut m = Menu::new(grid(), false);
        let layout = crate::status::layout::parse(b"clock 1x1 1x1\n", &crate::status::offered);
        let note = "status line 1 skipped: expected '<id> <w>x<h>', got 'clock 1x1 1x1'";
        assert_eq!(layout.notes, [note]);
        m.set_status_layout(layout.clone());
        assert_eq!(log(&m).last().unwrap(), &warn(note));
        let lines = log(&m).len();
        // The same file read again (the menu's own write, a touch) says
        // nothing new.
        m.set_status_layout(layout);
        assert_eq!(log(&m).len(), lines);
        assert!(m.banner.is_empty(), "--check names the layout notes itself");
    }

    #[test]
    fn the_menus_rewrite_of_a_hand_edited_file_logs_its_notes_no_second_time() {
        let mut m = Menu::new(grid(), false);
        let parse = |t: &[u8]| {
            let mut l = crate::status::layout::parse(t, &crate::status::offered);
            crate::status::layout::complete(&mut l, &crate::status::descriptors());
            l
        };
        let hand = parse(b"# mine\n\nups 2x1\n");
        assert_eq!(hand.notes, ["status line 3: unknown element 'ups' kept but not shown"]);
        m.set_status_layout(hand);
        let lines = log(&m).len();
        let Some(Effect::Start(Job::StatusSave(Some(text)))) =
            m.status_event(StatusEvent::Shown("clock".into(), false))
        else {
            panic!("a change writes the file");
        };
        m.finished(JobResult::StatusSaved(Ok(())), Instant::now());
        // The rewrite puts the line elsewhere; it is the same note.
        let again = parse(text.as_bytes());
        assert_eq!(again.notes, ["status line 2: unknown element 'ups' kept but not shown"]);
        m.set_status_layout(again);
        assert_eq!(log(&m).len(), lines, "{:?}", log(&m));
    }

    #[test]
    fn a_refused_file_is_not_rewritten_until_a_change() {
        let mut m = Menu::new(grid(), false);
        let mut layout = crate::status::layout::parse(&[0xff, b'\n'], &crate::status::offered);
        crate::status::layout::complete(&mut layout, &crate::status::descriptors());
        assert!(layout.refused);
        m.set_status_layout(layout);
        assert!(m.status.layout.refused);
        assert_eq!(m.status.layout.choices, crate::status::Area::shipped().layout.choices);
        let now = Instant::now();
        for _ in 0..3 {
            let e = m.tick(now);
            assert!(!matches!(e, Some(Effect::Start(Job::StatusSave(_)))), "{e:?}");
        }
        // A change writes the whole list, and the file counts as the menu's.
        let text = crate::status::layout::to_text(&m.status.layout);
        assert_eq!(m.save_status(), Some(Effect::Start(Job::StatusSave(Some(text)))));
        assert!(!m.status.layout.refused);
    }

    #[test]
    fn a_failed_status_write_is_logged_and_kept_for_the_tab() {
        let mut m = Menu::new(grid(), false);
        let now = Instant::now();
        let r = m.finished(JobResult::StatusSaved(Err("disk full".into())), now);
        assert_eq!(r, None);
        assert_eq!(
            log(&m).last().unwrap(),
            &warn("The status layout could not be saved: disk full.")
        );
        assert_eq!(m.status_error.as_deref(), Some("disk full"));
        m.finished(JobResult::StatusSaved(Ok(())), now);
        assert_eq!(m.status_error, None);
    }

    #[test]
    fn a_reading_starts_the_battery_pages_again() {
        let mut m = Menu::new(grid(), false);
        let t0 = Instant::now();
        m.set_battery(Vec::new(), t0);
        assert_eq!(m.battery_since, Some(t0));
        let t1 = t0 + std::time::Duration::from_secs(7);
        m.set_battery(Vec::new(), t1);
        assert_eq!(m.status_sources().battery_since, Some(t1));
    }

    #[test]
    fn the_public_answer_shows_only_while_the_switch_is_on() {
        use crate::publicip::{Answer, PublicIpPrefs};
        let mut m = Menu::new(grid(), false);
        let a = Answer::Addr("203.0.113.7".parse().unwrap());
        m.set_public_ip(Some(a.clone()));
        assert_eq!(m.status_sources().public_ip, None, "off by default");
        m.network.set_public_ip(PublicIpPrefs {
            on: true,
            url: String::new(),
        });
        assert_eq!(m.status_sources().public_ip, Some(&a));
        m.set_public_ip(None);
        assert_eq!(m.status_sources().public_ip, None, "no answer yet");
    }

    fn status_settings() -> Menu {
        let mut m = Menu::new(grid(), false);
        m.set_status_layout(crate::status::layout_from(&crate::config::StatusCfg::default()));
        m.settings_open = true;
        m.store_open = false;
        m.settings_tab = SettingsTab::Status;
        m
    }

    fn written(e: Option<Effect>) -> Option<Option<String>> {
        match e {
            Some(Effect::Start(Job::StatusSave(t))) => Some(t),
            _ => None,
        }
    }

    #[test]
    fn a_status_change_is_written_at_once_with_every_element() {
        let mut m = status_settings();
        let e = m.settings(SettingsEvent::Status(StatusEvent::Shown("clock".into(), false)));
        let text = written(e).expect("a write").expect("a file");
        assert!(text.lines().any(|l| l == "-clock 1x1"), "{text}");
        assert_eq!(
            text.lines().filter(|l| !l.starts_with('#')).count(),
            crate::status::ELEMENTS.len()
        );
        assert!(!m.status.layout.choices.iter().find(|c| c.id == "clock").unwrap().shown);
        // Nothing changed, nothing written.
        m.finished(JobResult::StatusSaved(Ok(())), Instant::now());
        assert_eq!(m.status_event(StatusEvent::Up("battery".into())), None);
        // Not from another screen.
        m.settings_open = false;
        m.store_open = false;
        assert_eq!(m.settings(SettingsEvent::Status(StatusEvent::Reset)), None);
    }

    #[test]
    fn reset_removes_the_file_and_shows_the_default_list() {
        let mut m = status_settings();
        let layout = crate::status::layout::parse(b"-clock 1x1\nups 2x1\nbattery 2x1\n", &crate::status::offered);
        m.set_status_layout(layout);
        assert_eq!(written(m.status_event(StatusEvent::Reset)), Some(None));
        assert_eq!(m.status.layout.choices, crate::status::Area::shipped().layout.choices);
        assert!(!m.status.layout.refused);
    }

    #[test]
    fn a_failed_status_save_shows_its_error_and_keeps_what_is_on_screen() {
        let mut m = status_settings();
        assert!(written(m.status_event(StatusEvent::Down("battery".into()))).is_some());
        let order: Vec<String> = m.status.layout.choices.iter().map(|c| c.id.clone()).collect();
        m.finished(JobResult::StatusSaved(Err("disk full".into())), Instant::now());
        assert_eq!(m.status_error.as_deref(), Some("disk full"));
        let now: Vec<String> = m.status.layout.choices.iter().map(|c| c.id.clone()).collect();
        assert_eq!(now, order);
        assert_eq!(order[..2], ["network", "battery"]);
        // The next change tries again, and its success clears the error.
        assert!(written(m.status_event(StatusEvent::Up("battery".into()))).is_some());
        m.finished(JobResult::StatusSaved(Ok(())), Instant::now());
        assert_eq!(m.status_error, None);
    }

    #[test]
    fn a_change_while_a_status_write_runs_follows_it_and_the_last_one_wins() {
        let mut m = status_settings();
        let now = Instant::now();
        assert!(written(m.status_event(StatusEvent::Shown("clock".into(), false))).is_some());
        // Two more clicks while the first write runs: nothing starts yet,
        // and two writes never run at once.
        assert_eq!(m.status_event(StatusEvent::Shown("cpu".into(), false)), None);
        assert_eq!(m.status_event(StatusEvent::Shown("memory".into(), false)), None);
        // The re-read of the first write does not take back the clicks.
        let first = crate::status::layout::parse(b"-clock 1x1\n", &crate::status::offered);
        m.set_status_layout(first);
        assert!(!m.status.layout.choices.iter().find(|c| c.id == "memory").unwrap().shown);
        let text = written(m.finished(JobResult::StatusSaved(Ok(())), now))
            .unwrap()
            .unwrap();
        for line in ["-clock 1x1", "-cpu 1x1", "-memory 1x1"] {
            assert!(text.lines().any(|l| l == line), "{line} in {text}");
        }
        assert_eq!(m.finished(JobResult::StatusSaved(Ok(())), now), None);
        // A reset behind a running write removes the file after it.
        assert!(written(m.status_event(StatusEvent::Shown("clock".into(), true))).is_some());
        assert_eq!(m.status_event(StatusEvent::Reset), None);
        assert_eq!(written(m.finished(JobResult::StatusSaved(Ok(())), now)), Some(None));
        // With no write running the file is read again.
        m.finished(JobResult::StatusSaved(Ok(())), now);
        m.set_status_layout(crate::status::layout::parse(b"-clock 1x1\n", &crate::status::offered));
        assert!(!m.status.layout.choices[0].shown);
    }

    #[test]
    fn a_deskflow_event_asks_for_its_request_and_a_monitor_click_drops_the_device() {
        use crate::deskflowtab::{DeskflowEvent, DeskflowRequest};
        let (_d, mut m) = settings_menu("deskflow-event");
        let Some(Effect::Deskflow(DeskflowRequest::Save(cfg))) =
            m.settings(SettingsEvent::Deskflow(DeskflowEvent::Listen(true)))
        else {
            panic!("no save");
        };
        assert!(cfg.listen);
        m.settings(SettingsEvent::Deskflow(DeskflowEvent::Select("laptop".into())));
        assert_eq!(m.deskflow.selected.as_deref(), Some("laptop"));
        m.settings(SettingsEvent::Monitors(crate::monitors::MonEvent::Select(
            "DP-1".into(),
        )));
        assert_eq!(m.deskflow.selected, None, "one Screen dialog at a time");
        let mut lm = legacy_menu();
        assert_eq!(lm.settings(SettingsEvent::Deskflow(DeskflowEvent::Listen(true))), None);
        assert!(!lm.deskflow.cfg.listen);
    }

    #[test]
    fn one_screen_dialog_at_a_time() {
        use crate::deskflowtab::DeskflowEvent;
        use crate::monitors::MonEvent;
        let mut m = mon_menu();
        m.settings_open = true;
        m.store_open = false;
        m.settings(SettingsEvent::Monitors(MonEvent::Select("DP-1".into())));
        assert_eq!(m.monitors.dialog_monitor(), Some("DP-1"));
        m.settings(SettingsEvent::Deskflow(DeskflowEvent::Select("laptop".into())));
        assert_eq!(m.monitors.dialog_monitor(), None);
        assert_eq!(m.deskflow.selected.as_deref(), Some("laptop"));
        m.settings(SettingsEvent::Monitors(MonEvent::Select("DP-1".into())));
        assert_eq!(m.deskflow.selected, None);
        assert_eq!(m.monitors.dialog_monitor(), Some("DP-1"));
        m.settings(SettingsEvent::Deskflow(DeskflowEvent::ShowFingerprint));
        assert_eq!(m.monitors.dialog_monitor(), None);
        assert!(m.deskflow.fingerprint_open);
        m.settings(SettingsEvent::Monitors(MonEvent::Select("DP-2".into())));
        assert!(!m.deskflow.fingerprint_open);
        m.settings(SettingsEvent::Deskflow(DeskflowEvent::Attach {
            name: "laptop".into(),
            fp: "ab".into(),
        }));
        assert_eq!(m.monitors.dialog_monitor(), None, "Attach closes the monitor dialog");
    }

    #[test]
    fn a_failed_deskflow_write_is_logged_and_shown() {
        let (_d, mut m) = settings_menu("deskflow-written");
        let next = m.deskflow_written(crate::config::DeskflowCfg::default(), Some("read-only".into()));
        assert_eq!(next, None);
        assert_eq!(m.deskflow.error.as_deref(), Some("read-only"));
        assert!(m.log.lines().any(|l| l.plain() == "read-only"));
    }

    fn legacy_menu() -> Menu {
        let (_d, mut m) = settings_menu("legacy-settings");
        m.config_notes.legacy = Some("legacy".into());
        m
    }

    #[test]
    fn a_dismissed_report_is_cleared() {
        let (_d, mut m) = settings_menu("dismiss-report");
        assert_eq!(m.settings(SettingsEvent::DismissReport), None);
        m.config_notes.report = Some("3 files were moved".into());
        assert_eq!(
            m.settings(SettingsEvent::DismissReport),
            Some(Effect::Start(Job::DismissReport))
        );
        // The band stays until the job reports.
        assert!(m.config_notes.report.is_some());
        assert_eq!(m.finished(JobResult::ReportDismissed(Ok(())), Instant::now()), None);
        assert_eq!(m.config_notes.report, None);
    }

    #[test]
    fn a_report_that_could_not_be_dismissed_stays_and_is_logged() {
        let (_d, mut m) = settings_menu("dismiss-report-fails");
        m.config_notes.report = Some("3 files were moved".into());
        assert_eq!(
            m.finished(
                JobResult::ReportDismissed(Err("The settings are read-only.".into())),
                Instant::now()
            ),
            None
        );
        assert!(m.config_notes.report.is_some());
        assert!(
            m.log
                .lines()
                .any(|l| l.kind == Kind::Warn && crate::log::plain(&l.runs).contains("The settings are read-only."))
        );
    }

    #[test]
    fn the_legacy_layout_ignores_setting_changes() {
        use crate::monitors::MonEvent;
        use crate::network::NetEvent;
        let mut m = legacy_menu();
        m.settings_tab = SettingsTab::Screen;
        assert_eq!(m.settings(SettingsEvent::IdleTimeout(60)), None);
        assert_eq!(m.settings(SettingsEvent::Status(StatusEvent::Reset)), None);
        assert_eq!(m.settings(SettingsEvent::Monitors(MonEvent::Apply)), None);
        assert_eq!(m.settings(SettingsEvent::Network(NetEvent::WiredMode(true))), None);
        assert_eq!(m.settings(SettingsEvent::DismissReport), None);
        // Navigation and the apps still work.
        assert_eq!(m.settings(SettingsEvent::Tab(SettingsTab::Machine)), None);
        assert_eq!(m.settings_tab, SettingsTab::Machine);
        assert!(apps(&mut m, AppsEvent::CheckNow).is_some());
        // The same event on a menu without the note is taken.
        let (_d, mut ok) = settings_menu("not-legacy");
        assert_eq!(
            ok.settings(SettingsEvent::IdleTimeout(60)),
            Some(Effect::WriteScreen { idle: 60 })
        );
    }

    // FloeStore (2026-12-04): one tile, two tabs, the system and the apps.

    /// The add-on menu with the shipped FloeStore tile, booted from a stick,
    /// 4.0.0; the tile's index is returned.
    fn store_menu(tag: &str) -> (crate::testdir::TestDir, Menu, usize) {
        let bin = crate::testdir::TestDir::new("menu", tag);
        let mut m = addon_menu(&bin);
        m.tiles.push(
            merge(
                &[SourceFile {
                    name: "50-upgrade-image.desktop".into(),
                    entry: desktop::parse(&shipped_upgrade_text()),
                }],
                &[],
            )
            .remove(0),
        );
        let i = m.tiles.len() - 1;
        m.set_usb_boot(true);
        m.set_installed(Some("4.0.0".into()));
        (bin, m, i)
    }

    #[test]
    fn floestore_tile_shows_on_netboot() {
        let mut m = upgrade_menu();
        m.set_usb_boot(false);
        assert!(m.visible(UPGRADE));
        assert!(m.visible_tiles().contains(&UPGRADE));
        assert!(m.can_activate(UPGRADE));
    }

    #[test]
    fn floestore_on_netboot_starts_no_upgrade_job() {
        let mut m = upgrade_menu();
        m.set_usb_boot(false);
        let now = Instant::now();
        assert_eq!(m.activate(UPGRADE, now), None);
        assert!(m.store_open);
        assert_eq!(m.store_tab, StoreTab::ThinFloe);
        // No drive poll either.
        assert_eq!(m.tick(now + Duration::from_secs(10)), None);
    }

    #[test]
    fn floestore_opens_on_thinfloe() {
        let (_d, mut m, i) = store_menu("store-open");
        m.store_tab = StoreTab::Apps;
        assert_eq!(
            m.activate(i, Instant::now()),
            Some(Effect::Start(Job::UpgradeCheck { source: None }))
        );
        assert!(m.store_open);
        assert_eq!(m.store_tab, StoreTab::ThinFloe);
    }

    #[test]
    fn floestore_opens_on_apps_when_only_an_app_update_waits() {
        let (_d, mut m, i) = store_menu("store-apps");
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        m.activate(i, Instant::now());
        assert!(m.store_open);
        assert_eq!(m.store_tab, StoreTab::Apps);
    }

    #[test]
    fn floestore_opens_on_thinfloe_when_a_release_is_out() {
        let (_d, mut m, i) = store_menu("store-release");
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        m.upgrade.release = release();
        m.activate(i, Instant::now());
        assert_eq!(m.store_tab, StoreTab::ThinFloe);
    }

    #[test]
    fn a_store_tab_click_switches_and_back_leaves() {
        let (_d, mut m, i) = store_menu("store-tab");
        m.activate(i, Instant::now());
        assert_eq!(m.store_event(StoreEvent::Tab(StoreTab::Apps), Instant::now()), None);
        assert_eq!(m.store_tab, StoreTab::Apps);
        assert_eq!(m.store_event(StoreEvent::Back, Instant::now()), None);
        assert!(!m.settings_open && !m.store_open);
    }

    #[test]
    fn apps_events_need_the_apps_tab() {
        let (_d, mut m, i) = store_menu("store-gate");
        m.set_addons(vec![st(AddonState::Pending, Some("4.21.0"))]);
        m.activate(i, Instant::now());
        let update = || StoreEvent::Apps(AppsEvent::UpdateNow("10-thinlinc".into()));
        m.store_tab = StoreTab::ThinFloe;
        assert_eq!(m.store_event(update(), Instant::now()), None);
        m.store_tab = StoreTab::Apps;
        m.eject.panel_open = true;
        assert_eq!(m.store_event(update(), Instant::now()), None);
        m.eject.panel_open = false;
        assert_eq!(
            m.store_event(update(), Instant::now()),
            addon(&["update", "10-thinlinc"])
        );
    }

    #[test]
    fn upgrade_events_need_the_thinfloe_tab() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        opened(&mut m, vec![usb_stick("/dev/sdb", "sn-A:1:1")], now);
        m.store_tab = StoreTab::Apps;
        assert_eq!(m.upgrade_event(UpgradeEvent::ShowAll(true), now), None);
        // No drive poll off the ThinFloe tab.
        assert_eq!(m.tick(now + Duration::from_secs(60)), None);
    }

    #[test]
    fn a_write_survives_a_tab_switch() {
        let mut m = upgrade_menu();
        let now = Instant::now();
        fresh_write(&mut m, now);
        assert_eq!(m.store_event(StoreEvent::Tab(StoreTab::Apps), now), None);
        assert!(m.upgrade.writing());
        assert_eq!(m.store_event(StoreEvent::Tab(StoreTab::ThinFloe), now), None);
        let a = m.store_event(StoreEvent::Upgrade(UpgradeEvent::Cancel), now);
        let b = m.store_event(StoreEvent::Upgrade(UpgradeEvent::CancelYes), now);
        assert_eq!(a.or(b), Some(Effect::Signal(vec![4242], Signal::Term)));
    }

    #[test]
    fn the_retry_question_is_offered_while_settings_is_open() {
        let (_d, mut m) = settings_menu("retry-settings");
        m.set_addons(vec![st(AddonState::InstallFailed, None)]);
        assert!(m.settings_open);
        assert_eq!(m.retry.as_ref().map(|r| r.id.as_str()), Some("10-thinlinc"));
    }

    #[test]
    fn the_retry_question_is_offered_while_the_thinfloe_tab_is_open() {
        let (_d, mut m, i) = store_menu("store-retry");
        m.activate(i, Instant::now());
        m.store_tab = StoreTab::ThinFloe;
        m.set_addons(vec![st(AddonState::InstallFailed, None)]);
        assert_eq!(m.retry.as_ref().map(|r| r.id.as_str()), Some("10-thinlinc"));
    }

    #[test]
    fn the_retry_question_beside_the_open_store_holds_the_store_until_answered() {
        let (_d, mut m, i) = store_menu("store-retry-answer");
        let now = Instant::now();
        m.activate(i, now);
        m.set_addons(vec![st(AddonState::InstallFailed, None)]);
        assert!(m.retry.is_some() && m.store_open);
        // FloeStore draws the question; its panel waits for the answer.
        assert_eq!(m.store_event(StoreEvent::Back, now), None);
        assert!(m.store_open);
        assert_eq!(m.answer_retry(false), None);
        assert_eq!(m.retry, None);
        assert_eq!(m.store_event(StoreEvent::Back, now), None);
        assert!(!m.store_open, "the store acts again once the question is answered");
    }

    #[test]
    fn settings_takes_clicks_while_the_retry_question_is_up() {
        use crate::settings::SettingsTab;
        let (_d, mut m) = settings_menu("retry-settings-input");
        m.set_addons(vec![st(AddonState::InstallFailed, None)]);
        assert!(m.retry.is_some());
        m.settings(SettingsEvent::Tab(SettingsTab::Keyboard));
        assert_eq!(m.settings_tab, SettingsTab::Keyboard);
    }

    #[test]
    fn a_second_click_raises_and_never_opens_twice() {
        let (_d, mut m) = settings_menu("raise-settings");
        let now = Instant::now();
        // settings_menu opened Settings with its first click.
        assert_eq!(
            m.windows_wanted(),
            Wanted {
                settings: true,
                ..Wanted::default()
            }
        );
        assert_eq!(m.activate(2, now), Some(Effect::Raise(WinKind::Settings)));
        assert_eq!(
            m.windows_wanted(),
            Wanted {
                settings: true,
                ..Wanted::default()
            }
        );
        // The same for the FloeStore tile.
        let (_d, mut m, i) = store_menu("raise-store");
        assert_eq!(m.windows_wanted(), Wanted::default());
        m.activate(i, now);
        assert_eq!(
            m.windows_wanted(),
            Wanted {
                store: true,
                ..Wanted::default()
            }
        );
        assert_eq!(m.activate(i, now), Some(Effect::Raise(WinKind::FloeStore)));
        assert_eq!(
            m.windows_wanted(),
            Wanted {
                store: true,
                ..Wanted::default()
            }
        );
    }

    #[test]
    fn tiles_work_while_a_panel_is_open() {
        let (_d, m) = settings_menu("tiles-beside");
        assert!(m.settings_open);
        assert!(m.can_activate(1));
        let (_d, mut m, i) = store_menu("tiles-beside-store");
        m.activate(i, Instant::now());
        assert!(m.store_open && m.can_activate(1));
    }

    #[test]
    fn a_dialog_wants_the_dialog_window_and_blocks_tiles() {
        let mut m = Menu::new(grid(), false);
        assert!(!m.windows_wanted().dialog);
        m.logout = Some(Logout::Confirm);
        assert!(m.windows_wanted().dialog);
        assert!(!m.can_activate(0));
        m.logout = None;
        m.eject.panel_open = true;
        assert!(m.windows_wanted().dialog);
        assert!(!m.can_activate(0));
    }

    #[test]
    fn ending_closes_the_panels_and_drops_drafts() {
        let mut m = net_menu(false);
        m.store_open = true;
        let saved = m.network.wired_form();
        net(&mut m, NetEvent::WiredMode(true));
        assert_ne!(m.network.wired_form(), saved);
        // Restart is tile 4 of the test grid; a program runs, so it asks.
        started(&mut m, 0, Instant::now());
        m.activate(4, Instant::now());
        assert!(!m.settings_open && !m.store_open);
        assert_eq!(m.network.wired_form(), saved);
        assert_eq!(m.logout, Some(Logout::Confirm));
        assert_eq!(
            m.windows_wanted(),
            Wanted {
                dialog: true,
                ..Wanted::default()
            }
        );
    }

    #[test]
    fn closing_settings_while_applying_keeps_the_job() {
        let mut m = net_menu(false);
        net_apply(&mut m);
        assert_eq!(m.settings(SettingsEvent::Back), None);
        assert!(!m.settings_open);
        assert!(m.network.applying());
    }
}

#[cfg(test)]
mod eject_tests {
    use super::*;
    use crate::jobs::EjectResult;
    use crate::removable::{Kind as StickKind, Stick};
    use crate::tiles::{SourceFile, merge};

    fn eject_menu() -> Menu {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../overlay/etc/thinfloe/menu");
        let text = std::fs::read_to_string(dir.join("70-eject.desktop")).unwrap();
        let tiles = merge(
            &[SourceFile {
                name: "70-eject.desktop".into(),
                entry: crate::desktop::parse(&text),
            }],
            &[],
        );
        assert_eq!(tiles[0].action, Action::Eject);
        Menu::new(
            Grid {
                tiles,
                banner: Vec::new(),
            },
            false,
        )
    }

    fn stick(disk: &str, name: &str) -> Stick {
        Stick {
            disk: disk.into(),
            names: vec![name.into()],
            mounts: vec![0],
            size_bytes: 16_000_000_000,
            model: "Cruzer".into(),
            kind: StickKind::Stick,
        }
    }

    #[test]
    fn eject_tile_hidden_without_sticks() {
        let mut m = eject_menu();
        assert!(!m.visible(0));
        assert!(m.visible_tiles().is_empty());
        assert_eq!(m.activate(0, Instant::now()), None);
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        m.set_removable(Vec::new());
        assert!(!m.visible(0));
    }

    #[test]
    fn eject_tile_shown_with_one() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        assert!(m.visible(0) && m.can_activate(0));
    }

    #[test]
    fn one_stick_tap_ejects_at_once() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        assert_eq!(
            m.activate(0, Instant::now()),
            Some(Effect::Start(Job::Eject { target: "sdb".into() }))
        );
        assert!(!m.eject.panel_open);
        assert_eq!(m.eject.running.as_deref(), Some("sdb"));
        assert!(m.active(0) && !m.can_activate(0), "one eject at a time");
    }

    #[test]
    fn several_sticks_tap_opens_panel() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), stick("sdc", "TWO")]);
        assert_eq!(m.activate(0, Instant::now()), None);
        assert!(m.eject.panel_open && m.dialog());
        assert_eq!(m.eject.running, None);
        assert_eq!(
            m.eject_event(EjectEvent::One("sdc".into())),
            Some(Effect::Start(Job::Eject { target: "sdc".into() }))
        );
        assert_eq!(m.eject_event(EjectEvent::All), None, "one at a time");
        m.eject_finished("sdc", EjectResult::Busy, Instant::now());
        assert_eq!(
            m.eject_event(EjectEvent::One("nope".into())),
            None,
            "only a listed disk"
        );
        m.eject_event(EjectEvent::Close);
        assert!(!m.eject.panel_open && m.eject.message.is_none());
    }

    #[test]
    fn eject_all_from_panel() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), stick("sdc", "TWO")]);
        m.activate(0, Instant::now());
        assert_eq!(
            m.eject_event(EjectEvent::All),
            Some(Effect::Start(Job::Eject { target: "all".into() }))
        );
        m.set_removable(Vec::new());
        assert!(!m.eject.panel_open, "nothing left to show");
        m.eject_finished("all", EjectResult::Done, Instant::now());
        assert_eq!(m.eject.message.as_deref(), Some("2 sticks can be removed"));
        assert_eq!(m.eject.running, None);
    }

    fn card(disk: &str, name: &str) -> Stick {
        Stick {
            kind: StickKind::Card,
            ..stick(disk, name)
        }
    }

    #[test]
    fn eject_all_of_a_stick_and_a_card_names_both_kinds() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), card("sdc", "SD")]);
        m.activate(0, now);
        assert!(m.eject_event(EjectEvent::All).is_some());
        assert!(m.log.lines().any(|l| l.plain() == "Ejecting the stick and the card."));
        assert_eq!(m.ejecting_what().as_deref(), Some("the stick and the card"));
        assert_eq!(m.ejecting_kinds(), (1, 1));
        m.eject_finished("all", EjectResult::Done, now);
        assert_eq!(m.eject.message.as_deref(), Some("1 stick and 1 card can be removed"));
        assert_eq!(m.ejecting_what(), None);
        // Busy does not say which one: the message claims neither.
        m.set_removable(vec![stick("sdb", "ONE"), card("sdc", "SD")]);
        m.eject_event(EjectEvent::All);
        m.eject_finished("all", EjectResult::Busy, now);
        assert_eq!(
            m.eject.message.as_deref(),
            Some("A stick or card is in use: close the files on it")
        );
        m.set_removable(vec![card("sdb", "A"), card("sdc", "B")]);
        m.eject_event(EjectEvent::All);
        m.eject_finished("all", EjectResult::Busy, now);
        assert_eq!(
            m.eject.message.as_deref(),
            Some("A card is in use: close the files on it")
        );
        m.eject_event(EjectEvent::All);
        m.eject_finished("all", EjectResult::Done, now);
        assert_eq!(m.eject.message.as_deref(), Some("2 cards can be removed"));
    }

    #[test]
    fn a_single_eject_counts_only_its_own_disk() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), card("sdc", "SD")]);
        m.eject_event(EjectEvent::One("sdc".into()));
        assert_eq!(m.ejecting_kinds(), (0, 1));
        m.set_removable(Vec::new());
        m.eject_finished("sdc", EjectResult::Done, now);
        assert_eq!(m.eject.last, (0, 1));
        assert_eq!(m.ejecting_kinds(), (0, 0), "none runs");
    }

    #[test]
    fn a_single_eject_is_called_by_its_name() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), card("sdc", "SD")]);
        m.eject_event(EjectEvent::One("sdc".into()));
        assert_eq!(m.ejecting_what().as_deref(), Some("SD"));
    }

    #[test]
    fn eject_results() {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "MYSTICK"), stick("sdc", "OTHER")]);
        let msg = |m: &Menu| m.eject.message.clone().unwrap();
        m.eject_finished("sdb", EjectResult::Done, Instant::now());
        assert_eq!(msg(&m), "MYSTICK can be removed");
        m.eject_finished("sdb", EjectResult::Busy, Instant::now());
        assert_eq!(msg(&m), "MYSTICK is in use: close the files on it");
        m.eject_finished(
            "sdb",
            EjectResult::Failed("sdb2 is still mounted".into()),
            Instant::now(),
        );
        assert_eq!(msg(&m), "Ejecting MYSTICK failed: sdb2 is still mounted");
        m.eject_finished("all", EjectResult::Busy, Instant::now());
        assert_eq!(msg(&m), "A stick is in use: close the files on it");
        // The helper drops the stick from its file before it ends.
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        let Some(Effect::Start(_)) = m.eject_event(EjectEvent::One("sdb".into())) else {
            panic!("starts")
        };
        m.set_removable(Vec::new());
        m.finished(
            JobResult::Ejected {
                target: "sdb".into(),
                result: EjectResult::Done,
            },
            Instant::now(),
        );
        assert_eq!(msg(&m), "MYSTICK can be removed");
        assert_eq!(m.eject.running, None);
    }

    fn saved(m: &mut Menu, now: Instant) -> Option<Effect> {
        m.finished(JobResult::Saved(SaveOutcome::Saved), now)
    }

    fn ending_with_stick(action: Action, now: Instant) -> Menu {
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        assert_eq!(m.begin_ending(action, now), Some(Effect::Start(Job::Save)));
        m
    }

    fn ejected(m: &mut Menu, r: EjectResult, now: Instant) -> Option<Effect> {
        m.finished(
            JobResult::Ejected {
                target: "all".into(),
                result: r,
            },
            now,
        )
    }

    #[test]
    fn restart_with_a_stick_saves_then_ejects_then_exits_ten() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Reboot, now);
        assert_eq!(
            saved(&mut m, now),
            Some(Effect::Start(Job::Eject { target: "all".into() }))
        );
        assert_eq!(m.logout, Some(Logout::Ejecting { since: now }));
        assert_eq!(m.flushing_names(), "MYSTICK");
        assert_eq!(m.tick(now + LOGOUT_PAUSE), None, "not before the eject ended");
        assert_eq!(ejected(&mut m, EjectResult::Done, now), None);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn power_off_with_a_busy_stick_asks() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Poweroff, now);
        saved(&mut m, now);
        ejected(&mut m, EjectResult::Busy, now);
        assert_eq!(
            m.logout,
            Some(Logout::EjectFailed {
                message: "MYSTICK is in use: close the files on it".into()
            })
        );
        assert!(!m.refuses_input());
        assert_eq!(m.choose(Choice::EjectGoOn, now), Some(Effect::Exit(11)));
    }

    #[test]
    fn a_release_that_ends_after_the_grace_replaces_the_too_long_text() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Poweroff, now);
        saved(&mut m, now);
        let late = now + EJECT_GRACE;
        assert_eq!(m.tick(late), None);
        assert_eq!(
            m.logout,
            Some(Logout::EjectFailed {
                message: "Releasing the stick takes too long".into()
            })
        );
        // It ends after all: the power off goes on.
        assert_eq!(ejected(&mut m, EjectResult::Done, late), None);
        assert_eq!(m.tick(late + LOGOUT_PAUSE), Some(Effect::Exit(11)));
        // Or it fails: the dialog names the failure, not the delay.
        let mut m = ending_with_stick(Action::Poweroff, now);
        saved(&mut m, now);
        m.tick(late);
        ejected(&mut m, EjectResult::Busy, late);
        assert_eq!(
            m.logout,
            Some(Logout::EjectFailed {
                message: "MYSTICK is in use: close the files on it".into()
            })
        );
    }

    #[test]
    fn waiting_after_a_busy_stick_stays_in_the_menu() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Poweroff, now);
        saved(&mut m, now);
        ejected(&mut m, EjectResult::Failed("sdb2 is still mounted".into()), now);
        assert!(matches!(m.logout, Some(Logout::EjectFailed { .. })));
        assert_eq!(m.choose(Choice::EjectWait, now), None);
        assert_eq!(m.logout, None);
    }

    #[test]
    fn restart_without_sticks_does_not_eject() {
        let now = Instant::now();
        let mut m = eject_menu();
        assert_eq!(m.begin_ending(Action::Reboot, now), Some(Effect::Start(Job::Save)));
        assert_eq!(saved(&mut m, now), None);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(10)));
    }

    #[test]
    fn logout_never_ejects() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Logout, now);
        assert_eq!(saved(&mut m, now), None);
        assert_eq!(m.tick(now + LOGOUT_PAUSE), Some(Effect::Exit(0)));
    }

    #[test]
    fn a_failed_save_still_asks_before_eject() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Reboot, now);
        assert_eq!(m.finished(JobResult::Saved(SaveOutcome::Failed), now), None);
        assert!(matches!(m.logout, Some(Logout::Failed { .. })));
        assert_eq!(
            m.choose(Choice::LeaveAnyway, now),
            Some(Effect::Start(Job::Eject { target: "all".into() })),
            "the sticks are still released"
        );
    }

    #[test]
    fn a_running_user_eject_holds_the_ending_tiles() {
        let now = Instant::now();
        for action in [Action::Logout, Action::Reboot, Action::Poweroff] {
            let mut m = eject_menu();
            m.set_removable(vec![stick("sdb", "MYSTICK")]);
            assert!(m.activate(0, now).is_some());
            assert_eq!(m.root_jobs(), ["Ejecting MYSTICK"]);
            assert_eq!(m.begin_ending(action, now), None, "asks instead of saving");
            assert_eq!(m.logout, Some(Logout::Confirm));
            // The eject ends: the ending goes on by itself.
            let r = m.finished(
                JobResult::Ejected {
                    target: "sdb".into(),
                    result: EjectResult::Done,
                },
                now,
            );
            assert_eq!(r, Some(Effect::Start(Job::Save)), "{action:?}");
            assert_eq!(m.logout, Some(Logout::Saving { since: now }));
        }
    }

    #[test]
    fn the_exit_eject_waits_for_a_running_user_eject() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Reboot, now);
        // A user eject slipped in while the save ran.
        m.eject.running = Some("sdb".into());
        assert_eq!(saved(&mut m, now), None, "no second eject");
        assert_eq!(m.logout, Some(Logout::Ejecting { since: now }));
        m.finished(
            JobResult::Ejected {
                target: "sdb".into(),
                result: EjectResult::Done,
            },
            now,
        );
        assert!(matches!(m.logout, Some(Logout::Leaving { .. })));
    }

    #[test]
    fn a_user_eject_of_one_disk_does_not_skip_the_other_sticks() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), stick("sdc", "TWO")]);
        m.begin_ending(Action::Reboot, now);
        m.eject.running = Some("sdb".into());
        assert_eq!(saved(&mut m, now), None);
        assert_eq!(m.logout, Some(Logout::Ejecting { since: now }));
        m.set_removable(vec![stick("sdc", "TWO")]);
        let r = m.finished(
            JobResult::Ejected {
                target: "sdb".into(),
                result: EjectResult::Done,
            },
            now,
        );
        assert_eq!(r, Some(Effect::Start(Job::Eject { target: "all".into() })));
        assert_eq!(m.logout, Some(Logout::Ejecting { since: now }));
        assert_eq!(ejected(&mut m, EjectResult::Done, now), None);
        assert!(matches!(m.logout, Some(Logout::Leaving { .. })));
    }

    #[test]
    fn a_hanging_release_offers_to_go_on() {
        let now = Instant::now();
        let mut m = ending_with_stick(Action::Poweroff, now);
        saved(&mut m, now);
        assert_eq!(m.tick(now + EJECT_GRACE / 2), None);
        assert_eq!(m.logout, Some(Logout::Ejecting { since: now }));
        assert_eq!(m.tick(now + EJECT_GRACE), None);
        assert!(matches!(m.logout, Some(Logout::EjectFailed { .. })));
        assert_eq!(m.choose(Choice::EjectGoOn, now), Some(Effect::Exit(11)));
    }

    #[test]
    fn one_stick_is_called_the_stick() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "MYSTICK")]);
        m.begin_ending(Action::Reboot, now);
        saved(&mut m, now);
        assert!(m.log.lines().any(|l| l.plain() == "Ejecting the stick."));
        assert_eq!(m.flushing_subject(), "The stick is");
    }

    #[test]
    fn a_release_of_a_stick_and_a_card_names_both() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![stick("sdb", "ONE"), card("sdc", "SD")]);
        assert_eq!(m.flushing_subject(), "The stick and the card are");
        assert_eq!(m.flushing_noun(), "A stick or card");
        m.begin_ending(Action::Poweroff, now);
        saved(&mut m, now);
        assert_eq!(m.flushing_subject(), "The stick and the card are");
        assert_eq!(m.tick(now + EJECT_GRACE), None);
        assert_eq!(
            m.logout,
            Some(Logout::EjectFailed {
                message: "Releasing the stick and the card takes too long".into()
            })
        );
    }

    #[test]
    fn a_release_of_one_card_says_card() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![card("mmcblk0", "SD")]);
        assert_eq!(m.flushing_noun(), "A card");
        m.begin_ending(Action::Reboot, now);
        saved(&mut m, now);
        assert!(m.log.lines().any(|l| l.plain() == "Ejecting the card."));
        assert_eq!(m.flushing_subject(), "The card is");
    }

    #[test]
    fn a_failed_release_of_a_card_still_says_card_once_it_is_gone() {
        let now = Instant::now();
        let mut m = eject_menu();
        m.set_removable(vec![card("mmcblk0", "SD")]);
        m.begin_ending(Action::Reboot, now);
        saved(&mut m, now);
        // The helper dropped the line, then failed.
        m.set_removable(Vec::new());
        m.eject_finished("all", EjectResult::Failed("mmcblk0p2 is still mounted".into()), now);
        assert!(matches!(m.logout, Some(Logout::EjectFailed { .. })));
        assert_eq!(m.flushing_noun(), "A card");
    }
}
