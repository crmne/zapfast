//! The settings page.

use std::borrow::Cow;

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::calls::DeviceKind;
use crate::i18n::Locale;
use crate::model::{Action, Dialog, Page};
use crate::privacy::{PrivacyChoice, PrivacyKind};
use crate::settings::{Settings, ThemeChoice, WallpaperColor};
use crate::theme::{self, Icon, Palette};
use crate::wallpaper;

use super::widgets;

/// The settings search field, which Ctrl+F focuses on this page.
pub const SEARCH_ID: &str = "settings-search";

/// A settings string with its English source, so the search finds a
/// translated setting by either wording.
#[derive(Clone, Debug, Default)]
struct Text {
    shown: Cow<'static, str>,
    source: Cow<'static, str>,
}

impl From<&'static str> for Text {
    fn from(text: &'static str) -> Self {
        Self {
            shown: text.into(),
            source: text.into(),
        }
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self {
            source: text.clone().into(),
            shown: text.into(),
        }
    }
}

/// Translates a settings string and keeps its English source for the search.
fn translated(locale: Locale, source: &'static str) -> Text {
    Text {
        shown: crate::i18n::gettext(locale, source),
        source: source.into(),
    }
}

/// The words a settings row is found by: its title and description, and for
/// rows that draw themselves, the labels of what they contain.
#[derive(Debug, Default)]
struct Row {
    title: Text,
    description: Text,
    keywords: Vec<Text>,
}

/// The settings search, folded like chat search so case and accents do not
/// matter.
struct Filter {
    needle: String,
}

impl Filter {
    fn new(query: &str) -> Self {
        Self {
            needle: crate::util::search_key(query.trim()),
        }
    }

    fn is_empty(&self) -> bool {
        self.needle.is_empty()
    }

    fn finds(&self, text: &Text) -> bool {
        crate::util::search_key(&text.shown).contains(&self.needle)
            || crate::util::search_key(&text.source).contains(&self.needle)
    }

    /// Whether a row shows. A match on the section title keeps the whole
    /// section, as a match on the row keeps the row.
    fn shows(&self, section: &Text, row: &Row) -> bool {
        self.is_empty()
            || self.finds(section)
            || self.finds(&row.title)
            || self.finds(&row.description)
            || row.keywords.iter().any(|keyword| self.finds(keyword))
    }
}

type Draw = Box<dyn FnOnce(&mut egui::Ui, &mut App)>;
type FullDraw = Box<dyn FnOnce(&mut egui::Ui, &mut App, &str, &str)>;

/// Points kept on the right for a dropdown, button or text field.
const CONTROL_RESERVE: f32 = 220.0;
/// Points kept on the right for a switch, with room for its shape and padding.
const TOGGLE_RESERVE: f32 = 48.0;

enum Control {
    /// The control beside a titled row, with the room it keeps on the right.
    Row(Draw, f32),
    /// A row that lays its own title, description and control out.
    Full(FullDraw),
    /// A switch bound to a setting.
    Toggle(fn(&mut Settings) -> &mut bool),
    /// A switch bound to the active WhatsApp account.
    AccountToggle(fn(&mut crate::settings::AccountSettings) -> &mut bool),
    /// Something that lays itself out, like the account card.
    Block(Draw),
}

/// A titled card of settings, drawn only when the search leaves a row in it.
struct Section {
    title: Text,
    entries: Vec<(Row, Control)>,
}

impl Section {
    fn new(title: Text) -> Self {
        Self {
            title,
            entries: Vec::new(),
        }
    }

    fn row(
        &mut self,
        title: impl Into<Text>,
        description: impl Into<Text>,
        control: impl FnOnce(&mut egui::Ui, &mut App) + 'static,
    ) {
        self.row_with_reserve(title, description, CONTROL_RESERVE, control);
    }

    fn row_with_reserve(
        &mut self,
        title: impl Into<Text>,
        description: impl Into<Text>,
        reserve: f32,
        control: impl FnOnce(&mut egui::Ui, &mut App) + 'static,
    ) {
        let row = Row {
            title: title.into(),
            description: description.into(),
            keywords: Vec::new(),
        };
        self.entries
            .push((row, Control::Row(Box::new(control), reserve)));
    }

    fn full_row(
        &mut self,
        title: impl Into<Text>,
        description: impl Into<Text>,
        control: impl FnOnce(&mut egui::Ui, &mut App, &str, &str) + 'static,
    ) {
        let row = Row {
            title: title.into(),
            description: description.into(),
            keywords: Vec::new(),
        };
        self.entries.push((row, Control::Full(Box::new(control))));
    }

    fn toggle(
        &mut self,
        title: impl Into<Text>,
        description: impl Into<Text>,
        field: fn(&mut Settings) -> &mut bool,
    ) {
        let row = Row {
            title: title.into(),
            description: description.into(),
            keywords: Vec::new(),
        };
        self.entries.push((row, Control::Toggle(field)));
    }

    fn account_toggle(
        &mut self,
        title: impl Into<Text>,
        description: impl Into<Text>,
        field: fn(&mut crate::settings::AccountSettings) -> &mut bool,
    ) {
        let row = Row {
            title: title.into(),
            description: description.into(),
            keywords: Vec::new(),
        };
        self.entries.push((row, Control::AccountToggle(field)));
    }

    fn block(&mut self, keywords: Vec<Text>, draw: impl FnOnce(&mut egui::Ui, &mut App) + 'static) {
        let row = Row {
            keywords,
            ..Row::default()
        };
        self.entries.push((row, Control::Block(Box::new(draw))));
    }

    /// The rows the search leaves, in order.
    fn visible(self, filter: &Filter) -> (Text, Vec<(Row, Control)>) {
        let entries = self
            .entries
            .into_iter()
            .filter(|(row, _)| filter.shows(&self.title, row))
            .collect();
        (self.title, entries)
    }

    /// Draws the section, returning whether anything in it matched.
    fn show(self, ui: &mut egui::Ui, app: &mut App, filter: &Filter) -> bool {
        let (title, entries) = self.visible(filter);
        if entries.is_empty() {
            return false;
        }
        let palette = app.palette;
        section(ui, &palette, &title.shown, |ui| {
            for (index, (row, control)) in entries.into_iter().enumerate() {
                if index > 0 {
                    row_divider(ui, &palette);
                }
                match control {
                    Control::Row(control, reserve) => widgets::setting_row_with_reserve(
                        ui,
                        &palette,
                        &row.title.shown,
                        &row.description.shown,
                        reserve,
                        |ui| control(ui, app),
                    ),
                    Control::Full(control) => {
                        control(ui, app, &row.title.shown, &row.description.shown);
                    }
                    Control::Toggle(field) => {
                        toggle(ui, app, &row.title.shown, &row.description.shown, field);
                    }
                    Control::AccountToggle(field) => {
                        account_toggle(ui, app, &row.title.shown, &row.description.shown, field);
                    }
                    Control::Block(draw) => {
                        ui.add_space(12.0);
                        draw(ui, app);
                        ui.add_space(12.0);
                    }
                }
            }
        });
        true
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    super::banner(app, ui);
    let page = ui.max_rect();
    ui.ctx()
        .data_mut(|data| data.insert_temp(proxy_drawn_id(), false));
    let wide = page.width() >= WIDE_MIN_WIDTH;
    if wide {
        wide_show(app, ui);
    } else {
        narrow_show(app, ui);
    }
    // Keep an unfinished Proxy draft across layout or search changes so it
    // returns when its field does, and remember whether this frame showed the
    // field in the wide layout so only leaving a visible editor submits it.
    let drawn = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(proxy_drawn_id()).unwrap_or(false));
    ui.ctx()
        .data_mut(|data| data.insert_temp(proxy_live_id(), wide && drawn));
}

/// Least page width that shows the sidebar beside the settings.
const WIDE_MIN_WIDTH: f32 = 860.0;
/// Width of the pinned settings sidebar.
const SIDEBAR_WIDTH: f32 = 220.0;
/// Space inside the sidebar's left and right edges.
const SIDEBAR_PAD: f32 = 12.0;
/// Height of one sidebar category row.
const SIDEBAR_ROW_HEIGHT: f32 = 34.0;
/// Space above the sidebar header, before the caption buttons' room.
const SIDEBAR_TOP: f32 = 18.0;
/// Widest the content pane grows, padding included.
const CONTENT_MAX_WIDTH: f32 = 680.0;
/// Gutter between the content pane's edge and its cards.
const CONTENT_PAD: f32 = 20.0;
/// Least space beside the settings content in the right pane.
const CONTENT_SIDE_MARGIN: f32 = 32.0;
/// Width all dropdowns and framed actions share.
const COMBO_WIDTH: f32 = 200.0;
/// Height dropdowns and framed actions share.
const COMBO_HEIGHT: f32 = 30.0;
/// Corner radius of dropdowns, framed actions and the zoom control.
const COMBO_RADIUS: u8 = theme::RADIUS_SMALL + 2;
/// Space before the text inside a dropdown or framed action.
const COMBO_LEFT_PAD: f32 = 10.0;
/// Space kept on the right of a dropdown or framed action for its chevron.
const COMBO_CHEVRON_PAD: f32 = 30.0;
/// Width of one zoom segment's button.
const ZOOM_SEGMENT: f32 = 30.0;
/// Width of the zoom percentage between its buttons.
const ZOOM_VALUE: f32 = 48.0;

/// The settings categories' icons, in page order.
const CATEGORY_ICONS: [Icon; 9] = [
    Icon::Sun,
    Icon::MessageCircle,
    Icon::Bell,
    Icon::Volume2,
    Icon::Shield,
    Icon::Monitor,
    Icon::User,
    Icon::FileText,
    Icon::Info,
];

/// The settings categories' titles, in page order.
fn category_titles(locale: Locale) -> [Text; 9] {
    [
        translated(locale, "Appearance"),
        translated(locale, "Chats"),
        translated(locale, "Notifications"),
        translated(locale, "Audio and video"),
        translated(locale, "Privacy"),
        translated(locale, "System"),
        translated(locale, "Account"),
        translated(locale, "Files"),
        translated(locale, "About"),
    ]
}

/// Where the selected settings category is remembered.
fn category_id() -> egui::Id {
    egui::Id::unique("settings-category")
}

/// The Proxy field's uncommitted text while it has focus.
fn proxy_draft_id() -> egui::Id {
    egui::Id::unique("settings-proxy-draft")
}

/// Whether the Proxy field was drawn in the current frame.
fn proxy_drawn_id() -> egui::Id {
    egui::Id::unique("settings-proxy-drawn")
}

/// Whether the last frame showed the Proxy field in the wide layout.
fn proxy_live_id() -> egui::Id {
    egui::Id::unique("settings-proxy-live")
}

/// Forgets any Proxy editor visibility remembered from Settings so a later
/// visit does not treat a stale draft as a field the user just left.
pub(super) fn clear_proxy_visibility(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove::<bool>(proxy_live_id());
        data.remove::<bool>(proxy_drawn_id());
    });
}

/// Whether the wide layout shows the Proxy row in the current pre-navigation
/// view, under the active category or the current search results.
fn proxy_visible_in_wide(app: &App, active: usize, filter: &Filter) -> bool {
    if filter.is_empty() {
        return active == 5;
    }
    sections(app).into_iter().nth(5).is_some_and(|section| {
        let (_, entries) = section.visible(filter);
        entries
            .iter()
            .any(|(row, _)| row.title.source.as_ref() == "Proxy")
    })
}

fn selected_category(ctx: &egui::Context) -> usize {
    ctx.data(|data| data.get_temp::<usize>(category_id()).unwrap_or(0))
        .min(CATEGORY_ICONS.len().saturating_sub(1))
}

