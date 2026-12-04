//! The FloeStore screen: its two tabs, ThinFloe (upgrade or write a stick)
//! and Apps (install, update and remove the add-ons), and what a click on
//! it asks for. What a click starts is decided in menu.rs.

use crate::upgrade::UpgradeEvent;

/// The tabs of the FloeStore screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoreTab {
    #[default]
    ThinFloe,
    Apps,
}

impl StoreTab {
    pub const ALL: [StoreTab; 2] = [StoreTab::ThinFloe, StoreTab::Apps];

    pub fn label(self) -> &'static str {
        match self {
            StoreTab::ThinFloe => "ThinFloe",
            StoreTab::Apps => "Apps",
        }
    }
}

/// What the person did on the Apps tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppsEvent {
    /// The tick box of an add-on: on installs, off removes.
    Tick {
        id: String,
        on: bool,
    },
    InstallNow(String),
    UpdateNow(String),
    CheckNow,
}

/// What the person did on the FloeStore screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreEvent {
    Back,
    Tab(StoreTab),
    /// Something on the ThinFloe tab.
    Upgrade(UpgradeEvent),
    /// Something on the Apps tab.
    Apps(AppsEvent),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_tabs_are_thinfloe_then_apps() {
        assert_eq!(StoreTab::ALL, [StoreTab::ThinFloe, StoreTab::Apps]);
        assert_eq!(StoreTab::ThinFloe.label(), "ThinFloe");
        assert_eq!(StoreTab::Apps.label(), "Apps");
        assert_eq!(StoreTab::default(), StoreTab::ThinFloe);
    }
}
