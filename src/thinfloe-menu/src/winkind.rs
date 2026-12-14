//! The windows the menu can have, and which of them it wants now.

/// One kind of window of the menu. The grid is always there; the others come
/// and go with the person's clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WinKind {
    Grid,
    Settings,
    FloeStore,
    Dialog,
}

impl WinKind {
    /// The Wayland app id labwc sees.
    pub fn app_id(self) -> &'static str {
        match self {
            WinKind::Grid => "thinfloe-menu",
            WinKind::Settings => "thinfloe-settings",
            WinKind::FloeStore => "thinfloe-floestore",
            WinKind::Dialog => "thinfloe-dialog",
        }
    }

    /// The window title. A dialog's title comes from its question.
    pub fn title(self) -> &'static str {
        match self {
            WinKind::Grid => "thinfloe-menu",
            WinKind::Settings => "Settings",
            WinKind::FloeStore => "FloeStore",
            WinKind::Dialog => "",
        }
    }
}

/// Which windows beside the grid the menu state asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Wanted {
    pub settings: bool,
    pub store: bool,
    pub dialog: bool,
}
