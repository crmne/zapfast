//! The account switcher: our own avatar at the foot of the navigation rail
//! opens a menu of the numbers linked here and a way to add another. The
//! settings keep their own button above it.

use egui::{Align2, CornerRadius, Rect, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{AccountId, Action};
use crate::theme::{self, Icon};

use super::widgets;

/// Width of the switcher menu.
const MENU_WIDTH: f32 = 280.0;
/// Height of one account row in it.
const ROW: f32 = 48.0;
/// Avatar size in an account row.
const ROW_AVATAR: f32 = 32.0;
/// Side of the notifications button at the end of an account row.
const BELL: f32 = 28.0;

/// Stable id of the switcher button, for tests and the demo.
pub fn button_id() -> egui::Id {
    egui::Id::unique("account-switcher")
}

/// Our avatar as the switcher's button. A dot on it says another account has
/// unread chats.
pub fn avatar_button(app: &mut App, ui: &mut egui::Ui, size: f32) -> egui::Response {
    let palette = app.palette;
    let me = app.me.clone().unwrap_or_default();
    let name = app
        .me_name
        .clone()
        .unwrap_or_else(|| gettext(app.locale, "You").into_owned());
    let picture = app.avatar(&me);
    let label = gettext(app.locale, "Switch account");
    let response = ui
        .push_id(button_id(), |ui| {
            widgets::clickable_avatar(ui, &palette, &name, &me, size, picture.as_deref(), &label)
        })
        .inner;
    #[cfg(any(test, feature = "demo"))]
    super::focus::name_button(ui.ctx(), &label, response.id);
    let elsewhere = app.unread_chat_count_elsewhere();
    if elsewhere > 0 {
        // Ringed in the panel colour so it reads on any picture.
        let at = response.rect.right_top() + vec2(-3.0, 3.0);
        ui.painter().circle_filled(at, 6.0, palette.panel);
        ui.painter().circle_filled(at, 4.5, palette.accent);
    }
    let tooltip = match (&app.me_about, app.has_several_accounts()) {
        (_, true) => app.account().display_label(app.locale),
        (Some(about), false) => format!("{name}\n{about}"),
        (None, false) => name.clone(),
    };
    let response = response
        .on_hover_text(tooltip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if let Some(step) = wheel_step(app, ui, &response) {
        app.actions.push(Action::CycleAccount(step));
    }
    menu(app, &response);
    response
}

/// Which way the wheel asks to move among the accounts, with the pointer on
/// the avatar. A touchpad's gesture and one that began over a pane (a rail
/// of chats scrolled up to the avatar, say) pass over it.
fn wheel_step(app: &App, ui: &egui::Ui, response: &egui::Response) -> Option<i8> {
    if !app.has_several_accounts()
        || !response.hovered()
        || app.scrolling.from_trackpad()
        || app.scroll_route.busy()
    {
        return None;
    }
    let delta: f32 = ui.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .sum()
    });
    (delta != 0.0).then_some(if delta < 0.0 { 1 } else { -1 })
}

/// What the switcher lists for one account.
struct Entry {
    id: AccountId,
    name: String,
    detail: String,
    me: String,
    picture: Option<std::path::PathBuf>,
    unread: u32,
    current: bool,
    /// Whether this account's desktop notifications are off.
    muted: bool,
}

fn entries(app: &mut App) -> Vec<Entry> {
    let locale = app.locale;
    let active = app.active;
    (0..app.accounts.len())
        .map(|index| {
            let account = &mut app.accounts[index];
            let me = account.me.clone().unwrap_or_default();
            let picture = (!me.is_empty()).then(|| account.avatar(&me)).flatten();
            let name = account.display_label(locale);
            let detail = if account.is_linked() {
                account
                    .phone()
                    .filter(|phone| *phone != name)
                    .unwrap_or_default()
            } else {
                gettext(locale, "Not linked").into_owned()
            };
            Entry {
                id: account.id.clone(),
                name,
                detail,
                me,
                picture,
                unread: account.unread_chat_count(),
                current: index == active,
                muted: !account.settings.notifications,
            }
        })
        .collect()
}