/// The two-pane settings layout: a pinned sidebar and a scrollable pane.
fn wide_show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let page = ui.max_rect();
    let sidebar = Rect::from_min_size(page.min, vec2(SIDEBAR_WIDTH, page.height()));
    let painter = ui.painter();
    painter.rect_filled(sidebar, 0.0, palette.panel);
    painter.line_segment(
        [
            pos2(sidebar.right(), sidebar.top()),
            pos2(sidebar.right(), sidebar.bottom()),
        ],
        Stroke::new(1.0, palette.outline),
    );
    let searching = !Filter::new(&app.settings_search).is_empty();
    let mut active = selected_category(ui.ctx());
    let mut picked = None;
    let titles = category_titles(locale);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(sidebar)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(SIDEBAR_WIDTH);
            let header_rect = Rect::from_min_size(
                pos2(sidebar.left() + SIDEBAR_PAD, sidebar.top()),
                vec2(SIDEBAR_WIDTH - 2.0 * SIDEBAR_PAD, 32.0),
            );
            let room = super::caption_room(ui.ctx(), header_rect, TITLE_MIN_CONTENT);
            ui.add_space(SIDEBAR_TOP + room.top);
            ui.horizontal(|ui| {
                ui.add_space(SIDEBAR_PAD + room.left);
                if theme::icon_button(
                    ui,
                    Icon::ArrowLeft,
                    20.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(locale, "Back (Esc)").as_ref(),
                )
                .clicked()
                {
                    app.actions.push(Action::Open(Page::Chats));
                }
                theme::text(
                    ui,
                    crate::i18n::gettext(locale, "Settings"),
                    theme::bold(20.0),
                    palette.text,
                );
            });
            ui.add_space(12.0);
            let search_width = (SIDEBAR_WIDTH - 2.0 * SIDEBAR_PAD).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(SIDEBAR_PAD);
                search(app, ui, search_width);
            });
            ui.add_space(10.0);
            let list_top = ui.cursor().min.y;
            let list_rect = Rect::from_min_max(
                pos2(sidebar.left() + SIDEBAR_PAD, list_top),
                pos2(
                    sidebar.right() - SIDEBAR_PAD,
                    (sidebar.bottom() - SIDEBAR_PAD).max(list_top),
                ),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(list_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_width(list_rect.width());
                    ui.spacing_mut().scroll.floating = false;
                    ui.spacing_mut().scroll.bar_width = 6.0;
                    ui.spacing_mut().scroll.bar_inner_margin = 6.0;
                    ui.spacing_mut().scroll.bar_outer_margin = 2.0;
                    egui::ScrollArea::vertical()
                        .id_salt("settings-categories")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(list_rect.width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (index, title) in titles.iter().enumerate() {
                                if category_row(
                                    ui,
                                    &palette,
                                    CATEGORY_ICONS[index],
                                    &title.shown,
                                    !searching && index == active,
                                    index,
                                ) {
                                    picked = Some(index);
                                }
                            }
                        });
                },
            );
        },
    );
    let mut reset_scroll = false;
    if let Some(index) = picked
        && (active != index || searching)
    {
        let filter = Filter::new(&app.settings_search);
        let editor_shown = ui
            .ctx()
            .data(|data| data.get_temp::<bool>(proxy_live_id()).unwrap_or(false))
            && proxy_visible_in_wide(app, active, &filter);
        if editor_shown
            && let Some(draft) = ui.ctx().data_mut(|data| {
                let draft = data.get_temp::<String>(proxy_draft_id());
                data.remove::<String>(proxy_draft_id());
                draft
            })
        {
            app.actions.push(Action::SetProxy(draft));
        }
        ui.ctx()
            .data_mut(|data| data.insert_temp(category_id(), index));
        active = index;
        reset_scroll = true;
        if searching {
            app.actions.push(Action::SearchSettings(String::new()));
        }
    }
    let content = Rect::from_min_max(pos2(sidebar.right(), page.top()), page.max);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(content.width());
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt("settings")
                .auto_shrink([false, false]);
            if reset_scroll {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            scroll.show(ui, |ui| {
                let full = ui.available_width();
                let outer = (full - 2.0 * CONTENT_SIDE_MARGIN).clamp(0.0, CONTENT_MAX_WIDTH);
                let width = (outer - 2.0 * CONTENT_PAD).max(0.0);
                let column = Rect::from_min_size(
                    pos2(
                        ui.cursor().min.x + (full - width) / 2.0,
                        ui.cursor().min.y + TOP_MARGIN,
                    ),
                    vec2(width, ui.available_height()),
                );
                ui.ctx()
                    .data_mut(|data| data.insert_temp(column_id(), column.x_range()));
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(column)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_width(width);
                        let filter = Filter::new(&app.settings_search);
                        if filter.is_empty() {
                            let sections = sections(app);
                            let index = active.min(sections.len().saturating_sub(1));
                            if let Some(section) = sections.into_iter().nth(index) {
                                section.show(ui, app, &filter);
                            }
                        } else {
                            let mut found = false;
                            for section in sections(app) {
                                found |= section.show(ui, app, &filter);
                            }
                            if !found {
                                ui.add_space(24.0);
                                theme::paragraph(
                                    ui,
                                    crate::i18n::gettext(locale, "No settings match “{query}”.")
                                        .replace("{query}", app.settings_search.trim()),
                                    theme::regular(14.0),
                                    palette.secondary,
                                );
                            }
                        }
                    },
                );
            });
            ui.add_space(TOP_MARGIN);
        },
    );
}

/// One sidebar category: an icon and its name in a calm pill.
fn category_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    active: bool,
    index: usize,
) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, SIDEBAR_ROW_HEIGHT), Sense::hover());
    let id = egui::Id::unique(("settings-category-row", index));
    let response = ui.interact(rect, id, Sense::click());
    let radius = CornerRadius::same(theme::RADIUS + 2);
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    let fill = if active {
        Some(palette.accent.gamma_multiply(0.14))
    } else if pressed {
        Some(palette.surface_active)
    } else if hovered {
        Some(palette.surface_hover)
    } else {
        None
    };
    if ui.is_rect_visible(rect) {
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, radius, fill);
        }
        let ink = if active { palette.accent } else { palette.text };
        let icon_rect =
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), Vec2::splat(16.0));
        icon.image(
            if active {
                palette.accent
            } else {
                palette.secondary
            },
            16.0,
        )
        .paint_at(ui, icon_rect);
        let line = widgets::line(
            ui,
            label,
            theme::medium(13.5),
            ink,
            (rect.width() - 44.0).max(0.0),
            1,
        );
        line.paint(
            ui,
            pos2(rect.left() + 38.0, rect.center().y - line.size().y / 2.0),
            ink,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, label)
    });
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, f32::from(theme::RADIUS + 2));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// The single-column layout for narrow windows.
fn narrow_show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    // The caption buttons ZapFast draws, beside the column's title row when
    // it reaches the top-right corner, or above it when the window is narrow.
    // Measured where the row stands unscrolled, so scrolling moves it away.
    let page = ui.max_rect();
    let column_width = (page.width() - 2.0 * SIDE_MARGIN).clamp(0.0, COLUMN_WIDTH);
    let room = super::caption_room(
        ui.ctx(),
        Rect::from_min_size(
            pos2(
                page.center().x - column_width / 2.0,
                page.top() + TOP_MARGIN,
            ),
            vec2(column_width, 32.0),
        ),
        TITLE_MIN_CONTENT,
    );
    egui::ScrollArea::vertical()
        .id_salt("settings")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The column keeps a readable width and sits in the middle of a
            // wide window instead of leaving the space on its right empty.
            let full = ui.available_width();
            let width = (full - 2.0 * SIDE_MARGIN).clamp(0.0, COLUMN_WIDTH);
            let column = Rect::from_min_size(
                ui.cursor().min + vec2((full - width) / 2.0, TOP_MARGIN),
                vec2(width, ui.available_height()),
            );
            ui.ctx()
                .data_mut(|data| data.insert_temp(column_id(), column.x_range()));
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(column)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_width(width);
                    ui.add_space(room.top);
                    ui.horizontal(|ui| {
                        ui.add_space(room.left);
                        if theme::icon_button(
                            ui,
                            Icon::ArrowLeft,
                            20.0,
                            palette.secondary,
                            palette.text,
                            crate::i18n::gettext(app.locale, "Back (Esc)").as_ref(),
                        )
                        .clicked()
                        {
                            app.actions.push(Action::Open(Page::Chats));
                        }
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Settings"),
                            theme::bold(24.0),
                            palette.text,
                        );
                    });
                    ui.add_space(14.0);
                    search(app, ui, ui.available_width());
                    ui.add_space(6.0);
                    let filter = Filter::new(&app.settings_search);
                    let mut found = false;
                    for section in sections(app) {
                        found |= section.show(ui, app, &filter);
                    }
                    if !found {
                        ui.add_space(24.0);
                        theme::paragraph(
                            ui,
                            crate::i18n::gettext(locale, "No settings match “{query}”.")
                                .replace("{query}", app.settings_search.trim()),
                            theme::regular(14.0),
                            palette.secondary,
                        );
                    }
                },
            );
            ui.add_space(TOP_MARGIN);
        });
}

/// Widest the settings column grows.
const COLUMN_WIDTH: f32 = 640.0;
/// Least space beside the settings column.
const SIDE_MARGIN: f32 = 32.0;
/// Space above and below the settings column.
const TOP_MARGIN: f32 = 24.0;
/// What the title row needs beside the caption buttons ZapFast draws: Back
/// and the title.
const TITLE_MIN_CONTENT: f32 = 220.0;

/// Where the settings column was laid out, for layout tests.
pub fn column_id() -> egui::Id {
    egui::Id::unique("settings-column")
}

/// The search field above the settings. Ctrl+F focuses it.
fn search(app: &mut App, ui: &mut egui::Ui, width: f32) {
    let palette = app.palette;
    let mut text = app.settings_search.clone();
    let response = widgets::search_field(
        ui,
        app.locale,
        &palette,
        egui::Id::unique(SEARCH_ID),
        &mut text,
        &crate::i18n::gettext(app.locale, "Search settings"),
        width,
    );
    if text != app.settings_search {
        app.actions.push(Action::SearchSettings(text));
    }
    if app.focus_settings_search {
        app.focus_settings_search = false;
        response.request_focus();
        response.scroll_to_me(Some(Align::Min));
    }
}

/// What the theme setting says under it while the catalogue loads or when
/// something went wrong. Each message is asked for by itself, so every
/// language can say it its own way, and through `translated`, so that the
/// search keeps its English words.
fn theme_status(locale: Locale, status: fastframe_theme::Status) -> Text {
    use fastframe_theme::{Problem, Status};
    match status {
        Status::Loading => translated(locale, "Loading local themes…"),
        Status::SelectedUnavailable => translated(
            locale,
            "The selected theme is unavailable. Keeping the last usable appearance. See the log for details.",
        ),
        Status::Problem(Problem::Unreadable) => translated(
            locale,
            "The themes folder could not be read. See the log for details.",
        ),
        Status::Problem(Problem::TooManyEntries) => translated(
            locale,
            "The themes folder has more than 512 entries. Keep fewer files there to list the custom palettes.",
        ),
        Status::Problem(Problem::TooManyThemes) => translated(
            locale,
            "Only 128 custom palettes can be listed. Keep fewer JSON files in the themes folder to see the rest.",
        ),
        Status::Problem(Problem::OmarchyUnreadable) => translated(
            locale,
            "The Omarchy palette could not be loaded. Keeping the last usable appearance. See the log for details.",
        ),
        Status::Problem(Problem::LoaderFailed | _) => translated(
            locale,
            "Custom themes could not be loaded. Run zapfast reload-themes to try again.",
        ),
    }
}

