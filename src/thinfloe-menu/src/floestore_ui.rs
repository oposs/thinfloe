//! Drawing the FloeStore screen: the title, the ThinFloe and Apps tabs, and
//! the open tab. The ThinFloe tab is the page of upgrade_ui.rs, the Apps tab
//! the add-on rows of ui.rs. Everything that decides something lives in
//! menu.rs; this file only paints it and reports clicks.

use crate::brand;
use crate::density::GROUP_W;
use crate::floestore::{StoreEvent, StoreTab};
use crate::menu::Menu;
use crate::ui::{GAP, Icon, UiEvent};
use crate::upgrade::Notes;
use egui::{Rect, Ui, UiBuilder, vec2};
use shadcn_egui::Theme;
use shadcn_egui::components::button::{Button, ButtonVariant};
use shadcn_egui::components::tabs::Tabs;

/// The screen's title.
pub const TITLE: &str = "FloeStore";

/// What the ThinFloe tab says on netboot, where there is no stick to write.
pub const NETBOOT_LINE: &str = "This machine boots from the network; its server provides the system.";

/// The FloeStore screen in `area`.
pub fn show(ui: &mut Ui, menu: &Menu, icons: &[Option<Icon>], area: Rect) -> Option<UiEvent> {
    let t = Theme::current(ui.ctx());
    let mut event = None;
    // The panel is as wide as the tile group of the desktop, centred.
    let inner = area.shrink(GAP);
    let width = GROUP_W.min(inner.width());
    let panel = Rect::from_center_size(inner.center(), vec2(width, inner.height()));
    let mut h_ui = ui.new_child(UiBuilder::new().max_rect(panel));
    // The What's new dialog is modal: the title and the tabs take no clicks.
    let thinfloe = menu.store_tab == StoreTab::ThinFloe && menu.usb_boot();
    if thinfloe && menu.upgrade.notes != Notes::Closed {
        h_ui.disable();
    }
    h_ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(TITLE)
                .font(brand::geo(brand::SETTINGS_TITLE_PT))
                .color(t.palette().foreground),
        );
        // A running write is named on either tab.
        if let Some(job) = menu.upgrade.job_name() {
            ui.add_space(GAP);
            ui.label(egui::RichText::new(job).color(t.palette().muted_foreground));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(Button::new("Back").variant(ButtonVariant::Secondary)).clicked() {
                event = Some(UiEvent::Store(StoreEvent::Back));
            }
        });
    });
    h_ui.add_space(GAP);
    let labels = StoreTab::ALL.map(StoreTab::label);
    let mut idx = StoreTab::ALL.iter().position(|&tab| tab == menu.store_tab).unwrap_or(0);
    if h_ui.add(Tabs::new(&mut idx, &labels).width(f32::INFINITY)).changed() {
        event = Some(UiEvent::Store(StoreEvent::Tab(StoreTab::ALL[idx])));
    }
    h_ui.add_space(GAP);
    let body = Rect::from_min_max(egui::pos2(panel.left(), h_ui.cursor().min.y), panel.max);
    let page = match menu.store_tab {
        StoreTab::ThinFloe if menu.usb_boot() => crate::upgrade_ui::body(ui, menu, body).map(UiEvent::Upgrade),
        StoreTab::ThinFloe => {
            let mut b_ui = ui.new_child(UiBuilder::new().max_rect(body));
            b_ui.label(egui::RichText::new(NETBOOT_LINE).color(t.palette().muted_foreground));
            None
        }
        StoreTab::Apps => {
            let mut b_ui = ui.new_child(UiBuilder::new().max_rect(body));
            crate::ui::apps_tab(&mut b_ui, menu, icons, width).map(|e| UiEvent::Store(StoreEvent::Apps(e)))
        }
    };
    page.or(event)
}
