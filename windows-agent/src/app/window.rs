//! The settings window. Closing it hides it; the tray icon keeps the app running.

#[path = "hosting.rs"]
mod hosting;
use super::bridge::{Action, Model, Msg, RecordTarget, Shared};
use super::tray::Tray;
use crate::core::keys::{PhoneAction, key_name};
use crate::core::updates::AppVersion;
use crate::net::hub::HubState;
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, RichText, Stroke, Vec2, pos2, vec2};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// One page per sidebar entry, in sidebar order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Hub,
    Devices,
    Sharing,
    Control,
    Shortcuts,
    App,
}

pub struct SettingsWindow {
    host: hosting::Host,
    page: Page,
    shared: Arc<Shared>,
    tx: UnboundedSender<Msg>,
    tray: Option<Tray>,
    address: String,
    name: String,
    rename: Option<String>,
    show: Arc<dyn Fn() + Send + Sync>,
    /// LITEBRIDGE_SCREENSHOT=<png path>: shows the window as the tray does, closes it, shows it
    /// again, saves it as a PNG and quits. Checks the window's life cycle on any machine.
    screenshot: Option<(String, std::time::Instant, u8)>,
}

impl SettingsWindow {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Shared>,
        tx: UnboundedSender<Msg>,
    ) -> SettingsWindow {
        install_korean_font(&cc.egui_ctx);
        install_style(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        *shared.repaint.lock().unwrap() = Some(Box::new({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        }));
        let show: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        });
        let tray = Tray::new(tx.clone(), {
            let show = show.clone();
            move || show()
        });
        if tray.is_none() {
            log::error!("no tray icon; closing the window will minimize it instead");
            show();
        }
        let m = shared.snapshot();
        SettingsWindow {
            host: hosting::Host::new(show.clone()),
            address: m.prefs.last_address.clone(),
            name: m.default_name.clone(),
            shared,
            tx,
            tray,
            show,
            rename: None,
            page: std::env::var("LITEBRIDGE_PAGE")
                .ok()
                .and_then(|name| Page::ALL.into_iter().find(|p| p.key() == name))
                .unwrap_or(Page::Hub),
            screenshot: std::env::var("LITEBRIDGE_SCREENSHOT")
                .ok()
                .map(|path| (path, std::time::Instant::now(), 0)),
        }
    }

    fn send(&self, action: Action) {
        let _ = self.tx.send(Msg::Ui(action));
    }
}

/// egui's bundled fonts have no Hangul; borrow the system's Korean font.
fn install_korean_font(ctx: &egui::Context) {
    let candidates: &[(&str, u32)] = &[
        ("C:\\Windows\\Fonts\\malgun.ttf", 0),
        ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0),
        ("/usr/share/fonts/truetype/nanum/NanumGothic.ttf", 0),
    ];
    let Some((bytes, index)) = candidates
        .iter()
        .find_map(|(path, index)| std::fs::read(path).ok().map(|b| (b, *index)))
    else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    let mut data = egui::FontData::from_owned(bytes);
    data.index = index;
    fonts.font_data.insert("korean".into(), Arc::new(data));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("korean".into());
    }
    ctx.set_fonts(fonts);
}