/// Every settings section, in page order, with the rows this setup offers.
fn sections(app: &App) -> Vec<Section> {
    let locale = app.locale;
    let palette = app.palette;
    let [
        appearance_title,
        chats_title,
        notifications_title,
        devices_title,
        privacy_title,
        system_title,
        account_title,
        files_title,
        about_title,
    ] = category_titles(locale);

    let mut appearance = Section::new(appearance_title);
    let status = app
        .custom_themes
        .status(app.settings.custom_theme.as_deref());
    let detail = if let Some(status) = status {
        theme_status(locale, status)
    } else if app.custom_themes.follows_omarchy() {
        translated(locale, "Follow system uses your Omarchy colours.")
    } else {
        Text::default()
    };
    appearance.full_row(translated(locale, "Theme"), detail, theme_row);
    appearance.row(
        translated(locale, "Font"),
        translated(
            locale,
            "System is your desktop's interface font. Inter looks the same on every computer.",
        ),
        font_picker,
    );
    appearance.row(
        translated(locale, "Wallpaper"),
        Text::default(),
        move |ui, app| {
            let label = if app.account().settings.wallpaper_image.is_some() {
                crate::i18n::gettext(app.locale, "Image").into_owned()
            } else {
                wallpaper_label(app.locale, app.settings.wallpaper_color_for(palette.dark))
            };
            let accessible = crate::i18n::gettext(app.locale, "Wallpaper");
            if framed_action(
                ui,
                &palette,
                &label,
                accessible.as_ref(),
                "settings-wallpaper",
            )
            .clicked()
            {
                app.actions.push(Action::Open(Page::Wallpaper));
            }
        },
    );
    appearance.row_with_reserve(
        translated(locale, "Zoom"),
        keyed(translated(
            locale,
            "Ctrl+Plus and Ctrl+Minus work anywhere, and Ctrl+0 resets it.",
        )),
        116.0,
        zoom_control,
    );
    appearance.row(translated(locale, "Language"), "", language_picker);
    // macOS keeps its own traffic lights over ZapFast's headers.
    if cfg!(any(windows, target_os = "linux")) {
        appearance.row_with_reserve(
            translated(locale, "Custom title bar"),
            translated(
                locale,
                "Draw ZapFast's own title bar and window buttons instead of the desktop's.",
            ),
            TOGGLE_RESERVE,
            custom_titlebar_switch,
        );
    }

    let mut chats = Section::new(chats_title);
    chats.toggle(
        translated(locale, "Enter sends"),
        keyed(translated(locale, "When off, Ctrl+Enter sends.")),
        |settings| &mut settings.enter_sends,
    );
    chats.account_toggle(
        translated(locale, "Download files automatically"),
        translated(
            locale,
            "Files up to 64 MiB download as they come into view.",
        ),
        |settings| &mut settings.auto_download,
    );
    chats.account_toggle(
        translated(locale, "Fetch older history"),
        translated(
            locale,
            "Asks your phone in the background for older messages in the open, pinned and ten most recent chats.",
        ),
        |settings| &mut settings.history_prefetch,
    );
    // macOS has no public API to pause other apps' media.
    if crate::media_pause::SUPPORTED {
        chats.toggle(
            translated(locale, "Pause other media while recording or playing"),
            translated(locale, "Music and videos in other apps resume afterwards."),
            |settings| &mut settings.pause_other_media,
        );
    }
    chats.row_with_reserve(
        translated(locale, "Keep chats archived"),
        translated(
            locale,
            "When off, a new message brings an archived chat back to the list.",
        ),
        TOGGLE_RESERVE,
        move |ui, app| {
            let mut keep = app.settings.keep_chats_archived;
            let response = widgets::switch(ui, &mut keep);
            theme::reveal_focus(&response);
            let label = crate::i18n::gettext(app.locale, "Keep chats archived");
            announce_switch(ui, &response, keep, label.as_ref());
            if response.changed() {
                app.actions.push(Action::SetKeepChatsArchived(keep));
            }
        },
    );
    chats.row_with_reserve(
        translated(locale, "Locked chats code"),
        translated(
            locale,
            "Opens the Locked tab on this computer. It hides chats, it does not encrypt them.",
        ),
        if app.settings.chat_lock_code_hash.is_some() {
            280.0
        } else {
            220.0
        },
        move |ui, app| {
            // The buffer lives in egui memory: the hash is the only
            // stored form, so there is nothing to read it back from.
            let code_id = egui::Id::unique("settings-chat-lock-code");
            let mut code: String = ui.data_mut(|data| data.get_temp(code_id).unwrap_or_default());
            let has_hash = app.settings.chat_lock_code_hash.is_some();
            let clear = crate::i18n::gettext(app.locale, "Clear");
            let clear_width = if has_hash {
                theme::soft_button_width(ui, clear.as_ref(), false)
            } else {
                0.0
            };
            let clear_room = if has_hash { 8.0 + clear_width } else { 0.0 };
            let width = 200.0_f32.min((ui.available_width() - clear_room).max(0.0));
            let response = ui.add(
                egui::TextEdit::singleline(&mut code)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(width)
                    .hint_text(crate::i18n::gettext(app.locale, "Secret code"))
                    .password(true),
            );
            let locked_label = crate::i18n::gettext(app.locale, "Locked chats code");
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_label(locked_label.as_ref());
            });
            if response.changed() {
                let trimmed = code.trim().to_owned();
                app.actions.push(Action::SetChatLockCode(Some(trimmed)));
            }
            if has_hash && theme::soft_button(ui, &palette, None, clear.as_ref(), false).clicked() {
                code.clear();
                app.actions
                    .push(Action::ShowDialog(Dialog::ConfirmClearChatLockCode));
            }
            ui.data_mut(|data| data.insert_temp(code_id, code));
        },
    );

    let mut notifications = Section::new(notifications_title);
    notifications.account_toggle(
        translated(locale, "Desktop notifications"),
        translated(
            locale,
            "For chats you are not looking at. Muted chats stay quiet.",
        ),
        |settings| &mut settings.notifications,
    );
    if app.account().settings.notifications {
        let (title, description) = sound_text(locale, false);
        notifications.toggle(
            translated(locale, "Show message content in notifications"),
            translated(locale, "When off, they say only “New message”."),
            |settings| &mut settings.notification_content,
        );
        notifications.row_with_reserve(title, description, 252.0, |ui, app| {
            sound_control(ui, app, false)
        });
        notifications.row(
            translated(locale, "Limit repeat notifications"),
            translated(
                locale,
                "After one notification, a chat stays quiet for 10 minutes. Opening the chat resets this. In groups, mentions and replies to you still notify.",
            ),
            |ui, app| {
                let palette = app.palette;
                let locale = app.locale;
                let selected = app.account().settings.limit_notifications;
                let accessible = crate::i18n::gettext(locale, "Limit notifications");
                combo_picker(
                    ui,
                    &palette,
                    "limit_notifications",
                    selected.label(locale).as_ref(),
                    accessible.as_ref(),
                    None,
                    |ui| {
                        for limit in crate::settings::NotificationLimit::ALL {
                            if theme_option(
                                ui,
                                &palette,
                                limit.label(locale).as_ref(),
                                limit == selected,
                            ) {
                                app.account_mut().settings.limit_notifications = limit;
                                app.account_mut().mark_settings_dirty();
                            }
                        }
                    },
                );
            },
        );
        notifications.toggle(
            translated(locale, "Play sounds for group messages"),
            translated(
                locale,
                "When off, only mentions and replies to you make a sound.",
            ),
            |settings| &mut settings.group_sounds,
        );
        let (title, description) = sound_text(locale, true);
        notifications.row_with_reserve(title, description, 252.0, |ui, app| {
            sound_control(ui, app, true)
        });
    }

    let mut devices = Section::new(devices_title);
    devices.row(
        translated(locale, "Microphone"),
        translated(locale, "For voice messages and calls."),
        |ui, app| device_picker(ui, app, DeviceKind::Microphone),
    );
    devices.row(
        translated(locale, "Speaker"),
        translated(
            locale,
            "For voice messages, videos, sounds and calls. A sound already playing finishes where it started.",
        ),
        |ui, app| device_picker(ui, app, DeviceKind::Speaker),
    );
    devices.row(
        translated(locale, "Camera"),
        translated(locale, "For video calls."),
        |ui, app| device_picker(ui, app, DeviceKind::Camera),
    );

    let mut privacy = Section::new(privacy_title);
    let receipts_note = if app.account_receipts_off {
        translated(locale, "Off for your account, so only groups get them.")
    } else {
        translated(locale, "Let people see when you read their messages.")
    };
    privacy.account_toggle(
        translated(locale, "Send read receipts"),
        receipts_note,
        |settings| &mut settings.send_read_receipts,
    );
    privacy.account_toggle(
        translated(locale, "Show when you are typing"),
        "",
        |settings| &mut settings.send_typing,
    );
    app_lock_rows(app, &mut privacy);
    privacy.row(
        translated(locale, "Blocked contacts"),
        "",
        move |ui, app| {
            if theme::pill_button(
                ui,
                &app.palette,
                &crate::i18n::gettext(locale, "Manage"),
                false,
            )
            .clicked()
            {
                app.actions
                    .push(Action::ShowDialog(Dialog::BlockedContacts));
            }
        },
    );
    // The account values live on the phone: they are shown once fetched and
    // edited only while connected with a fresh snapshot.
    let editable = app.is_connected() && app.account_privacy.editable();
    let note = if app.account_privacy.fetch_failed {
        Some(crate::i18n::gettext(
            locale,
            "Could not load your account privacy. Trying again when ZapFast reconnects.",
        ))
    } else if !app.is_connected() {
        Some(crate::i18n::gettext(
            locale,
            "Connect to WhatsApp to change your account privacy.",
        ))
    } else if !app.account_privacy.loaded {
        Some(crate::i18n::gettext(
            locale,
            "Loading your account privacy…",
        ))
    } else {
        None
    };
    if let Some(note) = note {
        privacy.block(Vec::new(), move |ui, _app| {
            widgets::rich_text(ui, &note, theme::regular(12.5), palette.secondary);
            ui.add_space(10.0);
        });
    }
    for kind in PrivacyKind::ALL {
        let Some(current) = app.account_privacy.get(kind) else {
            continue;
        };
        let title = Text {
            shown: kind.label(locale),
            source: kind.label(Locale::English),
        };
        let mut description = Text {
            shown: kind.hint(locale),
            source: kind.hint(Locale::English),
        };
        // The people an Except list leaves out are chosen on the phone.
        if current == PrivacyChoice::Except {
            let note = translated(locale, "Change who is excluded on your phone.");
            let join = |hint: &str, note: &str| {
                if hint.is_empty() {
                    note.to_owned()
                } else {
                    format!("{hint} {note}")
                }
            };
            description = Text {
                shown: join(&description.shown, &note.shown).into(),
                source: join(&description.source, &note.source).into(),
            };
        }
        privacy.row(title, description, move |ui, app| {
            ui.add_enabled_ui(editable, |ui| privacy_control(ui, app, kind));
        });
    }

    let mut system = Section::new(system_title);
    // A closed Mac app stays in the Dock, which brings its window back, so
    // on macOS the same setting decides only the menu-bar item.
    if cfg!(target_os = "macos") {
        system.toggle(
            translated(locale, "Show in the menu bar"),
            keyed(translated(
                locale,
                "Closing the window keeps ZapFast in the Dock. Quit with Ctrl+Q.",
            )),
            |settings| &mut settings.keep_running_in_background,
        );
    } else {
        system.toggle(
            translated(locale, "Keep running when the window closes"),
            keyed(translated(locale, "Quit from the tray or with Ctrl+Q.")),
            |settings| &mut settings.keep_running_in_background,
        );
    }
    if app.start_with_system.is_some() {
        system.row_with_reserve(
            translated(locale, "Start at login"),
            translated(locale, "Starts in the tray, without a window."),
            TOGGLE_RESERVE,
            move |ui, app| {
                let Some(mut enabled) = app.start_with_system else {
                    return;
                };
                let response = widgets::switch(ui, &mut enabled);
                theme::reveal_focus(&response);
                let label = crate::i18n::gettext(app.locale, "Start at login");
                announce_switch(ui, &response, enabled, label.as_ref());
                if response.changed() {
                    app.actions.push(Action::SetStartWithSystem(enabled));
                }
            },
        );
    }
    system.toggle(
        translated(locale, "Check for updates"),
        translated(
            locale,
            "Asks GitHub once a day, sending only the ZapFast version.",
        ),
        |settings| &mut settings.check_for_updates,
    );
    system.toggle(
        translated(locale, "Download updates automatically"),
        translated(
            locale,
            "You still choose when to restart. Package managers and Flatpak update ZapFast themselves.",
        ),
        |settings| &mut settings.download_updates_automatically,
    );
    let environment = app
        .settings
        .proxy
        .is_empty()
        .then(crate::proxy::for_whatsapp)
        .flatten();
    let description = match environment {
        Some(proxy) => {
            let redacted = proxy.redacted();
            let text = translated(locale, "Using {proxy} from the environment.");
            Text {
                shown: text.shown.replace("{proxy}", &redacted).into(),
                source: text.source.replace("{proxy}", &redacted).into(),
            }
        }
        None => translated(
            locale,
            "For WhatsApp, media, and updates. Empty uses ALL_PROXY or HTTPS_PROXY.",
        ),
    };
    system.row(translated(locale, "Proxy"), description, move |ui, app| {
        ui.ctx()
            .data_mut(|data| data.insert_temp(proxy_drawn_id(), true));
        let id = proxy_draft_id();
        let mut draft = ui
            .data(|data| data.get_temp::<String>(id))
            .unwrap_or_else(|| app.settings.proxy.clone());
        let response = ui.add(
            egui::TextEdit::singleline(&mut draft)
                .hint_text("socks5h://127.0.0.1:9050")
                .font(theme::regular(13.0))
                .text_color(palette.text)
                .desired_width(200.0_f32.min(ui.available_width())),
        );
        if response.lost_focus() {
            app.actions.push(Action::SetProxy(draft.clone()));
            ui.data_mut(|data| data.remove::<String>(id));
        } else if response.has_focus() {
            ui.data_mut(|data| data.insert_temp(id, draft));
        }
    });
    system.row(
        translated(locale, "GIPHY API key"),
        if crate::settings::BUILT_IN_GIPHY_KEY.is_some() {
            translated(
                locale,
                "For GIF search. Replaces the key this build includes.",
            )
        } else {
            translated(
                locale,
                "For GIF search. Get a free key at developers.giphy.com.",
            )
        },
        move |ui, app| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.settings.giphy_key)
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .desired_width(200.0_f32.min(ui.available_width())),
            );
            if response.changed() {
                app.actions.push(Action::SettingsChanged);
            }
        },
    );

    let mut account_section = Section::new(account_title);
    account_section.block(
        vec![
            translated(locale, "Your name"),
            Text {
                shown: crate::i18n::pgettext(locale, "profile", "About"),
                source: "About".into(),
            },
            translated(locale, "Change profile picture"),
            translated(locale, "Unlink this computer"),
            translated(locale, "Add account"),
            translated(locale, "Remove this account"),
        ],
        |ui, app| account(app, ui),
    );

    let mut files = Section::new(files_title);
    // The account on screen: each number keeps its own archive and media.
    let state = app.account().dirs.state.clone();
    let open_folder = crate::i18n::gettext(locale, "Open folder");
    files.row(
        translated(locale, "Message archive"),
        app.account().dirs.archive_db().display().to_string(),
        {
            let open_folder = open_folder.clone();
            move |ui, app| {
                if theme::soft_button(ui, &palette, Some(Icon::ExternalLink), &open_folder, false)
                    .clicked()
                {
                    app.actions.push(Action::OpenFolder(state));
                }
            }
        },
    );
    let custom = app.settings.download_folder.clone();
    let media = custom
        .clone()
        .unwrap_or_else(|| app.account().dirs.media_cache_dir());
    files.row_with_reserve(
        translated(locale, "Downloads"),
        media.display().to_string(),
        340.0,
        move |ui, app| {
            if theme::soft_button(ui, &palette, Some(Icon::ExternalLink), &open_folder, false)
                .clicked()
            {
                let _ = std::fs::create_dir_all(&media);
                app.actions.push(Action::OpenFolder(media.clone()));
            }
            if theme::soft_button(
                ui,
                &palette,
                None,
                &crate::i18n::gettext(app.locale, "Change…"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::PickDownloadFolder);
            }
            if custom.is_some()
                && theme::soft_button(
                    ui,
                    &palette,
                    None,
                    &crate::i18n::gettext(app.locale, "Use default"),
                    false,
                )
                .clicked()
            {
                app.actions.push(Action::SetDownloadFolder(None));
            }
        },
    );
    files.block(
        vec![
            translated(locale, "Storage used"),
            translated(locale, "Media cache"),
            translated(locale, "Images"),
            translated(locale, "Videos and GIFs"),
            translated(locale, "Stickers"),
            translated(locale, "Other"),
            translated(locale, "Clear…"),
        ],
        storage_usage,
    );
    let log = app.dirs.log_file();
    files.row(
        translated(locale, "Log"),
        log.display().to_string(),
        move |ui, app| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::FileText),
                &crate::i18n::gettext(app.locale, "Open"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::OpenLog(log));
            }
        },
    );

    let mut about_section = Section::new(about_title);
    about_section.block(
        vec![
            "ZapFast".into(),
            translated(locale, "Keyboard shortcuts"),
            translated(locale, "Source code"),
        ],
        |ui, app| about(app, ui),
    );

    vec![
        appearance,
        chats,
        notifications,
        devices,
        privacy,
        system,
        account_section,
        files,
        about_section,
    ]
}