fn menu(app: &mut App, button: &egui::Response) {
    let palette = app.palette;
    let popup_id = button.id.with("popup");
    if app.account_menu {
        app.account_menu = false;
        egui::Popup::open_id(&button.ctx, popup_id);
    }
    let entries = entries(app);
    egui::Popup::menu(button)
        .id(popup_id)
        .width(MENU_WIDTH)
        .frame(widgets::menu_frame(&palette))
        // Rows and items close the menu themselves; the bell leaves it open,
        // so it shows what changed.
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for entry in &entries {
                match account_row(app, ui, entry) {
                    Some(RowClick::Bell) => app.actions.push(Action::SetAccountNotifications(
                        entry.id.clone(),
                        entry.muted,
                    )),
                    Some(RowClick::Row) => {
                        if !entry.current {
                            app.actions.push(Action::SwitchAccount(entry.id.clone()));
                        }
                        ui.close();
                    }
                    None => {}
                }
            }
            widgets::menu_separator(ui, &palette);
            if widgets::menu_item(
                ui,
                &palette,
                Some(Icon::Plus),
                &gettext(app.locale, "Add account"),
            ) {
                app.actions.push(Action::AddAccount);
            }
        });
}

/// What was clicked in an account row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowClick {
    /// The row itself, which shows the account.
    Row,
    /// Its bell, which turns the account's notifications off or on.
    Bell,
}

/// One account in the switcher: its picture, name and number, its unread
/// chats, a check on the one on screen, and a bell that mutes its
/// notifications. The bell shows while the account is muted, or while the
/// row is pointed at or the bell has the keyboard focus.
fn account_row(app: &App, ui: &mut egui::Ui, entry: &Entry) -> Option<RowClick> {
    let palette = app.palette;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
    // Registered after the row, so it takes the clicks over it.
    let bell_rect = Rect::from_center_size(
        pos2(rect.right() - 6.0 - BELL / 2.0, rect.center().y),
        Vec2::splat(BELL),
    );
    let bell = ui.interact(bell_rect, response.id.with("bell"), Sense::click());
    let bell_text = bell_label(app, entry);
    #[cfg(any(test, feature = "demo"))]
    super::focus::name_button(ui.ctx(), &bell_text, bell.id);
    theme::reveal_focus(&bell);
    bell.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            ui.is_enabled(),
            entry.muted,
            bell_text.as_str(),
        )
    });
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            entry.current,
            row_label(app, entry),
        )
    });
    let mut name_elided = false;
    let mut detail_elided = false;
    if ui.is_rect_visible(rect) {
        if response.hovered() || entry.current {
            let fill = if entry.current && !response.hovered() {
                palette.surface
            } else {
                palette.surface_hover
            };
            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        }
        let avatar = Rect::from_center_size(
            pos2(rect.left() + 8.0 + ROW_AVATAR / 2.0, rect.center().y),
            Vec2::splat(ROW_AVATAR),
        );
        widgets::paint_avatar(
            ui,
            &palette,
            avatar,
            &entry.name,
            if entry.me.is_empty() {
                entry.id.as_str()
            } else {
                &entry.me
            },
            entry.picture.as_deref(),
        );
        if entry.muted || ui.rect_contains_pointer(rect) || bell.has_focus() {
            if bell.hovered() {
                ui.painter()
                    .circle_filled(bell_rect.center(), BELL / 2.0, palette.surface_hover);
            }
            let (icon, color) = if entry.muted {
                (Icon::BellOff, palette.dim)
            } else {
                (Icon::Bell, palette.secondary)
            };
            icon.image(color, 16.0).paint_at(
                ui,
                Rect::from_center_size(bell_rect.center(), Vec2::splat(16.0)),
            );
        }
        // Room on the right for the bell, then the check or the unread count.
        let right = bell_rect.left() - 4.0;
        let mut text_right = right;
        if entry.current {
            let check =
                Rect::from_center_size(pos2(right - 8.0, rect.center().y), Vec2::splat(16.0));
            Icon::Check.image(palette.accent, 16.0).paint_at(ui, check);
            text_right -= 24.0;
        } else if entry.unread > 0 {
            let width = widgets::badge(
                ui,
                &palette,
                pos2(right - 12.0, rect.center().y),
                entry.unread,
                entry.muted,
            );
            text_right -= width.max(24.0) + 4.0;
        }
        let x = avatar.right() + 10.0;
        let max_width = (text_right - x).max(0.0);
        let name = widgets::line(
            ui,
            &entry.name,
            theme::semibold(13.5),
            palette.text,
            max_width,
            1,
        );
        name_elided = name.elided;
        let detail = (!entry.detail.is_empty()).then(|| {
            let detail = widgets::line(
                ui,
                &entry.detail,
                theme::regular(12.0),
                palette.secondary,
                max_width,
                1,
            );
            detail_elided = detail.elided;
            detail
        });
        let height = name.size().y + detail.as_ref().map_or(0.0, |detail| detail.size().y + 1.0);
        let mut y = rect.center().y - height / 2.0;
        let name_height = name.size().y;
        name.paint(ui, pos2(x, y), palette.text);
        y += name_height + 1.0;
        if let Some(detail) = detail {
            detail.paint(ui, pos2(x, y), palette.secondary);
        }
    }
    let bell_clicked = bell.clicked();
    bell.on_hover_text(bell_text)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut response = response;
    if name_elided || detail_elided {
        let full = if entry.detail.is_empty() {
            entry.name.clone()
        } else {
            format!("{}\n{}", entry.name, entry.detail)
        };
        response = response.on_hover_text(full);
    }
    if !entry.current {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let clicked = response.clicked();
    if bell_clicked {
        Some(RowClick::Bell)
    } else if clicked {
        Some(RowClick::Row)
    } else {
        None
    }
}