impl eframe::App for SettingsWindow {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // Without a tray icon a hidden window could never come back.
            ctx.send_viewport_cmd(if self.tray.is_some() {
                egui::ViewportCommand::Visible(false)
            } else {
                egui::ViewportCommand::Minimized(true)
            });
            self.send(Action::CancelRecord);
            log::info!("settings window closed");
        }
        if self.host.poll() { self.page = Page::Hub; }
        if self.host.role == "host" {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        self.screenshot_script(ctx);
        let m = self.shared.snapshot();
        if let Some(tray) = &mut self.tray {
            tray.update(&m);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let m = self.shared.snapshot();
        if m.link.is_none() && self.page.needs_link() {
            self.page = Page::Hub;
        }
        egui::Panel::top("title-bar")
            .resizable(false)
            .exact_size(48.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(BG))
            .show(ui, title_bar);
        if let Some(req) = self.host.request.clone() {
            egui::Panel::top("approval").show(ui, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("New device request").strong().size(17.0));
                ui.label(format!("{}  ·  {}", req["platform"].as_str().unwrap_or(""), req["ip"].as_str().unwrap_or("")));
                ui.label(req["label"].as_str().unwrap_or("Unknown"));
                ui.label("Check the IP in Tailscale. Approval shares clipboard contents and codes.");
                ui.horizontal(|ui| {
                    if ui.button("Deny").clicked() { self.host.decide(false); }
                    if ui.button("Approve device").clicked() { self.host.decide(true); }
                });
                ui.add_space(6.0);
            });
        }
        egui::Panel::left("navigation")
            .resizable(false)
            .exact_size(250.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 14 }),
            )
            .show(ui, |ui| self.sidebar(ui, &m));
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 16,
                            right: 32,
                            top: 0,
                            bottom: 24,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(self.page.title()).size(28.0).strong().color(TEXT));
                            ui.add_space(18.0);
                            match self.page {
                                Page::Hub => self.hub_page(ui, &m),
                                Page::Devices => self.devices_page(ui, &m),
                                Page::Sharing => self.sharing_page(ui, &m),
                                Page::Control => self.control_page(ui, &m),
                                Page::Shortcuts => self.shortcuts_page(ui, &m),
                                Page::App => self.app_page(ui, &m),
                            }
                        });
                });
            });
        // Borderless, so draw the window's edge.
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("edge")))
            .rect_stroke(
                ctx.content_rect(),
                0.0,
                Stroke::new(1.0, Color32::from_rgb(0xc8, 0xc8, 0xce)),
                egui::StrokeKind::Inside,
            );
    }
}

/// A strip of the custom title bar: dragging it moves the window.
fn title_strip(ui: &mut egui::Ui, height: f32) -> Rect {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click_and_drag());
    if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    rect
}

/// The Windows 11 title bar: app icon and name on the left, caption buttons on the right.
fn title_bar(ui: &mut egui::Ui) {
    let bar = title_strip(ui, 48.0);
    let painter = ui.painter();
    let icon = Rect::from_center_size(pos2(bar.left() + 26.0, bar.center().y), Vec2::splat(20.0));
    painter.rect_filled(icon, 4.0, ACCENT);
    Page::Hub.draw_glyph(painter, icon.shrink(1.0), Color32::WHITE);
    painter.text(
        pos2(icon.right() + 12.0, bar.center().y),
        egui::Align2::LEFT_CENTER,
        "LiteBridge Settings",
        egui::FontId::proportional(12.0),
        TEXT,
    );
    caption_buttons(ui, bar);
}

#[derive(Clone, Copy, PartialEq)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}

/// Minimize, maximize (greyed: the window has a fixed size) and close, as Windows draws them.
fn caption_buttons(ui: &mut egui::Ui, bar: Rect) {
    let size = vec2(46.0, 32.0);
    let close = Rect::from_min_size(pos2(bar.right() - size.x, bar.top()), size);
    for (i, kind) in [Caption::Close, Caption::Maximize, Caption::Minimize].into_iter().enumerate() {
        let rect = close.translate(vec2(-size.x * i as f32, 0.0));
        let sense = if kind == Caption::Maximize { egui::Sense::hover() } else { egui::Sense::click() };
        let response = ui.interact(rect, ui.scope_id().with(("caption", i)), sense);
        let painter = ui.painter();
        let fg = match kind {
            Caption::Maximize => Color32::from_rgb(0xb8, 0xb8, 0xb8),
            Caption::Close if response.hovered() => {
                painter.rect_filled(rect, 0.0, Color32::from_rgb(0xc4, 0x2b, 0x1c));
                Color32::WHITE
            }
            _ => {
                if response.hovered() {
                    painter.rect_filled(rect, 0.0, HOVER);
                }
                TEXT
            }
        };
        let c = rect.center();
        let stroke = Stroke::new(1.0, fg);
        match kind {
            Caption::Minimize => {
                painter.hline((c.x - 5.0)..=(c.x + 5.0), c.y, stroke);
            }
            Caption::Maximize => {
                painter.rect_stroke(Rect::from_center_size(c, Vec2::splat(10.0)), 1.5, stroke, egui::StrokeKind::Inside);
            }
            Caption::Close => {
                painter.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], stroke);
                painter.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], stroke);
            }
        }
        if response.clicked() {
            ui.ctx().send_viewport_cmd(if kind == Caption::Close {
                egui::ViewportCommand::Close
            } else {
                egui::ViewportCommand::Minimized(true)
            });
        }
    }
}