/// The app lock: a password, how long ZapFast may go unused, and the form
/// that sets, changes, or removes the password.
fn app_lock_rows(app: &App, privacy: &mut Section) {
    use crate::app_lock::FormMode;
    let locale = app.locale;
    let palette = app.palette;
    let enabled = app.settings.app_lock_hash.is_some();
    privacy.row_with_reserve(
        translated(locale, "App lock"),
        translated(
            locale,
            "Asks for a password at start and after a while unused. It keeps people using this computer out of your chats and encrypts nothing more. A forgotten password means unlinking.",
        ),
        300.0,
        move |ui, app| {
            use crate::i18n::gettext;
            // The row lays its controls out from the right.
            let modes = if enabled {
                vec![
                    (FormMode::TurnOff, gettext(app.locale, "Turn off…")),
                    (FormMode::Change, gettext(app.locale, "Change password…")),
                ]
            } else {
                vec![(FormMode::Set, gettext(app.locale, "Set password…"))]
            };
            for (mode, label) in modes {
                if theme::soft_button(ui, &palette, None, &label, false).clicked() {
                    app.actions.push(Action::AppLockForm(Some(mode)));
                }
            }
        },
    );
    if app.app_lock.form.is_some() {
        // Found by the same words as its row, so a search keeps them together.
        privacy.block(
            vec![
                translated(locale, "App lock"),
                translated(locale, "Lock after"),
            ],
            app_lock_form,
        );
    }
    if enabled {
        privacy.row(
            translated(locale, "Lock after"),
            keyed(translated(
                locale,
                "Time without using ZapFast, also counted while it is in the tray. Ctrl+Shift+L locks it at once.",
            )),
            move |ui, app| {
                let selected = app.settings.app_lock_after;
                let accessible = crate::i18n::gettext(app.locale, "Lock after");
                combo_picker(
                    ui,
                    &palette,
                    "app_lock_after",
                    selected.label(app.locale).as_ref(),
                    accessible.as_ref(),
                    None,
                    |ui| {
                        for after in crate::settings::AutoLock::ALL {
                            if theme_option(
                                ui,
                                &palette,
                                after.label(app.locale).as_ref(),
                                after == selected,
                            ) {
                                app.actions.push(Action::SetAutoLock(after));
                            }
                        }
                    },
                );
            },
        );
    }
}

/// The password form under the app lock row. Its fields belong to the view;
/// the passwords leave them only for the checking thread.
fn app_lock_form(ui: &mut egui::Ui, app: &mut App) {
    use crate::app_lock::{FormError, FormMode, MIN_PASSWORD_CHARS};
    use crate::i18n::gettext;
    let palette = app.palette;
    let locale = app.locale;
    let Some(form) = app.app_lock.form.as_mut() else {
        return;
    };
    let mode = form.mode;
    let busy = form.busy;
    let mut submit = false;
    ui.add_space(4.0);
    theme::text(
        ui,
        match mode {
            FormMode::Set => gettext(locale, "Set an app lock password"),
            FormMode::Change => gettext(locale, "Change the app lock password"),
            FormMode::TurnOff => gettext(locale, "Turn off the app lock"),
        },
        theme::semibold(14.0),
        palette.text,
    );
    let count = MIN_PASSWORD_CHARS.to_string();
    let mut fields: Vec<(&mut String, String, &'static str)> = Vec::new();
    if mode != FormMode::Set {
        fields.push((
            &mut form.current,
            gettext(locale, "Current password").into_owned(),
            "app-lock-current",
        ));
    }
    if mode != FormMode::TurnOff {
        fields.push((
            &mut form.new,
            gettext(locale, "New password, at least {count} characters").replace("{count}", &count),
            "app-lock-new",
        ));
        fields.push((
            &mut form.confirm,
            gettext(locale, "Type the new password again").into_owned(),
            "app-lock-confirm",
        ));
    }
    let focus_first = ui.memory(|memory| memory.focused().is_none());
    for (index, (text, hint, id)) in fields.into_iter().enumerate() {
        let id = egui::Id::unique(id);
        // TextEdit surrenders focus on Enter; take the key before drawing it.
        submit |= ui.memory(|memory| memory.has_focus(id))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let response = ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(text)
                .id(id)
                .password(true)
                .hint_text(hint)
                .font(theme::regular(13.0))
                .desired_width(320.0_f32.min(ui.available_width())),
        );
        if index == 0 && focus_first && !busy {
            response.request_focus();
        }
    }
    let error = form.error.map(|error| match error {
        FormError::TooShort => gettext(locale, "The password needs at least {count} characters.")
            .replace("{count}", &count),
        FormError::Mismatch => gettext(locale, "The two new passwords are different.").into_owned(),
        FormError::WrongCurrent => gettext(locale, "Wrong password. Try again.").into_owned(),
    });
    if let Some(error) = error {
        widgets::rich_text(ui, &error, theme::regular(12.5), palette.danger);
    }
    ui.horizontal(|ui| {
        let confirm = match mode {
            FormMode::Set => gettext(locale, "Turn on"),
            FormMode::Change => gettext(locale, "Change password"),
            FormMode::TurnOff => gettext(locale, "Turn off"),
        };
        submit |= ui
            .add_enabled_ui(!busy, |ui| match mode {
                FormMode::TurnOff => super::dialogs::danger_button(ui, app, &confirm),
                FormMode::Set | FormMode::Change => {
                    theme::pill_button(ui, &palette, &confirm, true)
                }
            })
            .inner
            .clicked();
        if ui
            .add_enabled_ui(!busy, |ui| {
                theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false)
            })
            .inner
            .clicked()
        {
            app.actions.push(Action::AppLockForm(None));
        }
        if busy {
            theme::spinner(ui, 16.0, palette.accent);
        }
    });
    ui.add_space(10.0);
    if submit && !busy {
        app.actions.push(Action::SubmitAppLockForm);
    }
}

/// A translated description that names keys, with Cmd and Option on macOS.
/// The search still finds it by its English source.
fn keyed(text: Text) -> Text {
    Text {
        shown: super::keys::label(&text.shown).into(),
        source: text.source,
    }
}

/// The theme row: its dropdown on the right, the two theme links under its
/// description instead of stacked in the control column.
fn theme_row(ui: &mut egui::Ui, app: &mut App, title: &str, description: &str) {
    let palette = app.palette;
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - CONTROL_RESERVE).max(120.0));
            widgets::rich_text(ui, title, theme::medium(14.0), palette.text);
            if !description.is_empty() {
                let detail = widgets::line(
                    ui,
                    description,
                    theme::regular(12.5),
                    palette.secondary,
                    ui.available_width(),
                    usize::MAX,
                );
                let (rect, _) = ui.allocate_exact_size(detail.size(), Sense::hover());
                if ui.is_rect_visible(rect) {
                    detail.paint(ui, rect.min, palette.secondary);
                }
            }
            theme_links(ui, app, &palette);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            theme_picker(ui, app);
        });
    });
    ui.add_space(12.0);
}

/// The two theme actions under the Theme description.
fn theme_links(ui: &mut egui::Ui, app: &mut App, palette: &Palette) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(14.0, 4.0);
        let open = crate::i18n::gettext(app.locale, "Open themes folder");
        let response = theme::link(ui, &*open, theme::medium(12.5), palette.accent);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), open.as_ref())
        });
        let response = response.on_hover_text(open.as_ref());
        if response.clicked() {
            app.actions.push(Action::OpenThemesFolder);
        }
        let guide = crate::i18n::gettext(app.locale, "How to make a theme");
        let response = theme::link(ui, &*guide, theme::medium(12.5), palette.accent);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), guide.as_ref())
        });
        let response = response.on_hover_text(guide.as_ref());
        if response.clicked() {
            app.actions.push(Action::OpenUrl(THEMES_GUIDE.to_owned()));
        }
    });
}

/// The theme menu on the right of its row.
fn theme_picker(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let selected = app
        .settings
        .custom_theme
        .as_deref()
        .map(|name| fastframe_theme::display_name(name).to_owned())
        .unwrap_or_else(|| app.settings.theme.said(app.locale).into_owned());
    let label = crate::i18n::gettext(app.locale, "Theme");
    combo_picker(
        ui,
        &palette,
        "appearance_theme",
        &selected,
        label.as_ref(),
        Some(320.0),
        |ui| {
            for &choice in ThemeChoice::ALL {
                if theme_option(
                    ui,
                    &palette,
                    &choice.said(app.locale),
                    app.settings.custom_theme.is_none() && app.settings.theme == choice,
                ) {
                    app.actions.push(Action::SetTheme(choice));
                }
            }
            if app.custom_themes.picker_themes().next().is_some() {
                ui.separator();
            }
            for custom in app.custom_themes.picker_themes() {
                if theme_option(
                    ui,
                    &palette,
                    fastframe_theme::display_name(&custom.filename),
                    app.settings.custom_theme.as_deref() == Some(custom.filename.as_str()),
                ) {
                    app.actions
                        .push(Action::SetCustomTheme(custom.filename.clone()));
                }
            }
        },
    );
}

/// The website's page on writing a theme.
const THEMES_GUIDE: &str = "https://zapfast.rocks/themes/";

/// The interface language menu.
fn font_picker(ui: &mut egui::Ui, app: &mut App) {
    use crate::settings::FontChoice;
    let palette = app.palette;
    let selected = app.settings.font;
    // "Inter" is a name; "System" is a word.
    let label = |choice: FontChoice| match choice {
        FontChoice::System => crate::i18n::gettext(app.locale, "System").into_owned(),
        FontChoice::Inter => choice.label().to_owned(),
    };
    let accessible = crate::i18n::gettext(app.locale, "Font");
    combo_picker(
        ui,
        &palette,
        "interface_font",
        &label(selected),
        accessible.as_ref(),
        None,
        |ui| {
            for choice in FontChoice::ALL {
                if theme_option(ui, &palette, &label(choice), selected == choice) {
                    app.actions.push(Action::SetFont(choice));
                }
            }
        },
    );
}

fn language_picker(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let selected = app.settings.interface_language;
    let label = match selected {
        Some(locale) => locale.label().to_owned(),
        None => crate::i18n::gettext(app.locale, "Auto").into_owned(),
    };
    let accessible = crate::i18n::gettext(app.locale, "Language");
    combo_picker(
        ui,
        &palette,
        "interface_language",
        &label,
        accessible.as_ref(),
        None,
        |ui| {
            if theme_option(
                ui,
                &palette,
                crate::i18n::gettext(app.locale, "Auto").as_ref(),
                selected.is_none(),
            ) {
                app.actions.push(Action::SetInterfaceLanguage(None));
            }
            for locale in Locale::ALL {
                if theme_option(ui, &palette, locale.label(), selected == Some(locale)) {
                    app.actions.push(Action::SetInterfaceLanguage(Some(locale)));
                }
            }
        },
    );
}