/// What the bell of an account row does when clicked.
fn bell_label(app: &App, entry: &Entry) -> String {
    if entry.muted {
        gettext(app.locale, "Unmute notifications").into_owned()
    } else {
        gettext(app.locale, "Mute notifications").into_owned()
    }
}

/// What a screen reader says for an account row.
fn row_label(app: &App, entry: &Entry) -> String {
    let mut label = entry.name.clone();
    if !entry.detail.is_empty() {
        label.push_str(", ");
        label.push_str(&entry.detail);
    }
    if entry.unread > 0 {
        label.push_str(", ");
        label.push_str(
            &gettext(app.locale, "{count} unread chats")
                .replace("{count}", &entry.unread.to_string()),
        );
    }
    if entry.muted {
        label.push_str(", ");
        label.push_str(&gettext(app.locale, "notifications muted"));
    }
    label
}

/// The account being linked, when others are already here: a way back, and
/// for a number the phone unlinked, a way to remove it.
pub fn login_choices(app: &mut App, ui: &mut egui::Ui) {
    if !app.has_several_accounts() {
        return;
    }
    let palette = app.palette;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let back = if app.adding_account {
            gettext(app.locale, "Cancel").into_owned()
        } else {
            gettext(app.locale, "Use another account").into_owned()
        };
        let remove = (!app.adding_account).then(|| gettext(app.locale, "Remove this account"));
        let width = ui
            .painter()
            .layout_no_wrap(back.clone(), theme::medium(13.0), palette.link)
            .size()
            .x
            + remove.as_ref().map_or(0.0, |remove| {
                24.0 + ui
                    .painter()
                    .layout_no_wrap(remove.to_string(), theme::medium(13.0), palette.link)
                    .size()
                    .x
            });
        ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
        if theme::link(ui, &back, theme::medium(13.0), palette.link).clicked() {
            if app.adding_account {
                app.actions.push(Action::CancelAddAccount);
            } else {
                app.account_menu = true;
            }
        }
        if let Some(remove) = remove {
            ui.add_space(24.0);
            if theme::link(ui, remove.as_ref(), theme::medium(13.0), palette.danger).clicked() {
                let id = app.account().id.clone();
                app.actions.push(Action::ShowDialog(
                    crate::model::Dialog::ConfirmRemoveAccount(id),
                ));
            }
        }
    });
}

/// The switcher in the top-left corner of the linking screen, where there is
/// no chat list, once more than one account is here.
pub fn corner(app: &mut App, ctx: &egui::Context) {
    if !app.has_several_accounts() {
        return;
    }
    let inset = theme::traffic_light_inset(ctx);
    egui::Area::new(egui::Id::unique("account-switcher-corner"))
        .anchor(Align2::LEFT_TOP, vec2(14.0 + inset, 12.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            avatar_button(app, ui, 34.0);
        });
}