const BG: Color32 = Color32::from_rgb(0xf3, 0xf3, 0xf3);
const CARD: Color32 = Color32::from_rgb(0xfb, 0xfb, 0xfb);
const LINE: Color32 = Color32::from_rgb(0xe5, 0xe5, 0xe5);
const SELECTED: Color32 = Color32::from_rgb(0xea, 0xea, 0xea);
const HOVER: Color32 = Color32::from_rgb(0xed, 0xed, 0xed);
const TEXT: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
const WEAK: Color32 = Color32::from_rgb(0x60, 0x60, 0x60);
const ACCENT: Color32 = Color32::from_rgb(0x00, 0x5f, 0xb8);
const GREEN: Color32 = Color32::from_rgb(0x34, 0xa8, 0x53);
const RED: Color32 = Color32::from_rgb(0xd0, 0x45, 0x3a);
const AMBER: Color32 = Color32::from_rgb(0xe0, 0xa0, 0x20);

impl Page {
    const ALL: [Page; 6] = [
        Page::Hub,
        Page::Devices,
        Page::Sharing,
        Page::Control,
        Page::Shortcuts,
        Page::App,
    ];
    const GROUPS: [(Option<&'static str>, &'static [Page]); 3] = [
        (None, &[Page::Hub, Page::Devices]),
        (Some("Features"), &[Page::Sharing, Page::Control, Page::Shortcuts]),
        (Some("App"), &[Page::App]),
    ];

    /// The LITEBRIDGE_PAGE name, for screenshots of one page.
    fn key(self) -> &'static str {
        match self {
            Page::Hub => "hub",
            Page::Devices => "devices",
            Page::Sharing => "sharing",
            Page::Control => "control",
            Page::Shortcuts => "shortcuts",
            Page::App => "app",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Hub => "Hub",
            Page::Devices => "Devices",
            Page::Sharing => "Sharing",
            Page::Control => "Phone control",
            Page::Shortcuts => "Phone shortcuts",
            Page::App => "Startup and updates",
        }
    }

    fn needs_link(self) -> bool {
        !matches!(self, Page::Hub | Page::App)
    }

    /// A small line icon, like the Fluent icons in the Windows Settings navigation.
    fn draw_glyph(self, painter: &egui::Painter, square: Rect, color: Color32) {
        let c = square.center();
        let stroke = Stroke::new(1.3, color);
        let at = |x: f32, y: f32| c + vec2(x, y);
        let outline = |rect: Rect, radius: f32| {
            painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Middle);
        };
        match self {
            Page::Hub => {
                for y in [-3.5, 3.5] {
                    outline(Rect::from_center_size(at(0.0, y), vec2(13.0, 5.5)), 1.5);
                    painter.circle_filled(at(-3.5, y), 1.0, color);
                }
            }
            Page::Devices => {
                outline(Rect::from_center_size(c, vec2(9.0, 15.0)), 2.0);
                painter.circle_filled(at(0.0, 5.0), 0.9, color);
            }
            Page::Sharing => {
                outline(Rect::from_center_size(at(-2.0, -2.0), vec2(8.0, 10.0)), 1.5);
                outline(Rect::from_center_size(at(2.0, 2.0), vec2(8.0, 10.0)), 1.5);
            }
            Page::Control => {
                painter.add(egui::Shape::closed_line(
                    vec![at(-4.0, -7.0), at(-4.0, 6.0), at(-0.8, 3.0), at(1.8, 7.5), at(3.4, 6.7), at(0.9, 2.3), at(5.0, 2.0)],
                    stroke,
                ));
            }
            Page::Shortcuts => {
                outline(Rect::from_center_size(c, vec2(16.0, 11.0)), 2.0);
                for x in [-4.0, 0.0, 4.0] {
                    painter.circle_filled(at(x, -1.8), 0.9, color);
                }
                painter.line_segment([at(-3.5, 2.5), at(3.5, 2.5)], stroke);
            }
            Page::App => {
                painter.circle_stroke(c, 6.0, stroke);
                painter.circle_filled(c, 2.2, color);
            }
        }
    }
}