/// Wallpaper colour picker and live preview.
pub fn wallpaper_show(app: &mut App, ui: &mut egui::Ui) {
    super::banner(app, ui);
    let palette = app.palette;
    let body_height = ui.available_height().max(0.0);
    ui.with_layout(
        Layout::left_to_right(Align::Min).with_main_align(Align::Min),
        |ui| {
            const HEADER_HEIGHT: f32 = 52.0;
            const MIN_PREVIEW_WIDTH: f32 = 180.0;
            let total_width = ui.available_width();
            let left_width = (total_width * 0.42)
                .clamp(220.0, 520.0)
                .min((total_width - MIN_PREVIEW_WIDTH).max(0.0));
            let palette_width = (left_width - 40.0).max(0.0);
            let preview_width = (total_width - left_width).max(0.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, body_height),
                Layout::top_down(Align::Min).with_main_align(Align::Min),
                |ui| {
                    let section = ui.max_rect();
                    let header = Rect::from_min_size(
                        section.left_top(),
                        vec2(left_width, HEADER_HEIGHT),
                    );
                    ui.painter().rect_filled(header, 0.0, palette.panel);
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(header)
                            .layout(
                                Layout::left_to_right(Align::Center)
                                    .with_main_align(Align::Min),
                            ),
                        |ui| {
                            ui.add_space(24.0);
                            if theme::icon_button(
                                ui,
                                Icon::ArrowLeft,
                                20.0,
                                palette.secondary,
                                palette.text,
                                crate::i18n::gettext(app.locale, "Back to settings").as_ref(),
                            )
                            .clicked()
                            {
                                app.actions.push(Action::Open(Page::Settings));
                            }
                            theme::text(
                                ui,
                                crate::i18n::gettext(app.locale, "Set chat wallpaper"),
                                theme::bold(18.0),
                                palette.text,
                            );
                        },
                    );

                    let palette_rect = Rect::from_min_size(
                        pos2(section.left() + 20.0, header.bottom() + 20.0),
                        vec2(palette_width, (body_height - HEADER_HEIGHT - 20.0).max(0.0)),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(palette_rect)
                            .layout(Layout::top_down(Align::Min).with_main_align(Align::Min)),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("wallpaper-palette")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.allocate_ui_with_layout(
                                        vec2(palette_width, 28.0),
                                        Layout::top_down(Align::Center),
                                        |ui| {
                                            let mut doodles = app.settings.show_wallpaper;
                                            let checkbox = ui.checkbox(
                                                &mut doodles,
                                                crate::i18n::gettext(app.locale, "Add doodles"),
                                            );
                                            checkbox.on_hover_text(crate::i18n::gettext(
                                                app.locale,
                                                "Show the default doodles over the selected colour.",
                                            ));
                                            if doodles != app.settings.show_wallpaper {
                                                app.actions.push(Action::SetWallpaperDoodles(doodles));
                                            }
                                        },
                                    );
                                    ui.add_space(12.0);
                                    image_buttons(app, ui, palette_width);
                                    ui.add_space(18.0);
                                    let button_width = 80.0;
                                    let item_spacing = ui.spacing().item_spacing.x;
                                    let columns = ((palette_width + item_spacing)
                                        / (button_width + item_spacing))
                                        .floor()
                                        .max(1.0)
                                        as usize;
                                    let grid_width = button_width * columns as f32
                                        + item_spacing * columns.saturating_sub(1) as f32;
                                    ui.horizontal(|ui| {
                                        ui.add_space((palette_width - grid_width).max(0.0) / 2.0);
                                        ui.horizontal_wrapped(|ui| {
                                            let selected =
                                                app.settings.wallpaper_color_for(palette.dark);
                                            for color in WallpaperColor::choices(palette.dark) {
                                                if wallpaper_color_button(
                                                    ui,
                                                    &palette,
                                                    app.locale,
                                                    *color,
                                                    selected,
                                                ) {
                                                    app.actions.push(Action::SetWallpaperColor(*color));
                                                }
                                            }
                                        });
                                    });
                                });
                        },
                    );
                },
            );
            let divider_x = ui.cursor().left();
            let divider_top = ui.cursor().top();
            ui.allocate_ui_with_layout(
                vec2(preview_width, body_height),
                Layout::top_down(Align::Min).with_main_align(Align::Min),
                |ui| {
                    let section = ui.max_rect();
                    let header = Rect::from_min_size(
                        section.left_top(),
                        vec2(preview_width, HEADER_HEIGHT),
                    );
                    ui.painter().rect_filled(header, 0.0, palette.panel);
                    ui.painter().text(
                        header.center(),
                        egui::Align2::CENTER_CENTER,
                        crate::i18n::gettext(app.locale, "Wallpaper preview").as_ref(),
                        theme::bold(18.0),
                        palette.text,
                    );
                    let preview = Rect::from_min_size(
                        header.left_bottom(),
                        vec2(preview_width, (body_height - HEADER_HEIGHT).max(0.0)),
                    );
                    // The same look the chat draws, image and theme colour included.
                    wallpaper::paint_rect(ui, preview, &app.wallpaper());
                },
            );
            ui.painter().line_segment(
                [
                    pos2(divider_x, divider_top),
                    pos2(divider_x, divider_top + body_height),
                ],
                Stroke::new(1.0, palette.outline),
            );
        },
    );
}

/// "Choose image…", and "Remove image" while one is set, centred over the
/// colours. An image replaces the colour and doodles in the chat.
fn image_buttons(app: &mut App, ui: &mut egui::Ui, width: f32) {
    let palette = app.palette;
    let choose = crate::i18n::gettext(app.locale, "Choose image…");
    let remove = crate::i18n::gettext(app.locale, "Remove image");
    let has_image = app.account().settings.wallpaper_image.is_some();
    let spacing = ui.spacing().item_spacing.x;
    let mut row_width = theme::soft_button_width(ui, &choose, true);
    if has_image {
        row_width += spacing + theme::soft_button_width(ui, &remove, true);
    }
    ui.allocate_ui_with_layout(
        vec2(width, 32.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_space(((width - row_width) / 2.0).max(0.0));
            if theme::soft_button(ui, &palette, Some(Icon::Image), &choose, false).clicked() {
                app.actions.push(Action::PickWallpaperImage);
            }
            if has_image
                && theme::soft_button(ui, &palette, Some(Icon::Trash), &remove, false).clicked()
            {
                app.actions.push(Action::RemoveWallpaperImage);
            }
        },
    );
}

/// A wallpaper colour's name in the interface language.
fn wallpaper_label(locale: Locale, color: WallpaperColor) -> String {
    match color {
        WallpaperColor::Theme => {
            crate::i18n::pgettext(locale, "wallpaper colour", "Theme").into_owned()
        }
        color => color.label().to_owned(),
    }
}

fn wallpaper_color_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    color: WallpaperColor,
    selected: WallpaperColor,
) -> bool {
    let fill = color.color32(palette);
    let label = wallpaper_label(locale, color);
    // Theme follows the palette, so its swatch names itself.
    let text = if color == WallpaperColor::Theme {
        egui::RichText::new(label.as_str())
            .font(theme::medium(13.0))
            .color(palette.text)
    } else {
        egui::RichText::new(" ")
    };
    let button = egui::Button::new(text)
        .min_size(Vec2::splat(80.0))
        .fill(fill)
        .stroke(if color == selected {
            Stroke::new(4.0, fill.gamma_multiply(0.5))
        } else if color == WallpaperColor::Theme {
            // Otherwise the swatch vanishes into a panel of the same colour.
            Stroke::new(1.0, palette.outline)
        } else {
            Stroke::NONE
        })
        .corner_radius(CornerRadius::ZERO);
    let response = ui.add(button).on_hover_text(label.as_str());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            color == selected,
            label.as_str(),
        )
    });
    response.clicked()
}

/// The space this account's media cache takes, split by kind, with the
/// button that empties it.
fn storage_usage(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let locale = app.locale;
    let stats = app.storage_stats.unwrap_or_default();
    let measured = app.storage_stats.is_some();
    let total = stats.bytes_total();
    ui.horizontal(|ui| {
        theme::text(
            ui,
            crate::i18n::gettext(locale, "Storage used"),
            theme::medium(14.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let clearing = app.storage_clearing;
            let label = crate::i18n::gettext(locale, "Clear…");
            let clear = ui
                .add_enabled_ui(measured && total > 0 && !clearing, |ui| {
                    theme::soft_button(ui, &palette, Some(Icon::Trash), &label, false)
                })
                .inner;
            if clear.clicked() {
                let id = app.account().id.clone();
                app.actions
                    .push(Action::ShowDialog(Dialog::ConfirmClearMediaCache(id)));
            }
            // A reading that never arrived shows no size rather than zero.
            if measured {
                theme::text(
                    ui,
                    crate::util::bytes(total),
                    theme::semibold(14.0),
                    palette.text,
                );
            }
        });
    });
    ui.add_space(2.0);
    // Each number has a cache of its own: say whose this is.
    let account = app.account().display_label(locale);
    let hint = widgets::line(
        ui,
        &crate::i18n::gettext(
            locale,
            "Photos, videos, stickers and files {account} downloaded to this computer. Clearing them keeps your messages; attachments download again when you open them.",
        )
        .replace("{account}", &account),
        theme::regular(12.5),
        palette.secondary,
        ui.available_width(),
        usize::MAX,
    );
    let (rect, _) = ui.allocate_exact_size(hint.size(), Sense::hover());
    if ui.is_rect_visible(rect) {
        hint.paint(ui, rect.min, palette.secondary);
    }
    if !measured {
        return;
    }
    ui.add_space(10.0);
    // Other only shows when there is something in it.
    for (label, count, bytes, always) in [
        (
            crate::i18n::gettext(locale, "Images"),
            stats.images,
            stats.image_bytes,
            true,
        ),
        (
            crate::i18n::gettext(locale, "Videos and GIFs"),
            stats.videos,
            stats.video_bytes,
            true,
        ),
        (
            crate::i18n::gettext(locale, "Stickers"),
            stats.stickers,
            stats.sticker_bytes,
            true,
        ),
        (
            crate::i18n::gettext(locale, "Other"),
            stats.other,
            stats.other_bytes,
            false,
        ),
    ] {
        if always || count > 0 {
            storage_bar_row(ui, &palette, &label, count, bytes, total);
        }
    }
}

/// One labelled bar: the kind, how many files and how much they weigh, and
/// the share of the total they take.
fn storage_bar_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    count: u64,
    bytes: u64,
    total: u64,
) {
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::medium(14.0), palette.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            theme::text(
                ui,
                format!("{count} · {}", crate::util::bytes(bytes)),
                theme::regular(12.5),
                palette.secondary,
            );
        });
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, rect.height() / 2.0, palette.outline);
        let width = crate::model::StorageStats::bar_width(bytes, total, rect.width());
        if width > 0.5 {
            ui.painter().rect_filled(
                Rect::from_min_size(rect.min, vec2(width, rect.height())),
                rect.height() / 2.0,
                palette.accent,
            );
        }
    }
    ui.add_space(8.0);
}

/// A titled group of settings on a rounded card.
fn section(
    ui: &mut egui::Ui,
    palette: &Palette,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(12.0);
    theme::text(ui, title, theme::bold(18.0), palette.text);
    ui.add_space(8.0);
    Frame::new()
        .fill(theme::blend(palette.panel, palette.surface, 0.5))
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(Margin {
            left: 20,
            right: 20,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
    ui.add_space(8.0);
}

/// A subtle hairline between two rows inside a settings card.
fn row_divider(ui: &mut egui::Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(16.0),
        rect.center().y,
        Stroke::new(1.0, palette.outline),
    );
}

/// The profile picture's side in Settings > Account.
const ACCOUNT_AVATAR: f32 = 56.0;
/// The gap between the picture, the profile, and each account button.
const ACCOUNT_GAP: f32 = 14.0;
/// The least room the profile keeps for its name and number beside the
/// account buttons; with less, the buttons take a row of their own.
const ACCOUNT_NAME_MIN: f32 = 200.0;
/// The pencil beside our name that edits it, and the gap before it.
const ACCOUNT_PENCIL: f32 = 15.0;
const ACCOUNT_PENCIL_GAP: f32 = 6.0;
/// What the pencil takes from the name's row: its button and the gap.
pub(crate) const ACCOUNT_PENCIL_ROOM: f32 =
    ACCOUNT_PENCIL + theme::ICON_BUTTON_PAD + ACCOUNT_PENCIL_GAP;

/// The buttons under our profile, left to right, each with what it does.
/// With other numbers here, unlinking this one also takes it off the
/// switcher; the last one stays, waiting to be linked again.
fn account_buttons(app: &App) -> Vec<(Icon, String, Action)> {
    let leave = if app.has_several_accounts() {
        (
            Icon::LogOut,
            crate::i18n::gettext(app.locale, "Remove this account").to_string(),
            Action::ShowDialog(Dialog::ConfirmRemoveAccount(app.account().id.clone())),
        )
    } else {
        (
            Icon::LogOut,
            crate::i18n::gettext(app.locale, "Unlink this computer").to_string(),
            Action::ShowDialog(Dialog::ConfirmUnlink),
        )
    };
    vec![
        (
            Icon::Plus,
            crate::i18n::gettext(app.locale, "Add account").to_string(),
            Action::AddAccount,
        ),
        leave,
    ]
}

/// Whether account buttons `buttons` points wide fit beside the profile in a
/// row `row` points wide, leaving the name its least room.
fn account_buttons_beside(row: f32, buttons: f32) -> bool {
    row - ACCOUNT_AVATAR - 2.0 * ACCOUNT_GAP - buttons >= ACCOUNT_NAME_MIN
}

/// Our WhatsApp profile, which can be edited in place, and unlinking.
fn account(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let name = app.me_name.clone().unwrap_or_default();
    let me = app.me.clone().unwrap_or_default();
    let phone = crate::model::phone_of(&me)
        .map(crate::util::phone)
        .unwrap_or_else(|| me.clone());
    // The name and About being edited; `None` while not editing.
    let draft_id = ui.scope_id().with("profile_draft");
    let mut draft: Option<(String, String)> = ui.data_mut(|data| data.get_temp(draft_id));
    let mut submitted = false;
    // The buttons are measured in the reader's language: a fixed slot beside
    // the profile let longer labels run over the name and number (#1303).
    let buttons = account_buttons(app);
    let buttons_width = buttons
        .iter()
        .map(|(_, label, _)| theme::soft_button_width(ui, label, true))
        .sum::<f32>()
        + ACCOUNT_GAP * buttons.len().saturating_sub(1) as f32;
    let row = ui.available_width();
    let beside = account_buttons_beside(row, buttons_width);
    let name_width = if beside {
        row - ACCOUNT_AVATAR - 2.0 * ACCOUNT_GAP - buttons_width
    } else {
        row - ACCOUNT_AVATAR - ACCOUNT_GAP
    }
    .max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = ACCOUNT_GAP;
        let picture = app.avatar_full(&me).or_else(|| app.avatar(&me));
        let change_picture = crate::i18n::gettext(app.locale, "Change profile picture");
        if widgets::clickable_avatar(
            ui,
            &palette,
            &name,
            &me,
            ACCOUNT_AVATAR,
            picture.as_deref(),
            &change_picture,
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(change_picture.as_ref())
        .clicked()
        {
            app.actions.push(Action::PickProfilePicture);
        }
        ui.vertical(|ui| {
            ui.set_width(name_width);
            if let Some((draft_name, draft_about)) = &mut draft {
                submitted |= profile_field(
                    ui,
                    &palette,
                    draft_name,
                    &crate::i18n::gettext(app.locale, "Your name"),
                    25,
                );
                ui.add_space(6.0);
                submitted |= profile_field(
                    ui,
                    &palette,
                    draft_about,
                    &crate::i18n::pgettext(app.locale, "profile", "About"),
                    139,
                );
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = ACCOUNT_PENCIL_GAP;
                let shown = if name.is_empty() {
                    crate::i18n::gettext(app.locale, "Linked device")
                } else {
                    name.clone().into()
                };
                // A long name is cut short of the pencil, so the pair stays
                // inside the room the buttons leave it.
                ui.scope(|ui| {
                    ui.set_max_width((name_width - ACCOUNT_PENCIL_ROOM).max(0.0));
                    theme::text(ui, shown, theme::semibold(16.0), palette.text);
                });
                if theme::icon_button(
                    ui,
                    Icon::Pencil,
                    ACCOUNT_PENCIL,
                    palette.secondary,
                    palette.text,
                    &crate::i18n::gettext(app.locale, "Edit your name and About"),
                )
                .clicked()
                {
                    draft = Some((name.clone(), app.me_about.clone().unwrap_or_default()));
                }
            });
            theme::text(ui, &phone, theme::regular(13.0), palette.secondary);
            if let Some(about) = &app.me_about {
                theme::paragraph(ui, about, theme::regular(13.0), palette.secondary);
            }
        });
        if beside {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Right to left: the last button is the rightmost.
                for (icon, label, action) in buttons.iter().rev() {
                    if theme::soft_button(ui, &palette, Some(*icon), label, false).clicked() {
                        app.actions.push(action.clone());
                    }
                }
            });
        }
    });
    if !beside {
        // Too narrow for the buttons beside the profile: a row of their own
        // under the name, which wraps when even that is too narrow.
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(ACCOUNT_AVATAR + ACCOUNT_GAP);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(ACCOUNT_GAP, 8.0);
                for (icon, label, action) in &buttons {
                    if theme::soft_button(ui, &palette, Some(*icon), label, false).clicked() {
                        app.actions.push(action.clone());
                    }
                }
            });
        });
    }
    if let Some((draft_name, draft_about)) = &draft {
        ui.add_space(10.0);
        let mut done = false;
        ui.horizontal(|ui| {
            ui.add_space(ACCOUNT_AVATAR + ACCOUNT_GAP);
            let name = draft_name.trim();
            let about = draft_about.trim();
            let changed_name =
                (!name.is_empty() && app.me_name.as_deref() != Some(name)).then(|| name.to_owned());
            let changed_about =
                (app.me_about.as_deref().unwrap_or_default() != about).then(|| about.to_owned());
            let save = crate::i18n::gettext(app.locale, "Save");
            if theme::pill_button(ui, &palette, &save, true).clicked() || submitted {
                if changed_name.is_some() || changed_about.is_some() {
                    app.actions.push(Action::SetProfile {
                        name: changed_name,
                        about: changed_about,
                    });
                }
                done = true;
            }
            let cancel = crate::i18n::gettext(app.locale, "Cancel");
            if theme::pill_button(ui, &palette, &cancel, false).clicked() {
                done = true;
            }
        });
        if done {
            draft = None;
        }
    }
    ui.add_space(10.0);
    ui.data_mut(|data| {
        if let Some(draft) = draft {
            data.insert_temp(draft_id, draft);
        } else {
            data.remove::<(String, String)>(draft_id);
        }
    });
}

