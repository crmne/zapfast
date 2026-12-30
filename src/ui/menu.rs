//! Menu rows as ZapFast writes them, on fastframe-ui's [`Menu`]: an icon,
//! a label, and whether the row can be chosen, or taken focus on to hear why
//! not. fastframe's menu lays the rows out, sizes itself to them, keeps
//! itself and its submenus inside the window, and moves through them with
//! the arrows, Tab and typed letters (folding Arabic alefs as ZapFast did).
//!
//! A focused row shows by its highlight, so ZapFast's central focus ring
//! leaves menu rows alone ([`theme::no_focus_ring_in_layer`]).
//!
//! [`Menu`]: fastframe_ui::Menu

use egui::{Color32, Response};
use fastframe_ui::{MenuItem, MenuUi};

use crate::theme::{self, Icon};

/// The size icons are handed to a menu at; it paints them at its own.
const ICON: f32 = 16.0;

/// A row; whether it was chosen.
pub fn item(menu: &mut MenuUi<'_>, icon: Option<Icon>, label: &str) -> bool {
    item_enabled(menu, icon, label, true)
}

/// A row that is greyed out and cannot be chosen unless `enabled`.
pub fn item_enabled(menu: &mut MenuUi<'_>, icon: Option<Icon>, label: &str, enabled: bool) -> bool {
    let response = item_response(menu, icon, label, enabled);
    enabled && response.clicked()
}

/// [`item_enabled`]'s response, for a menu that needs the row's id.
pub fn item_response(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> Response {
    item_focusable(menu, icon, label, label, enabled, enabled)
}

/// A row whose name for a screen reader differs from its `label`, such as
/// one that says why it is unavailable.
pub fn item_named(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
) -> Response {
    item_focusable(menu, icon, label, accessible, enabled, enabled)
}

/// [`item_named`] whose row takes focus even while disabled, so a screen
/// reader reads it and why it is unavailable.
pub fn item_focusable(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    label: &str,
    accessible: &str,
    enabled: bool,
    focusable: bool,
) -> Response {
    let mut row = MenuItem::new(label)
        .disabled(!enabled)
        .focusable(focusable && !enabled);
    if accessible != label {
        row = row.accessibility_label(accessible);
    }
    add_item(menu, icon, row)
}

pub(super) fn add_item(
    menu: &mut MenuUi<'_>,
    icon: Option<Icon>,
    mut row: MenuItem<'_>,
) -> Response {
    let rtl = super::mirror::rtl(menu.ui().ctx());
    if let Some(icon) = icon {
        row = row.icon(super::mirror::icon(icon, rtl).image(Color32::WHITE, ICON));
    }
    // Mirrored, the icon leads from the right.
    let response = match super::mirror::Flip::of(menu.ui(), rtl) {
        Some(flip) => flip.after(|| menu.add(row)),
        None => menu.add(row),
    };
    theme::no_focus_ring_in_layer(menu.ui());
    response
}

/// A row that opens a submenu of the rows `add` adds.
pub fn submenu<R>(
    menu: &mut MenuUi<'_>,
    icon: Icon,
    label: &str,
    add: impl FnOnce(&mut MenuUi<'_>) -> R,
) -> Option<R> {
    let rtl = super::mirror::rtl(menu.ui().ctx());
    let row = MenuItem::new(label).icon(super::mirror::icon(icon, rtl).image(Color32::WHITE, ICON));
    // The submenu opens on a layer of its own; only the row is mirrored.
    let shown = match super::mirror::Flip::of(menu.ui(), rtl) {
        Some(flip) => flip.after(|| menu.submenu(row, add)),
        None => menu.submenu(row, add),
    };
    theme::no_focus_ring_in_layer(menu.ui());
    shown.inner
}