/// The Windows 11 light look: Mica grey, small radii, outlined buttons, the default blue accent.
fn install_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.style_mut_of(egui::Theme::Light, |style| {
        use egui::{FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(11.0, 5.0);
        style.spacing.interact_size.y = 32.0;
        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_corner_radius = 8.into();
        v.menu_corner_radius = 8.into();
        v.extreme_bg_color = Color32::WHITE;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.3);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.widgets.noninteractive.fg_stroke.color = TEXT;
        v.widgets.noninteractive.bg_stroke.color = LINE;
        for (widget, fill) in [
            (&mut v.widgets.inactive, Color32::from_rgb(0xfd, 0xfd, 0xfd)),
            (&mut v.widgets.hovered, Color32::from_rgb(0xf6, 0xf6, 0xf6)),
            (&mut v.widgets.active, Color32::from_rgb(0xf3, 0xf3, 0xf3)),
            (&mut v.widgets.open, Color32::from_rgb(0xf6, 0xf6, 0xf6)),
        ] {
            widget.corner_radius = 4.into();
            widget.weak_bg_fill = fill;
            widget.bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, LINE);
            widget.expansion = 0.0;
            widget.fg_stroke.color = TEXT;
        }
    });
}

fn state_color(m: &Model) -> Color32 {
    match m.state {
        HubState::Connected { .. } => GREEN,
        HubState::Stopped(_) => RED,
        HubState::NotConfigured => Color32::GRAY,
        _ => AMBER,
    }
}

/// Windows 11 toggle with an On/Off label on the left.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 20.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool(response.id, *on);
    let hover = if response.hovered() { 1.0 } else { 0.0 };
    let painter = ui.painter();
    let x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    let center = pos2(x, rect.center().y);
    if *on {
        painter.rect_filled(rect, 10.0, ACCENT);
        painter.circle_filled(center, 6.0 + hover, Color32::WHITE);
    } else {
        painter.rect_filled(rect, 10.0, Color32::from_rgb(0xf6, 0xf6, 0xf6));
        painter.rect_stroke(rect, 10.0, Stroke::new(1.0, Color32::from_rgb(0x85, 0x85, 0x85)), egui::StrokeKind::Inside);
        painter.circle_filled(center, 5.0 + hover, Color32::from_rgb(0x5d, 0x5d, 0x5d));
    }
    ui.label(RichText::new(if *on { "On" } else { "Off" }).color(TEXT));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A group of settings cards, stacked with a small gap as in Windows Settings.
fn card(ui: &mut egui::Ui, body: impl FnOnce(&mut Rows)) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        body(&mut Rows { ui, count: 0 });
    });
}

fn setting_card() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(16, 13))
}

struct Rows<'a> {
    ui: &'a mut egui::Ui,
    count: usize,
}

impl Rows<'_> {
    fn gap(&mut self) {
        if self.count > 0 {
            self.ui.add_space(4.0);
        }
        self.count += 1;
    }

    /// Title (and hint) on the left, the control on the right.
    fn row(&mut self, title: &str, hint: Option<&str>, control: impl FnOnce(&mut egui::Ui)) {
        self.gap();
        setting_card().show(self.ui, |ui| {
            ui.set_width(ui.available_width());
            let width = ui.available_width();
            // A lone title is shorter than a control: pad above it so the centered control fits.
            let pad = match hint {
                Some(_) => 0.0,
                None => ((ui.spacing().interact_size.y - ui.text_style_height(&egui::TextStyle::Body)) / 2.0).max(0.0),
            };
            ui.add_space(pad);
            // The text decides the card's height; the control is centered on it.
            let left = ui
                .scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.set_max_width(width * 0.55);
                    ui.label(RichText::new(title).color(TEXT));
                    if let Some(hint) = hint {
                        ui.label(RichText::new(hint).small().color(WEAK));
                    }
                })
                .response
                .rect;
            // At least a control's height, so egui centers rather than top-aligns it.
            let height = left.height().max(ui.spacing().interact_size.y);
            let right = Rect::from_x_y_ranges(
                left.right()..=ui.max_rect().right(),
                (left.center().y - height / 2.0)..=(left.center().y + height / 2.0),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(right)
                    .layout(Layout::right_to_left(Align::Center)),
                control,
            );
            // The control's own rect already reaches `pad` below the title.
        });
    }

    /// A card with its own layout.
    fn free(&mut self, body: impl FnOnce(&mut egui::Ui)) {
        self.gap();
        setting_card().show(self.ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            body(ui);
        });
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(22.0);
    ui.label(RichText::new(text).strong().color(TEXT));
    ui.add_space(8.0);
}