/// A single-line profile text field with its caption above it. Returns
/// whether Enter submitted it.
fn profile_field(
    ui: &mut egui::Ui,
    palette: &Palette,
    value: &mut String,
    label: &str,
    limit: usize,
) -> bool {
    theme::text(ui, label, theme::medium(12.5), palette.secondary);
    let response = ui.add(
        egui::TextEdit::singleline(value)
            .font(theme::regular(14.0))
            .text_color(palette.text)
            .char_limit(limit)
            .desired_width(ui.available_width()),
    );
    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
}

/// The version, links to more about ZapFast, and who made it.
fn about(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let (logo, _) = ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
        theme::mark(ui, logo.center(), 44.0);
        ui.vertical(|ui| {
            theme::text(
                ui,
                format!("ZapFast {}", env!("CARGO_PKG_VERSION")),
                theme::semibold(16.0),
                palette.text,
            );
            theme::paragraph(
                ui,
                crate::i18n::gettext(
                    app.locale,
                    "A native WhatsApp client built with Rust, egui, and whatsapp-rust.",
                ),
                theme::regular(13.0),
                palette.secondary,
            );
        });
    });
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if let Some(update) = &app.update {
            let label = crate::i18n::gettext(app.locale, "Update to {version}")
                .replace("{version}", &update.version);
            if theme::soft_button(ui, &palette, Some(Icon::Download), &label, false).clicked() {
                app.actions.push(Action::ShowUpdate);
            }
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Keyboard),
            &crate::i18n::gettext(app.locale, "Keyboard shortcuts"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ShowDialog(Dialog::Shortcuts));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Info),
            &crate::i18n::gettext(app.locale, "About"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ShowDialog(Dialog::About));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::ExternalLink),
            &crate::i18n::gettext(app.locale, "Source code"),
            false,
        )
        .clicked()
        {
            app.actions
                .push(Action::OpenUrl(env!("CARGO_PKG_REPOSITORY").to_owned()));
        }
    });
    ui.add_space(14.0);
    if widgets::credit(ui, &palette, app.locale) {
        app.actions
            .push(Action::OpenUrl(widgets::AUTHOR_URL.to_owned()));
    }
}

/// Tells a screen reader that a switch is a switch, with its state and name.
fn announce_switch(ui: &egui::Ui, response: &egui::Response, on: bool, label: &str) {
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), on, label));
}

/// The Custom title bar switch. Turning it over replaces the window, so it
/// goes through its action rather than straight into the settings.
fn custom_titlebar_switch(ui: &mut egui::Ui, app: &mut App) {
    let label = crate::i18n::gettext(app.locale, "Custom title bar");
    let mut value = app.settings.custom_titlebar;
    let response = widgets::switch(ui, &mut value);
    theme::reveal_focus(&response);
    announce_switch(ui, &response, value, &label);
    if response.changed() {
        app.actions.push(Action::SetCustomTitlebar(value));
    }
}

fn toggle(
    ui: &mut egui::Ui,
    app: &mut App,
    label: &str,
    description: &str,
    field: impl Fn(&mut crate::settings::Settings) -> &mut bool,
) {
    let palette = app.palette;
    let mut value = *field(&mut app.settings);
    let mut changed = false;
    widgets::setting_row_with_reserve(ui, &palette, label, description, TOGGLE_RESERVE, |ui| {
        let response = widgets::switch(ui, &mut value);
        theme::reveal_focus(&response);
        announce_switch(ui, &response, value, label);
        changed = response.changed();
    });
    if changed {
        *field(&mut app.settings) = value;
        app.actions.push(Action::SettingsChanged);
    }
}

fn account_toggle(
    ui: &mut egui::Ui,
    app: &mut App,
    label: &str,
    description: &str,
    field: impl Fn(&mut crate::settings::AccountSettings) -> &mut bool,
) {
    let palette = app.palette;
    let mut value = *field(&mut app.account_mut().settings);
    let mut changed = false;
    widgets::setting_row_with_reserve(ui, &palette, label, description, TOGGLE_RESERVE, |ui| {
        let response = widgets::switch(ui, &mut value);
        theme::reveal_focus(&response);
        announce_switch(ui, &response, value, label);
        changed = response.changed();
    });
    if changed {
        *field(&mut app.account_mut().settings) = value;
        app.account_mut().mark_settings_dirty();
    }
}

/// Title and description of the sound for new messages or for mentions and
/// replies to us, as Pidgin plays one sound for messages and alerts when a
/// chat says your name.
fn sound_text(locale: Locale, mention: bool) -> (Text, Text) {
    if mention {
        (
            translated(locale, "Mention sound"),
            translated(locale, "When a group mentions you or replies to you."),
        )
    } else {
        (translated(locale, "Message sound"), Text::default())
    }
}

/// The sound menu, with a button that plays the current choice.
fn sound_control(ui: &mut egui::Ui, app: &mut App, mention: bool) {
    use crate::i18n::{gettext, pgettext};
    use crate::settings::NotificationSound;
    let palette = app.palette;
    let locale = app.locale;
    let current = if mention {
        app.settings.mention_sound.clone()
    } else {
        app.settings.message_sound.clone()
    };
    let choices = [
        (NotificationSound::Receive, "Pidgin".into()),
        (NotificationSound::Alert, gettext(locale, "Pidgin alert")),
        (NotificationSound::System, gettext(locale, "System default")),
        // Translators: no notification sound.
        (NotificationSound::None, pgettext(locale, "sound", "None")),
    ];
    let selected = match &current {
        NotificationSound::Custom(path) => path.file_name().map_or_else(
            || crate::i18n::gettext(locale, "Custom").into_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        sound => choices
            .iter()
            .find(|(choice, _)| choice == sound)
            .map(|(_, name)| name.to_string())
            .unwrap_or_default(),
    };
    let (sound_label, _) = sound_text(app.locale, mention);
    let play = format!(
        "{}: {}",
        gettext(locale, "Play"),
        sound_label.shown.as_ref()
    );
    if !matches!(current, NotificationSound::System | NotificationSound::None)
        && theme::icon_button(ui, Icon::Play, 16.0, palette.secondary, palette.text, &play)
            .clicked()
    {
        app.actions.push(Action::PreviewSound(current.clone()));
    }
    combo_picker(
        ui,
        &palette,
        ("notification-sound", mention),
        &selected,
        sound_label.shown.as_ref(),
        None,
        |ui| {
            for (sound, name) in choices {
                if theme_option(ui, &palette, &name, current == sound) {
                    app.actions
                        .push(Action::SetNotificationSound { mention, sound });
                }
            }
            if theme_option(
                ui,
                &palette,
                gettext(locale, "Choose a file…").as_ref(),
                false,
            ) {
                app.actions.push(Action::PickNotificationSound { mention });
            }
        },
    );
}

/// One account privacy category's picker: what the phone holds, and the
/// values it takes. While a write is in flight it is disabled, so a second
/// pick cannot race the first.
fn privacy_control(ui: &mut egui::Ui, app: &mut App, kind: PrivacyKind) {
    let palette = app.palette;
    let current = app.account_privacy.get(kind);
    let locale = app.locale;
    let selected = current.map_or(Cow::Borrowed("\u{2014}"), |choice| choice.label(locale));
    let pending = app.account_privacy.pending(kind);
    let label = kind.label(locale);
    ui.add_enabled_ui(!pending, |ui| {
        let salt = format!("privacy_{}", kind.wire_name());
        combo_picker(ui, &palette, salt, &selected, &label, None, |ui| {
            for choice in kind.choices() {
                if theme_option(
                    ui,
                    &palette,
                    &choice.label(locale),
                    current == Some(*choice),
                ) {
                    app.actions.push(Action::SetAccountPrivacy {
                        kind,
                        choice: *choice,
                    });
                }
            }
        });
    });
}

/// The devices of one kind the machine reports, as `(id, name)`.
fn listed_devices(app: &App, kind: DeviceKind) -> Vec<(String, String)> {
    let list = &app.call_devices;
    match kind {
        DeviceKind::Microphone => list
            .microphones
            .iter()
            .map(|device| (device.id.clone(), device.label.clone()))
            .collect(),
        DeviceKind::Speaker => list
            .speakers
            .iter()
            .map(|device| (device.id.clone(), device.label.clone()))
            .collect(),
        DeviceKind::Camera => list
            .cameras
            .iter()
            .map(|device| (device.id.clone(), device.label.clone()))
            .collect(),
    }
}

/// What a device picker shows for the current choice: the device's name, the
/// default, or, for a device that is not plugged in now, the name saved when
/// it was picked or last seen (its id, for a choice saved before names were)
/// and that it is not connected.
fn device_label(
    locale: Locale,
    devices: &crate::settings::DevicePreferences,
    kind: DeviceKind,
    listed: &[(String, String)],
) -> String {
    let Some(id) = devices.get(kind) else {
        return default_device_label(locale, kind);
    };
    if let Some((_, name)) = listed.iter().find(|(known, _)| known == id) {
        return name.clone();
    }
    let saved = devices.name(kind).unwrap_or(id).to_owned();
    // An empty list means discovery has not answered yet, not that nothing is
    // plugged in.
    if listed.is_empty() {
        return saved;
    }
    format!(
        "{saved} ({})",
        crate::i18n::gettext(locale, "not connected")
    )
}

/// The picker's first entry: the system default for sound, the first camera
/// for video, since a camera has no system default.
fn default_device_label(locale: Locale, kind: DeviceKind) -> String {
    match kind {
        DeviceKind::Camera => crate::i18n::gettext(locale, "First camera").into_owned(),
        DeviceKind::Microphone | DeviceKind::Speaker => {
            crate::i18n::gettext(locale, "System default").into_owned()
        }
    }
}

/// A picker for the microphone, speaker or camera every recording, sound and
/// call uses, from the devices the machine reports.
fn device_picker(ui: &mut egui::Ui, app: &mut App, kind: DeviceKind) {
    let palette = app.palette;
    let listed = listed_devices(app, kind);
    let current = app.settings.devices.get(kind).map(str::to_owned);
    let (salt, accessible) = match kind {
        DeviceKind::Microphone => (
            "settings-microphone",
            crate::i18n::gettext(app.locale, "Microphone"),
        ),
        DeviceKind::Speaker => (
            "settings-speaker",
            crate::i18n::gettext(app.locale, "Speaker"),
        ),
        DeviceKind::Camera => (
            "settings-camera",
            crate::i18n::gettext(app.locale, "Camera"),
        ),
    };
    let selected = device_label(app.locale, &app.settings.devices, kind, &listed);
    combo_picker(
        ui,
        &palette,
        salt,
        &selected,
        accessible.as_ref(),
        None,
        |ui| {
            let default = default_device_label(app.locale, kind);
            if theme_option(ui, &palette, &default, current.is_none()) {
                app.actions.push(Action::SetPreferredDevice(kind, None));
            }
            for (id, name) in &listed {
                if theme_option(ui, &palette, name, current.as_deref() == Some(id.as_str())) {
                    app.actions
                        .push(Action::SetPreferredDevice(kind, Some(id.clone())));
                }
            }
        },
    );
}

/// One row in a settings dropdown: text cut to one line and a trailing
/// check when selected, clear of the popup scrollbar.
fn theme_option(ui: &mut egui::Ui, palette: &theme::Palette, text: &str, selected: bool) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let radius = CornerRadius::same(theme::RADIUS_SMALL);
    let fill = if selected {
        palette.accent.gamma_multiply(0.14)
    } else if response.hovered() || response.is_pointer_button_down_on() {
        palette.surface_hover
    } else {
        Color32::TRANSPARENT
    };
    let ink = if selected {
        palette.accent
    } else {
        palette.text
    };
    let mut elided = false;
    if ui.is_rect_visible(rect) {
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, radius, fill);
        }
        let line = widgets::line(
            ui,
            text,
            theme::regular(13.5),
            ink,
            (rect.width() - 10.0 - 24.0).max(0.0),
            1,
        );
        elided = line.elided;
        line.paint(
            ui,
            pos2(rect.left() + 10.0, rect.center().y - line.size().y / 2.0),
            ink,
        );
        if selected {
            let check = Rect::from_center_size(
                pos2(rect.right() - 12.0, rect.center().y),
                Vec2::splat(14.0),
            );
            Icon::Check.image(palette.accent, 14.0).paint_at(ui, check);
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, text)
    });
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, f32::from(theme::RADIUS_SMALL));
    let mut response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if elided {
        response = response.on_hover_text(text);
    }
    response.clicked()
}

/// A compact dropdown shared by every picker in Settings: one height, one
/// width, left-padded single-line text with an ellipsis, and a framed field.
/// The popup's scrollbar takes its own space instead of painting over rows.
fn combo_picker<R>(
    ui: &mut egui::Ui,
    palette: &Palette,
    id_salt: impl egui::AsIdSalt,
    selected: &str,
    accessible_label: &str,
    menu_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::Response {
    let palette = *palette;
    let combo = ui
        .scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.interact_size.y = COMBO_HEIGHT;
            spacing.button_padding = vec2(COMBO_LEFT_PAD, 0.0);
            spacing.icon_width = 16.0;
            spacing.icon_width_inner = 16.0;
            spacing.icon_spacing = 6.0;
            let visuals = &mut ui.visuals_mut().widgets;
            for widget in [
                &mut visuals.inactive,
                &mut visuals.hovered,
                &mut visuals.active,
                &mut visuals.open,
            ] {
                widget.corner_radius = CornerRadius::same(COMBO_RADIUS);
                widget.bg_stroke = Stroke::new(1.0, palette.outline);
                widget.expansion = 0.0;
            }
            visuals.inactive.bg_fill = palette.surface;
            visuals.inactive.weak_bg_fill = palette.surface;
            visuals.hovered.bg_fill = palette.surface_hover;
            visuals.hovered.weak_bg_fill = palette.surface_hover;
            visuals.open.bg_fill = palette.surface_hover;
            visuals.open.weak_bg_fill = palette.surface_hover;
            visuals.active.bg_fill = palette.surface_active;
            visuals.active.weak_bg_fill = palette.surface_active;
            let mut combo = egui::ComboBox::from_id_salt(id_salt)
                .selected_text(" ")
                .width(COMBO_WIDTH.min(ui.available_width()))
                .wrap_mode(egui::TextWrapMode::Truncate)
                .icon(move |ui, rect, _visuals, _open| {
                    theme::paint_icon(ui, Icon::ChevronDown, rect, 16.0, palette.secondary);
                })
                .popup_style(egui::style::StyleModifier::new(|style| {
                    style.spacing.scroll.floating = false;
                    style.spacing.scroll.bar_width = 6.0;
                    style.spacing.scroll.bar_inner_margin = 4.0;
                    style.spacing.scroll.bar_outer_margin = 2.0;
                }));
            if let Some(height) = menu_height {
                combo = combo.height(height);
            }
            combo.show_ui(ui, add_contents)
        })
        .inner;
    let response = combo.response;
    let rect = response.rect;
    let ink = if ui.is_enabled() {
        palette.text
    } else {
        palette.dim
    };
    let line = widgets::line(
        ui,
        selected,
        theme::regular(13.5),
        ink,
        (rect.width() - COMBO_LEFT_PAD - COMBO_CHEVRON_PAD).max(0.0),
        1,
    );
    if ui.is_rect_visible(rect) {
        line.paint(
            ui,
            pos2(
                rect.left() + COMBO_LEFT_PAD,
                rect.center().y - line.size().y / 2.0,
            ),
            ink,
        );
    }
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), accessible_label);
        info.enabled = ui.is_enabled();
        info.current_text_value = Some(selected.to_owned());
        info
    });
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, f32::from(COMBO_RADIUS));
    let response = if line.elided {
        response.on_hover_text(selected)
    } else {
        response
    };
    if response.enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A framed action shaped like a dropdown: 30 points tall with a trailing
/// chevron.
fn framed_action(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    accessible_label: &str,
    id_salt: &str,
) -> egui::Response {
    let width = COMBO_WIDTH.min(ui.available_width());
    let (rect, _) = ui.allocate_exact_size(vec2(width, COMBO_HEIGHT), Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let response = ui.interact(rect, id, Sense::click());
    let radius = CornerRadius::same(COMBO_RADIUS);
    let pressed = response.is_pointer_button_down_on();
    let fill = if pressed {
        palette.surface_active
    } else if response.hovered() {
        palette.surface_hover
    } else {
        palette.surface
    };
    let mut elided = false;
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Inside,
        );
        let line = widgets::line(
            ui,
            label,
            theme::regular(13.5),
            palette.text,
            (rect.width() - COMBO_LEFT_PAD - COMBO_CHEVRON_PAD).max(0.0),
            1,
        );
        elided = line.elided;
        line.paint(
            ui,
            pos2(
                rect.left() + COMBO_LEFT_PAD,
                rect.center().y - line.size().y / 2.0,
            ),
            palette.text,
        );
        let chevron = Rect::from_center_size(
            pos2(rect.right() - 18.0, rect.center().y),
            Vec2::splat(16.0),
        );
        Icon::ChevronRight
            .image(palette.secondary, 16.0)
            .paint_at(ui, chevron);
    }
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), accessible_label);
        info.current_text_value = Some(label.to_owned());
        info
    });
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, f32::from(COMBO_RADIUS));
    let response = if response.enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    if elided {
        response.on_hover_text(label)
    } else {
        response
    }
}

/// "−  100%  +" in a framed pill that matches the dropdowns.
fn zoom_control(ui: &mut egui::Ui, app: &mut App) {
    let palette = app.palette;
    let width = 2.0 * ZOOM_SEGMENT + ZOOM_VALUE;
    let (rect, _) = ui.allocate_exact_size(vec2(width, COMBO_HEIGHT), Sense::hover());
    let radius = CornerRadius::same(COMBO_RADIUS);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, radius, palette.surface);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Inside,
        );
        for x in [rect.left() + ZOOM_SEGMENT, rect.right() - ZOOM_SEGMENT] {
            painter.line_segment(
                [pos2(x, rect.top() + 6.0), pos2(x, rect.bottom() - 6.0)],
                Stroke::new(1.0, palette.outline),
            );
        }
    }
    let minus_rect = Rect::from_min_size(rect.min, vec2(ZOOM_SEGMENT, COMBO_HEIGHT));
    let plus_rect = Rect::from_min_size(
        pos2(rect.right() - ZOOM_SEGMENT, rect.top()),
        vec2(ZOOM_SEGMENT, COMBO_HEIGHT),
    );
    let value_rect = Rect::from_min_max(
        pos2(rect.left() + ZOOM_SEGMENT, rect.top()),
        pos2(rect.right() - ZOOM_SEGMENT, rect.bottom()),
    );
    let smaller = crate::i18n::gettext(app.locale, "Zoom out");
    let can_zoom_out = app.settings.zoom > 0.6;
    if ui
        .add_enabled_ui(can_zoom_out, |ui| {
            zoom_button(ui, minus_rect, Icon::Minus, &palette, "smaller", &smaller)
        })
        .inner
        .clicked()
    {
        app.actions.push(Action::ZoomBy(-0.1));
    }
    let value = format!("{:.0}%", app.settings.zoom * 100.0);
    if ui.is_rect_visible(value_rect) {
        let line = widgets::line(
            ui,
            &value,
            theme::medium(13.0),
            palette.text,
            (value_rect.width() - 4.0).max(0.0),
            1,
        );
        line.paint(
            ui,
            pos2(
                value_rect.center().x - line.size().x / 2.0,
                value_rect.center().y - line.size().y / 2.0,
            ),
            palette.text,
        );
    }
    let larger = crate::i18n::gettext(app.locale, "Zoom in");
    let can_zoom_in = app.settings.zoom < 2.0;
    if ui
        .add_enabled_ui(can_zoom_in, |ui| {
            zoom_button(ui, plus_rect, Icon::Plus, &palette, "larger", &larger)
        })
        .inner
        .clicked()
    {
        app.actions.push(Action::ZoomBy(0.1));
    }
}