fn footnote(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add_space(6.0);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(WEAK));
        });
}

fn problem(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).color(RED));
}

impl SettingsWindow {
    fn sidebar(&mut self, ui: &mut egui::Ui, m: &Model) {
        ui.spacing_mut().item_spacing.y = 3.0;
        for (i, (_, pages)) in Page::GROUPS.into_iter().enumerate() {
            if i > 0 {
                ui.add_space(10.0);
            }
            for &page in pages {
                let enabled = !page.needs_link() || m.link.is_some();
                if self.sidebar_item(ui, page, enabled).clicked() {
                    self.page = page;
                }
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let text = match &m.controlling {
                Some(phone) => format!("Controlling {}", phone.label),
                None => match m.state {
                    HubState::Connected { .. } => "Connected to hub".into(),
                    HubState::NotConfigured => "No hub".into(),
                    HubState::Stopped(_) => "Disconnected".into(),
                    _ => "Connecting".into(),
                },
            };
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("●").color(state_color(m)));
                ui.label(RichText::new(text).small().color(WEAK))
                    .on_hover_text(m.status_text());
            });
        });
    }

    /// A Windows Settings navigation item: line icon, label, accent pill when selected.
    fn sidebar_item(&self, ui: &mut egui::Ui, page: Page, enabled: bool) -> egui::Response {
        let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), sense);
        let painter = ui.painter();
        let selected = self.page == page;
        if selected {
            painter.rect_filled(rect, 4.0, SELECTED);
            let pill = Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, 16.0));
            painter.rect_filled(pill, 1.5, ACCENT);
        } else if enabled && response.hovered() {
            painter.rect_filled(rect, 4.0, HOVER);
        }
        let color = if enabled { TEXT } else { Color32::from_rgb(0xa0, 0xa0, 0xa0) };
        let icon = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), Vec2::splat(20.0));
        page.draw_glyph(painter, icon, color);
        painter.text(
            Pos2::new(rect.left() + 50.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            page.title(),
            egui::FontId::proportional(14.0),
            color,
        );
        if enabled {
            response
        } else {
            response.on_hover_text("Connect to a hub first")
        }
    }

    fn screenshot_script(&mut self, ctx: &egui::Context) {
        let Some((path, started, step)) = &mut self.screenshot else {
            return;
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let elapsed = started.elapsed().as_millis();
        let visible = ctx
            .input(|i| i.viewport().inner_rect.is_some() && i.viewport().minimized != Some(true));
        match (*step, elapsed) {
            (0, 1000..) => {
                log::info!("script: show from tray");
                (self.show)();
                *step = 1;
            }
            (1, 2000..) => {
                log::info!("script: close");
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                *step = 2;
            }
            (2, 3000..) => {
                log::info!("script: show again (visible before: {visible})");
                (self.show)();
                *step = 3;
            }
            (3, 4500..) => {
                *step = 4;
                let path = path.clone();
                ctx.request_screenshot(move |image| {
                    let rgba: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
                    let saved = image::RgbaImage::from_raw(
                        image.resolution()[0] as u32,
                        image.resolution()[1] as u32,
                        rgba,
                    )
                    .map(|i| i.save(&path));
                    log::info!("screenshot {path}: {saved:?}");
                    std::process::exit(0);
                });
            }
            _ => {}
        }
    }

    fn hub_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        if self.host.role.is_empty() {
            ui.label(RichText::new("Welcome to LiteBridge").size(26.0).strong().color(TEXT));
            footnote(ui, "Share your clipboard, files and codes across your devices. Choose one computer to stay online.");
            ui.add_space(18.0);
            if let Some(link) = &m.link {
                footnote(ui, format!("Your saved connection to {} stays active. Disconnect it below after choosing a role if you need a different hub.", link.address.display()));
            }
            for (role, title, detail, button) in [
                ("host", "Host", "Run the hub here and approve devices on this PC.", "Host on this PC"),
                ("client", "Client", "Use a hub already running on another computer.", "Join a hub"),
            ] {
                card(ui, |rows| rows.free(|ui| {
                    ui.label(RichText::new(title).size(19.0).strong().color(TEXT));
                    ui.label(detail);
                    ui.add_space(5.0);
                    if ui.add(egui::Button::new(RichText::new(button).color(Color32::WHITE)).fill(ACCENT)).clicked() {
                        self.host.choose(role);
                    }
                }));
                ui.add_space(12.0);
            }
            if !self.host.status.is_empty() { problem(ui, self.host.status.clone()); }
            return;
        }
        let hosting = self.host.role == "host";
        if hosting {
            card(ui, |rows| {
                rows.row("Host on this PC", Some("Keep this PC awake and signed in."), |ui| {
                    if self.host.address.is_empty() {
                        if ui.button("Retry").clicked() { self.host.start(); }
                    } else {
                        if ui.button("Copy").clicked() { ui.ctx().copy_text(self.host.address.clone()); }
                        ui.label(RichText::new(&self.host.address).strong());
                    }
                });
            });
            footnote(ui, self.host.status.clone());
            ui.add_space(8.0);
        }
        if m.link.is_none() && !m.enrolling && self.host.request.is_none() {
            let change = if hosting { "Stop hosting and change role" } else { "Change role" };
            if ui.button(change).clicked() {
                self.host.choose("");
                self.address.clear();
                return;
            }
        } else if m.link.is_some() {
            footnote(ui, "Disconnect below to change this computer’s role.");
        }
        if hosting && m.link.is_none() {
            if !self.host.address.is_empty() {
                heading(ui, "Sync this PC too");
                footnote(ui, "Connect the local client, then approve this PC in this window.");
                ui.text_edit_singleline(&mut self.name);
                if ui.add_enabled(!m.enrolling, egui::Button::new("Connect this PC")).clicked() {
                    self.send(Action::Enroll { address: self.host.address.clone(), name: self.name.clone() });
                }
                if let Some(error) = &m.enroll_error { problem(ui, error); }
            }
            return;
        }
        let Some(link) = &m.link else {
            footnote(ui, "Enter the Tailscale address, then approve on your host device within one minute.");
            ui.add_space(8.0);
            card(ui, |rows| {
                rows.row("Hub address", Some("Default port 18420"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.address)
                            .hint_text("100.x.y.z or hub.tailnet.ts.net")
                            .desired_width(230.0),
                    );
                });
                rows.row("PC name", None, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(230.0));
                });
            });
            ui.add_space(12.0);
            let width = ui.available_width();
            ui.allocate_ui_with_layout(vec2(width, 28.0), Layout::right_to_left(Align::Center), |ui| {
                let connect = ui.add_enabled(
                    !m.enrolling && !self.address.trim().is_empty(),
                    egui::Button::new(RichText::new("Connect").color(Color32::WHITE)).fill(ACCENT),
                );
                if connect.clicked() {
                    self.send(Action::Enroll {
                        address: self.address.clone(),
                        name: self.name.clone(),
                    });
                }
                if m.enrolling {
                    ui.spinner();
                }
            });
            if let Some(error) = &m.enroll_error {
                problem(ui, error);
            }
            return;
        };
        card(ui, |rows| {
            rows.row("Status", None, |ui| {
                let status = m.status_text();
                ui.add(egui::Label::new(&status).truncate()).on_hover_text(&status);
                ui.label(RichText::new("●").color(state_color(m)));
            });
            rows.row("Address", None, |ui| {
                ui.label(link.address.display());
            });
            let current = m
                .this_device()
                .map(|d| d.label.clone())
                .unwrap_or_else(|| link.device_id.clone());
            rows.row("PC name", None, |ui| match &mut self.rename {
                Some(text) => {
                    let cancel = ui.button("Cancel").clicked();
                    let save = ui.button("Save").clicked();
                    let field = ui.add(egui::TextEdit::singleline(text).desired_width(170.0));
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if save || enter {
                        let label = text.clone();
                        self.rename = None;
                        let _ = self.tx.send(Msg::Ui(Action::Rename(label)));
                    } else if cancel {
                        self.rename = None;
                    }
                }
                None => {
                    let connected = matches!(m.state, HubState::Connected { .. });
                    if ui.add_enabled(connected, egui::Button::new("Rename")).clicked() {
                        self.rename = Some(current.clone());
                    }
                    ui.label(&current);
                }
            });
            rows.row(
                "Certificate fingerprint",
                Some("Compare the first characters with the certificate fingerprint in the hub log"),
                |ui| {
                    let short: Vec<String> = link
                        .fingerprint
                        .as_bytes()
                        .chunks(4)
                        .take(4)
                        .map(|c| String::from_utf8_lossy(c).into_owned())
                        .collect();
                    ui.label(RichText::new(short.join(" ")).monospace())
                        .on_hover_text(&link.fingerprint);
                },
            );
        });
        heading(ui, "Connect");
        card(ui, |rows| {
            if matches!(m.state, HubState::Waiting { .. }) {
                rows.row("Reconnect now", Some("Skip the retry delay"), |ui| {
                    if ui.button("Reconnect").clicked() {
                        self.send(Action::Reconnect);
                    }
                });
            }
            if let HubState::Stopped(_) = m.state {
                rows.row("Register again", Some("Register again with this hub"), |ui| {
                    if ui.button("Register again").clicked() {
                        self.address = link.address.display();
                        self.send(Action::Forget);
                    }
                });
            }
            rows.row("Disconnect", Some("Remove this PC and delete its token"), |ui| {
                if ui.button(RichText::new("Disconnect").color(RED)).clicked() {
                    self.address = link.address.display();
                    self.send(Action::Forget);
                }
            });
        });
    }

    fn devices_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        let others = m.other_devices();
        card(ui, |rows| {
            if others.is_empty() {
                rows.free(|ui| {
                    ui.label(
                        RichText::new(if m.devices.is_empty() {
                            "Connect to the hub to see devices."
                        } else {
                            "No other devices yet. Enter the same hub address on your phone."
                        })
                        .color(WEAK),
                    );
                });
            }
            for device in others {
                let kind = match device.platform.as_str() {
                    "android" => "Phone",
                    "windows" => "PC",
                    _ => "Mac",
                };
                let state = if device.online { "Connected" } else { "Offline" };
                rows.row(&device.label, Some(&format!("{kind} · {state}")), |ui| {
                    if ui
                        .button("Remove")
                        .on_hover_text("Remove this device and disconnect it immediately")
                        .clicked()
                    {
                        self.send(Action::Remove(device.id.clone()));
                    }
                    let color = if device.online { GREEN } else { Color32::GRAY };
                    ui.label(RichText::new("●").color(color));
                });
            }
        });
    }

    fn sharing_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        let mut features = m.prefs.features;
        card(ui, |rows| {
            rows.row("Share text", Some("Sync copied text across devices"), |ui| {
                toggle(ui, &mut features.text);
            });
            rows.row("Share images and files", Some("Sync copied images and files"), |ui| {
                toggle(ui, &mut features.files);
            });
            rows.row("Receive phone codes", Some("Copy verification codes and clear them after 60 seconds"), |ui| {
                toggle(ui, &mut features.otp);
            });
            rows.row("Notify me when items arrive", None, |ui| {
                toggle(ui, &mut features.notifications);
            });
        });
        if features != m.prefs.features {
            self.send(Action::SetFeatures(features));
        }
        footnote(ui, "Turning this off stops sending and receiving.");
        heading(ui, "Received files");
        card(ui, |rows| {
            rows.row("Save location", Some("Downloads\\LiteBridge"), |ui| {
                if ui.button("Open folder").clicked() {
                    self.send(Action::OpenDownloads);
                }
            });
        });
    }

    /// A shortcut chip: click to record a new one, click again to cancel.
    fn record_button(
        &mut self,
        ui: &mut egui::Ui,
        m: &Model,
        target: RecordTarget,
        current: String,
    ) {
        if m.recording == Some(target) {
            let waiting = egui::Button::new(RichText::new("Press a key…").italics()).selected(true);
            if ui.add(waiting).on_hover_text("Press Esc or click again to cancel").clicked() {
                self.send(Action::CancelRecord);
            }
        } else if ui
            .button(RichText::new(current).monospace())
            .on_hover_text("Click to change")
            .clicked()
        {
            self.send(Action::Record(target));
        }
    }

    fn control_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        let phones = m.phones();
        card(ui, |rows| {
            rows.row("Phone to control", None, |ui| {
                let selected = match &m.prefs.control_target {
                    Some(id) => phones
                        .iter()
                        .find(|p| &p.id == id)
                        .map(|p| p.label.clone())
                        .unwrap_or_else(|| id.clone()),
                    None => "Automatic (first connected)".into(),
                };
                egui::ComboBox::from_id_salt("target")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(m.prefs.control_target.is_none(), "Automatic (first connected)")
                            .clicked()
                        {
                            self.send(Action::SetPreferredTarget(None));
                        }
                        for phone in &phones {
                            let label = if phone.online {
                                phone.label.clone()
                            } else {
                                format!("{} (offline)", phone.label)
                            };
                            let chosen = m.prefs.control_target.as_ref() == Some(&phone.id);
                            if ui.selectable_label(chosen, label).clicked() {
                                self.send(Action::SetPreferredTarget(Some(phone.id.clone())));
                            }
                        }
                    });
            });
            rows.row("Switch control", Some("Switch between your PC and phone"), |ui| {
                self.record_button(ui, m, RecordTarget::Toggle, m.prefs.toggle_shortcut.display());
            });
            rows.row("Keyboard language", Some("Switch between Korean and English on your phone"), |ui| {
                self.record_button(ui, m, RecordTarget::Language, key_name(m.prefs.language_key));
            });
            rows.row(
                "Send mouse movement over UDP",
                Some("Use WebSocket if UDP is blocked"),
                |ui| {
                    let mut udp = m.prefs.udp_input;
                    if toggle(ui, &mut udp).changed() {
                        self.send(Action::SetUdp(udp));
                    }
                },
            );
        });
        if let Some(error) = m.hotkey_error.as_ref().or(m.shortcut_error.as_ref()) {
            problem(ui, error);
        }
        footnote(
            ui,
            "Ctrl, Alt and Shift work as usual. Windows acts as Meta. Use the Korean/English key or Win+Space to switch languages. Press both mouse buttons together to return to your PC.",
        );
        heading(ui, "Control now");
        card(ui, |rows| {
            let target = m.control_target();
            let title = match (&m.controlling, &target) {
                (Some(phone), _) => format!("Controlling {}", phone.label),
                (None, Some(phone)) => phone.label.clone(),
                (None, None) => "No phone connected".into(),
            };
            let latency = m.latency_summary();
            rows.row(&title, latency.as_deref(), |ui| {
                let (label, enabled) = match &m.controlling {
                    Some(_) => ("Stop control", true),
                    None => ("Start control", target.is_some()),
                };
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    self.send(Action::ToggleControl);
                }
            });
        });
        if let Some(error) = &m.control_error {
            problem(ui, error);
        }
    }

    fn shortcuts_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        card(ui, |rows| {
            for action in PhoneAction::ALL {
                rows.row(action.title(), None, |ui| {
                    let target = RecordTarget::Phone(action);
                    let bound = m.prefs.phone_shortcuts.get(&action);
                    if bound.is_some()
                        && m.recording != Some(target)
                        && ui.small_button("×").on_hover_text("Clear").clicked()
                    {
                        self.send(Action::Unbind(action));
                    }
                    let current = bound.map(|s| s.display()).unwrap_or_else(|| "None".into());
                    self.record_button(ui, m, target, current);
                });
            }
        });
        footnote(ui, "These shortcuts work only during phone control. The phone does not receive these keys.");
    }

    fn app_page(&mut self, ui: &mut egui::Ui, m: &Model) {
        card(ui, |rows| {
            rows.row(
                "Open at login",
                Some("Keep running in the system tray when the window closes"),
                |ui| {
                    let mut autostart = m.autostart;
                    if toggle(ui, &mut autostart).changed() {
                        self.send(Action::SetAutostart(autostart));
                    }
                },
            );
        });
        footnote(ui, "To exit, choose Quit LiteBridge from the tray menu.");
        heading(ui, "Updates");
        card(ui, |rows| {
            rows.row("Current version", None, |ui| {
                ui.label(AppVersion::current().to_string());
            });
            rows.row("Check automatically", Some("Check for updates every 12 hours"), |ui| {
                let mut auto = m.prefs.auto_update;
                if toggle(ui, &mut auto).changed() {
                    self.send(Action::SetAutoUpdate(auto));
                }
            });
            let status = (!m.update_status.is_empty()).then_some(m.update_status.as_str());
            rows.row("Check for updates", status, |ui| {
                if m.update.is_some() && ui.button("Release page").clicked() {
                    self.send(Action::OpenUpdatePage);
                }
                if ui.button("Check now").clicked() {
                    self.send(Action::CheckUpdate);
                }
            });
        });
        if let Some(summary) = m.update.as_ref().and_then(|u| u.summary.as_ref()) {
            footnote(ui, summary);
        }
    }
}