fn zoom_button(
    ui: &mut egui::Ui,
    rect: Rect,
    icon: Icon,
    palette: &Palette,
    salt: &'static str,
    label: &str,
) -> egui::Response {
    let id = ui.make_persistent_id(("settings-zoom", salt));
    let response = ui.interact(rect, id, Sense::click());
    let enabled = response.enabled();
    let pressed = enabled && response.is_pointer_button_down_on();
    let hovered = enabled && response.hovered();
    if ui.is_rect_visible(rect) {
        if pressed || hovered {
            let fill = if pressed {
                palette.surface_active
            } else {
                palette.surface_hover
            };
            ui.painter()
                .rect_filled(rect.shrink(1.0), CornerRadius::same(COMBO_RADIUS - 1), fill);
        }
        let ink = if !enabled {
            palette.dim
        } else if hovered || pressed {
            palette.text
        } else {
            palette.secondary
        };
        theme::paint_icon(ui, icon, rect, 14.0, ink);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, f32::from(COMBO_RADIUS));
    #[cfg(any(test, feature = "demo"))]
    crate::ui::focus::name_button(ui.ctx(), label, response.id);
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
    } else {
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picked device that is not plugged in shows the name saved for it,
    /// or its id when it was picked before names were saved; one that is
    /// listed shows its name now, and before the list arrives nothing is
    /// called unplugged.
    #[test]
    fn an_unplugged_device_is_shown_by_its_saved_name() {
        let locale = Locale::English;
        let listed = vec![("0".to_owned(), "Integrated Camera".to_owned())];
        let mut devices = crate::settings::DevicePreferences {
            camera: Some("usb-webcam".into()),
            camera_name: Some("USB Webcam".into()),
            ..Default::default()
        };
        assert_eq!(
            device_label(locale, &devices, DeviceKind::Camera, &listed),
            "USB Webcam (not connected)"
        );
        assert_eq!(
            device_label(locale, &devices, DeviceKind::Camera, &[]),
            "USB Webcam"
        );
        devices.camera_name = None;
        assert_eq!(
            device_label(locale, &devices, DeviceKind::Camera, &listed),
            "usb-webcam (not connected)"
        );
        devices.camera = Some("0".into());
        assert_eq!(
            device_label(locale, &devices, DeviceKind::Camera, &listed),
            "Integrated Camera"
        );
    }

    #[test]
    fn account_buttons_move_below_the_profile_when_they_leave_the_name_too_little() {
        // The picture, two gaps and the buttons, then the name's least room.
        let buttons = 330.0;
        let fits = ACCOUNT_AVATAR + 2.0 * ACCOUNT_GAP + buttons + ACCOUNT_NAME_MIN;
        assert!(account_buttons_beside(fits, buttons));
        assert!(account_buttons_beside(fits + 300.0, buttons));
        assert!(!account_buttons_beside(fits - 1.0, buttons));
        // Longer labels, as a translation has them, need a wider row.
        assert!(!account_buttons_beside(fits, buttons + 40.0));
        assert!(!account_buttons_beside(0.0, 0.0));
    }

    fn titles(section: Section, filter: &Filter) -> Vec<String> {
        let (_, rows) = section.visible(filter);
        rows.into_iter()
            .map(|(row, _)| row.title.shown.into_owned())
            .collect()
    }

    fn window(locale: Locale) -> Section {
        let mut window = Section::new(translated(locale, "Notifications"));
        window.toggle("Check for updates", "Ask GitHub once a day.", |settings| {
            &mut settings.check_for_updates
        });
        let (title, description) = sound_text(locale, false);
        window.row(title, description, |_, _| {});
        window.toggle(
            translated(locale, "Play sounds for group messages"),
            "",
            |settings| &mut settings.group_sounds,
        );
        window
    }

    #[test]
    fn an_empty_search_shows_every_row() {
        let filter = Filter::new("  ");
        assert!(filter.is_empty());
        assert_eq!(window(Locale::English).visible(&filter).1.len(), 3);
    }

    #[test]
    fn a_search_of_only_combining_marks_is_treated_as_empty() {
        let filter = Filter::new("\u{0301}\u{0308}");
        assert!(
            filter.is_empty(),
            "a query that folds to nothing must behave like no search"
        );
    }

    #[test]
    fn the_search_matches_titles_and_descriptions_ignoring_case_and_accents() {
        let rows = |query| titles(window(Locale::English), &Filter::new(query));
        assert_eq!(
            rows("SOUND"),
            ["Message sound", "Play sounds for group messages"]
        );
        assert_eq!(rows("github"), ["Check for updates"]);
        assert!(rows("proxy").is_empty(), "an empty section is left out");
        // German folds its umlauts, so "tone" finds "Töne".
        let german = |query| titles(window(Locale::German), &Filter::new(query));
        assert_eq!(german("tone"), ["Töne für Gruppennachrichten abspielen"]);
    }

    #[test]
    fn a_translated_setting_is_found_in_english_too() {
        let german = |query| titles(window(Locale::German), &Filter::new(query));
        assert_eq!(german("Nachrichtenton"), ["Nachrichtenton"]);
        assert_eq!(german("message sound"), ["Nachrichtenton"]);
    }

    /// What the theme setting says of a status is found in English too. It is
    /// asked for through `translated`, as the rows are: text asked for
    /// through `gettext` keeps no English words for the search.
    #[test]
    fn a_theme_status_is_found_in_english_too() {
        const SOURCE: &str = include_str!("settings.rs");
        // A checkout may hold the file's lines ended with CRLF.
        let source = SOURCE.replace("\r\n", "\n");
        let said = source
            .split("fn theme_status(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("the function that says them");
        assert!(
            !said.contains("gettext("),
            "asked for through gettext, a status loses its English words: {said}"
        );
        let text = theme_status(Locale::German, fastframe_theme::Status::Loading);
        assert_eq!(text.source, "Loading local themes…");
        assert_eq!(
            text.shown,
            crate::i18n::gettext(Locale::German, "Loading local themes…")
        );
    }

    #[test]
    fn a_matching_section_title_keeps_all_its_rows() {
        let rows = titles(window(Locale::German), &Filter::new("notifications"));
        assert_eq!(rows.len(), 3);
        let rows = titles(window(Locale::German), &Filter::new("benachrichtigungen"));
        assert_eq!(rows.len(), 3);
        let rows = titles(window(Locale::Turkish), &Filter::new("bildirimler"));
        assert_eq!(rows.len(), 3);
    }

    /// Every picker shares one closed-field size, so dropdowns line up.
    #[test]
    fn combo_pickers_share_a_consistent_size() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        let palette = Palette::dark();
        let mut size = Vec2::ZERO;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
                ..Default::default()
            },
            |ui| {
                let response = combo_picker(
                    ui,
                    &palette,
                    "test-combo",
                    "Selected",
                    "Label",
                    None,
                    |_| {},
                );
                size = response.rect.size();
            },
        );
        output.textures_delta.clear();
        assert_eq!(size, vec2(COMBO_WIDTH, COMBO_HEIGHT));
    }

    #[test]
    fn setting_toggles_read_as_switches_not_checkboxes() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        ctx.enable_accesskit();
        let root = tempfile::tempdir().expect("tempdir");
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let mut nodes = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    toggle(
                        ui,
                        &mut app,
                        "Check for updates",
                        "Ask GitHub once a day.",
                        |settings| &mut settings.check_for_updates,
                    );
                });
            });
            output.textures_delta.clear();
            if let Some(update) = output.platform_output.accesskit_update {
                nodes = update.nodes.into_iter().map(|(_, node)| node).collect();
            }
        }
        let switch = nodes
            .iter()
            .find(|node| node.label() == Some("Check for updates"))
            .expect("the toggle is announced");
        assert_eq!(switch.role(), egui::accesskit::Role::Switch);
        assert!(switch.toggled().is_some());
    }

    #[test]
    fn blocks_are_found_by_their_keywords() {
        let mut account = Section::new(translated(Locale::English, "Account"));
        account.block(
            vec![translated(Locale::English, "Unlink this computer")],
            |_, _| {},
        );
        assert_eq!(account.visible(&Filter::new("unlink")).1.len(), 1);
        let mut account = Section::new(translated(Locale::English, "Account"));
        account.block(Vec::new(), |_, _| {});
        assert!(account.visible(&Filter::new("unlink")).1.is_empty());
    }

    #[test]
    fn wide_layout_switches_categories_clears_search_and_commits_proxy_draft() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        let root = tempfile::tempdir().expect("tempdir");
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        app.settings_search = "proxy".into();
        let proxy_draft_id = egui::Id::unique("settings-proxy-draft");
        ctx.data_mut(|data| {
            data.insert_temp(category_id(), 5usize);
            data.insert_temp(proxy_draft_id, "socks5h://127.0.0.1:9050".to_owned());
        });

        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH + 120.0, 640.0));
        let run = |ctx: &egui::Context, app: &mut App, input: egui::RawInput| {
            let mut rect = None;
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(app, ui);
                    let id = egui::Id::unique(("settings-category-row", 1usize));
                    rect = ctx.read_response(id).map(|response| response.rect);
                });
            });
            output.textures_delta.clear();
            rect
        };

        // First frame lays out the sidebar so we know where the "Chats" category row sits.
        let chat_row_rect = run(
            &ctx,
            &mut app,
            egui::RawInput {
                screen_rect: Some(wide),
                ..Default::default()
            },
        );
        let center = chat_row_rect
            .expect("wide layout should draw category sidebar rows")
            .center();

        // Click "Chats" (index 1) while search is active and a Proxy draft is pending.
        for pressed in [true, false] {
            let _ = run(
                &ctx,
                &mut app,
                egui::RawInput {
                    screen_rect: Some(wide),
                    events: vec![
                        egui::Event::PointerMoved(center),
                        egui::Event::PointerButton {
                            pos: center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
            );
        }

        assert_eq!(
            ctx.data(|data| data.get_temp::<usize>(category_id())),
            Some(1)
        );
        assert!(
            app.actions
                .iter()
                .any(|action| matches!(action, Action::SearchSettings(text) if text.is_empty())),
            "picking a category should clear an active search"
        );
        assert!(
            app.actions.iter().any(|action| matches!(
                action,
                Action::SetProxy(value) if value == "socks5h://127.0.0.1:9050"
            )),
            "picking another category should commit any pending Proxy draft"
        );
        assert!(
            ctx.data(|data| data.get_temp::<String>(proxy_draft_id))
                .is_none()
        );

        // Narrow windows collapse out of the sidebar layout without panicking.
        let narrow = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH - 120.0, 640.0));
        let mut narrow_output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(narrow),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(&mut app, ui);
                });
            },
        );
        narrow_output.textures_delta.clear();
        assert!(
            ctx.data(|data| data.get_temp::<egui::Rangef>(column_id()))
                .is_some()
        );
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_text(shape, out)),
            _ => {}
        }
    }

    #[test]
    fn wide_layout_shows_only_the_selected_category_content() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        let root = tempfile::tempdir().expect("tempdir");
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        app.locale = Locale::English;
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH + 120.0, 640.0));
        let mut texts = Vec::new();
        let mut run = |ctx: &egui::Context,
                       app: &mut App,
                       input: egui::RawInput,
                       collect: bool|
         -> Option<egui::Pos2> {
            let mut center = None;
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(app, ui);
                    let id = egui::Id::unique(("settings-category-row", 1usize));
                    center = ctx.read_response(id).map(|response| response.rect.center());
                });
            });
            output.textures_delta.clear();
            if collect {
                texts.clear();
                for clipped in &output.shapes {
                    collect_text(&clipped.shape, &mut texts);
                }
            }
            center
        };

        let chat = run(
            &ctx,
            &mut app,
            egui::RawInput {
                screen_rect: Some(wide),
                ..Default::default()
            },
            false,
        )
        .expect("wide layout draws category rows");

        for pressed in [true, false] {
            let _ = run(
                &ctx,
                &mut app,
                egui::RawInput {
                    screen_rect: Some(wide),
                    events: vec![
                        egui::Event::PointerMoved(chat),
                        egui::Event::PointerButton {
                            pos: chat,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                false,
            );
        }
        let _ = run(
            &ctx,
            &mut app,
            egui::RawInput {
                screen_rect: Some(wide),
                ..Default::default()
            },
            true,
        );

        assert!(
            texts.iter().any(|text| text == "Enter sends"),
            "the Chats category shows its own rows: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Keep chats archived"),
            "the Chats category shows its later rows: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "Wallpaper"),
            "rows from another category stay hidden: {texts:?}"
        );
    }

    #[test]
    fn a_proxy_draft_hidden_by_resize_is_not_committed_later() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        let root = tempfile::tempdir().expect("tempdir");
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        app.locale = Locale::English;
        ctx.data_mut(|data| {
            data.insert_temp(category_id(), 0usize);
            data.insert_temp(proxy_draft_id(), "socks5h://127.0.0.1:9050".to_owned());
        });

        // The narrow view renders the Proxy field, so its draft survives.
        let narrow = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH - 120.0, 640.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(narrow),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(&mut app, ui);
                });
            },
        );
        output.textures_delta.clear();
        assert!(
            ctx.data(|data| data.get_temp::<String>(proxy_draft_id()))
                .is_some(),
            "the draft stays while its editor is on screen"
        );

        // Widening shows Appearance instead of the Proxy row; the draft is
        // kept so returning to System restores the edit, but a later category
        // click must not submit a value that was not visible.
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH + 120.0, 640.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(wide),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(&mut app, ui);
                });
            },
        );
        output.textures_delta.clear();
        assert_eq!(
            ctx.data(|data| data.get_temp::<String>(proxy_draft_id())),
            Some("socks5h://127.0.0.1:9050".to_owned()),
            "a hidden editor's draft is preserved for when it returns"
        );
        app.actions.clear();
        let center = ctx
            .read_response(egui::Id::unique(("settings-category-row", 1usize)))
            .expect("the Chats category row")
            .rect
            .center();
        for pressed in [true, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(wide),
                    events: vec![
                        egui::Event::PointerMoved(center),
                        egui::Event::PointerButton {
                            pos: center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        show(&mut app, ui);
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::SetProxy(_))),
            "the discarded draft must not be submitted by navigation"
        );
    }

    #[test]
    fn a_proxy_draft_hidden_by_a_changed_search_is_not_submitted() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        crate::ui::look::install(&ctx, &Palette::dark());
        let root = tempfile::tempdir().expect("tempdir");
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        app.locale = Locale::English;
        app.settings_search = "proxy".into();
        ctx.data_mut(|data| {
            data.insert_temp(category_id(), 5usize);
            data.insert_temp(proxy_draft_id(), "socks5h://127.0.0.1:9050".to_owned());
        });
        let wide = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDE_MIN_WIDTH + 120.0, 640.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(wide),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(&mut app, ui);
                });
            },
        );
        output.textures_delta.clear();
        assert!(
            ctx.data(|data| data.get_temp::<bool>(proxy_live_id()).unwrap_or(false)),
            "the Proxy row was visible under the previous search"
        );

        // The search action applies at the start of the next frame; no idle
        // frame runs between that and the category activation.
        app.settings_search = "zoom".into();
        app.actions.clear();
        let center = ctx
            .read_response(egui::Id::unique(("settings-category-row", 1usize)))
            .expect("the Chats category row")
            .rect
            .center();
        for pressed in [true, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(wide),
                    events: vec![
                        egui::Event::PointerMoved(center),
                        egui::Event::PointerButton {
                            pos: center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        show(&mut app, ui);
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::SetProxy(_))),
            "a draft hidden by the new search must not be submitted"
        );
        assert!(
            ctx.data(|data| data.get_temp::<String>(proxy_draft_id()))
                .is_some(),
            "the draft stays available for when its editor returns"
        );
    }

    #[test]
    fn leaving_settings_clears_the_proxy_editor_visibility_flag() {
        let ctx = egui::Context::default();
        ctx.data_mut(|data| data.insert_temp(proxy_live_id(), true));
        clear_proxy_visibility(&ctx);
        assert!(
            !ctx.data(|data| data.get_temp::<bool>(proxy_live_id()).unwrap_or(false)),
            "reopening Settings must not reuse an old editor-visible flag"
        );
    }
}
