//! 界面绘制：状态栏、标签栏、详情面板、终端区域与整体样式。

use crate::app::WrenApp;
use crate::backend::BackendCommand;
use crate::font::{FontSettings, TerminalFont};
use crate::format;
use crate::session::{SessionKind, SessionState};
use crate::stats::Snapshot;
use crate::theme::{ColorPalette, TerminalTheme};
use crate::view::TerminalView;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText,
    Sense, Stroke, Vec2, Widget,
};

// ---- 表面色：随主题变化 ----
//
// 这些颜色本来都是 `const`，导致切换终端主题后标签栏、状态栏、对话框
// 仍是固定的深蓝，与终端内容割裂。改成全局可变状态后，
// `apply_style_for` 一次性刷新，所有自绘部件同步跟随。
// 语义色（AMBER / RED / BLUE）是告警与链接用的，故意不跟随主题。
static SURFACE: std::sync::RwLock<UiColors> =
    std::sync::RwLock::new(UiColors::DEFAULT);

/// 当前界面配色快照。
pub fn ui_colors() -> UiColors {
    // 读锁中毒说明更新配色时另一个线程 panic 过；此时回退默认色，
    // 不能让整个界面因为取色而 panic。
    match SURFACE.read() {
        Ok(g) => *g,
        Err(_) => UiColors::DEFAULT,
    }
}

/// 刷新界面配色。仅由 `apply_style_for` 调用。
fn set_ui_colors(colors: UiColors) {
    if let Ok(mut g) = SURFACE.write() {
        *g = colors;
    }
}

pub fn bg_color() -> Color32 {
    ui_colors().bg
}
pub fn panel_color() -> Color32 {
    ui_colors().panel
}
pub fn card_color() -> Color32 {
    ui_colors().card
}
pub fn card_alt_color() -> Color32 {
    ui_colors().card_alt
}
pub fn card_hover_color() -> Color32 {
    ui_colors().card_hover
}
pub fn border_color() -> Color32 {
    ui_colors().border
}
pub fn text_color() -> Color32 {
    ui_colors().text
}
pub fn dim_color() -> Color32 {
    ui_colors().dim
}
pub fn accent_color() -> Color32 {
    ui_colors().accent
}
pub const BLUE: Color32 = Color32::from_rgb(90, 169, 255);
pub const AMBER: Color32 = Color32::from_rgb(255, 180, 84);
pub const RED: Color32 = Color32::from_rgb(255, 107, 107);
pub const GREEN: Color32 = Color32::from_rgb(61, 220, 151);
pub fn toast_bg_color() -> Color32 {
    // 提示条底色跟随卡片色，避免深色主题下出现一块突兀的亮蓝。
    shade(ui_colors().card, ui_colors().accent, 0.12)
}

pub fn apply_style(ctx: &egui::Context) {
    apply_style_for(ctx, "wren");
}

/// 按指定配色方案重算全部界面样式。
///
/// 切换主题时必须重跑一遍：否则 egui 自带控件（输入框、滑块、菜单、
/// 滚动条）仍是旧配色，与外层深蓝面板割裂。
pub fn apply_style_for(ctx: &egui::Context, theme_name: &str) {
    let ui = ui_colors_for(theme_name);
    // 先写入全局，后面的自绘部件（标签栏、状态栏、对话框）都从这里取色。
    set_ui_colors(ui);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = ui.panel;
    visuals.window_fill = ui.card;
    visuals.extreme_bg_color = ui.bg;
    visuals.faint_bg_color = ui.card_alt;
    visuals.hyperlink_color = BLUE;
    visuals.selection.bg_fill =
        Color32::from_rgba_unmultiplied(ui.accent.r(), ui.accent.g(), ui.accent.b(), 70);
    visuals.selection.stroke = Stroke::new(1.0_f32, ui.accent);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };

    // ---- 以下是此前遗漏、会回落到 egui 亮色默认值导致深色下突兀的字段 ----
    visuals.code_bg_color = shade(ui.bg, Color32::BLACK, 0.25);
    visuals.window_stroke = Stroke::new(1.0_f32, ui.border);
    visuals.warn_fg_color = AMBER;
    visuals.error_fg_color = RED;
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    // 滑块已填充部分跟随强调色，否则深色下几乎看不出进度。
    visuals.slider_trailing_fill = true;
    // 文本光标用强调色，便于在深色输入框里定位。
    visuals.text_cursor.stroke = Stroke::new(2.0_f32, ui.accent);
    visuals.striped = false;
    visuals.button_frame = true;
    visuals.collapsing_header_frame = false;

    let w = &mut visuals.widgets;
    w.noninteractive.bg_fill = ui.panel;
    w.noninteractive.weak_bg_fill = ui.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, ui.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, ui.text);
    w.inactive.bg_fill = ui.card;
    w.inactive.weak_bg_fill = ui.card;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, ui.border);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, ui.text);
    w.hovered.bg_fill = ui.card_hover;
    w.hovered.weak_bg_fill = ui.card_hover;
    // 悬停描边：从强调色轻度混入边框，避免又是写死的蓝色。
    w.hovered.bg_stroke = Stroke::new(1.0_f32, shade(ui.border, ui.accent, 0.45));
    w.hovered.fg_stroke = Stroke::new(1.0_f32, ui.text);
    w.active.bg_fill = ui.card_hover;
    w.active.weak_bg_fill = ui.card_hover;
    w.active.bg_stroke = Stroke::new(1.0_f32, ui.accent);
    w.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(12);
    style.spacing.interact_size.y = 22.0;
    // 滚动条：使用常驻（非浮动）的宽滚动条，避免在深色背景里看不清。
    style.spacing.scroll.floating = false;
    style.spacing.scroll.bar_width = 10.0;
    style.spacing.scroll.floating_width = 10.0;
    style.spacing.scroll.bar_inner_margin = 3.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.handle_min_length = 30.0;
    style.spacing.scroll.foreground_color = true;
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(13.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(13.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        FontId::new(11.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        FontId::new(18.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        FontId::new(13.0, egui::FontFamily::Monospace),
    );
    ctx.set_style(style);
}

/// 内置配色方案名列表，供设置面板展示。
pub const THEME_NAMES: [&str; 4] = ["wren", "default", "solarized-dark", "gruvbox-dark"];

/// 由终端配色派生出的界面层次色。
///
/// 界面原本写死一套深蓝色，切换终端主题后对话框、标签栏、输入框仍是深蓝，
/// 与终端内容明显割裂。这里按终端背景色的色相/明度推出同族色阶，
/// 让 `.wren` 之外的 solarized / gruvbox 也能自洽。
#[derive(Debug, Clone, Copy)]
pub struct UiColors {
    /// 最外层背景（窗口底色）。
    pub bg: Color32,
    /// 面板/状态栏底色。
    pub panel: Color32,
    /// 卡片、输入框底色。
    pub card: Color32,
    /// 次级卡片底色。
    pub card_alt: Color32,
    /// 悬停态。
    pub card_hover: Color32,
    /// 边框与分隔线。
    pub border: Color32,
    /// 正文文本。
    pub text: Color32,
    /// 次要文本。
    pub dim: Color32,
    /// 强调色（跟随终端的 green / bright_green）。
    pub accent: Color32,
}

impl UiColors {
    /// 默认深蓝配色，与 `wren` 主题配套，也作为派生失败时的兜底。
    pub const DEFAULT: Self = Self {
        bg: Color32::from_rgb(8, 12, 20),
        panel: Color32::from_rgb(10, 16, 26),
        card: Color32::from_rgb(17, 26, 41),
        card_alt: Color32::from_rgb(14, 22, 36),
        card_hover: Color32::from_rgb(22, 34, 52),
        border: Color32::from_rgb(30, 45, 68),
        text: Color32::from_rgb(214, 226, 240),
        dim: Color32::from_rgb(126, 143, 166),
        accent: Color32::from_rgb(61, 220, 151),
    };
}

/// 在 `base` 上按比例向黑/白混合，用来生成同色系的层次。
fn shade(base: Color32, toward: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(
        mix(base.r(), toward.r()),
        mix(base.g(), toward.g()),
        mix(base.b(), toward.b()),
    )
}

fn parse_hex(hex: &str) -> Option<Color32> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

/// 从终端主题推导界面色阶。
///
/// - 背景：终端背景压暗一点，作为窗口最底层
/// - 面板/卡片：背景逐级提亮，形成层次
/// - 边框：在卡片色基础上再提亮一档
/// - 文本：终端前景；次要文本：前景向背景方向压暗
/// - 强调色：终端 green，如果太暗（如 gruvbox）就取 bright_green
pub fn ui_colors_for(name: &str) -> UiColors {
    let theme = terminal_theme_named(name);
    let p = &theme.palette;
    let Some(bg) = parse_hex(&p.background) else {
        return UiColors::DEFAULT;
    };
    let Some(fg) = parse_hex(&p.foreground) else {
        return UiColors::DEFAULT;
    };

    let black = Color32::BLACK;
    let white = Color32::WHITE;

    // 背景压暗 35% 作为窗口底，再逐级提亮。
    let base = shade(bg, black, 0.35);
    let panel = shade(bg, black, 0.18);
    let card = shade(bg, white, 0.07);
    let card_alt = shade(bg, white, 0.03);
    let card_hover = shade(bg, white, 0.13);
    let border = shade(bg, white, 0.20);

    // 强调色：优先 green，太暗就退到 bright_green。
    let accent = parse_hex(&p.green)
        .map(|g| {
            let lum = 0.2126 * g.r() as f32 + 0.7152 * g.g() as f32 + 0.0722 * g.b() as f32;
            if lum < 90.0 {
                parse_hex(&p.bright_green).unwrap_or(g)
            } else {
                g
            }
        })
        .unwrap_or(UiColors::DEFAULT.accent);

    UiColors {
        bg: base,
        panel,
        card,
        card_alt,
        card_hover,
        border,
        text: fg,
        // 次要文本：前景向背景压 45%，保证在深色面板上仍有足够对比度。
        dim: shade(fg, bg, 0.45),
        accent,
    }
}

/// 快捷键速查表，展示在设置面板底部。
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+Shift+T", "新建本地终端"),
    ("Ctrl+Shift+N", "打开连接管理"),
    ("Ctrl+Shift+W / Ctrl+W", "关闭当前标签"),
    ("Ctrl+Tab / Ctrl+Shift+Tab", "切换标签"),
    ("Alt+1…9", "跳到第 N 个标签"),
    ("Ctrl+F", "在终端中查找"),
    ("Ctrl+Shift+E", "左右分屏 / 取消分屏"),
    ("Ctrl+Shift+O", "在左右栏之间切换焦点"),
    ("F2", "重命名当前标签"),
    ("Ctrl+,", "打开设置"),
    ("Ctrl+= / Ctrl+- / Ctrl+0", "放大 / 缩小 / 复位字号"),
    ("Ctrl+Shift+C / Ctrl+Shift+V", "复制 / 粘贴（也可用右键菜单）"),
    ("F12", "展开或收起系统详情"),
];

pub fn terminal_theme() -> TerminalTheme {
    terminal_theme_named("wren")
}

/// 按名称构造终端配色。未知名称回退到 `wren`，不会让界面变成看不清的样子。
pub fn terminal_theme_named(name: &str) -> TerminalTheme {
    match name.trim().to_ascii_lowercase().as_str() {
        "default" => {
            // 上游 alacritty 默认配色。
            TerminalTheme::new(Box::new(ColorPalette::default()))
        },
        "solarized-dark" => {
            let mut p = ColorPalette::default();
            p.foreground = "#839496".into();
            p.background = "#002b36".into();
            p.black = "#073642".into();
            p.red = "#dc322f".into();
            p.green = "#859900".into();
            p.yellow = "#b58900".into();
            p.blue = "#268bd2".into();
            p.magenta = "#d33682".into();
            p.cyan = "#2aa198".into();
            p.white = "#eee8d5".into();
            p.bright_black = "#002b36".into();
            p.bright_red = "#cb4b16".into();
            p.bright_green = "#586e75".into();
            p.bright_yellow = "#657b83".into();
            p.bright_blue = "#839496".into();
            p.bright_magenta = "#6c71c4".into();
            p.bright_cyan = "#93a1a1".into();
            p.bright_white = "#fdf6e3".into();
            p.bright_foreground = Some("#fdf6e3".into());
            p.dim_foreground = "#657b83".into();
            TerminalTheme::new(Box::new(p))
        },
        "gruvbox-dark" => {
            let mut p = ColorPalette::default();
            p.foreground = "#ebdbb2".into();
            p.background = "#282828".into();
            p.black = "#282828".into();
            p.red = "#cc241d".into();
            p.green = "#98971a".into();
            p.yellow = "#d79921".into();
            p.blue = "#458588".into();
            p.magenta = "#b16286".into();
            p.cyan = "#689d6a".into();
            p.white = "#a89984".into();
            p.bright_black = "#928374".into();
            p.bright_red = "#fb4934".into();
            p.bright_green = "#b8bb26".into();
            p.bright_yellow = "#fabd2f".into();
            p.bright_blue = "#83a598".into();
            p.bright_magenta = "#d3869b".into();
            p.bright_cyan = "#8ec07c".into();
            p.bright_white = "#ebdbb2".into();
            p.bright_foreground = Some("#fbf1c7".into());
            p.dim_foreground = "#7c6f64".into();
            TerminalTheme::new(Box::new(p))
        },
        _ => {
            // 与界面深蓝底色配套的默认方案。
            let mut p = ColorPalette::default();
            p.foreground = "#d6e2f0".into();
            p.background = "#0a101a".into();
            p.black = "#0a101a".into();
            p.red = "#ff6b72".into();
            p.green = "#41d69a".into();
            p.yellow = "#f2c46d".into();
            p.blue = "#6cb6ff".into();
            p.magenta = "#c792ea".into();
            p.cyan = "#5fd7d7".into();
            p.white = "#cdd9e5".into();
            p.bright_black = "#5b6b80".into();
            p.bright_red = "#ff8a90".into();
            p.bright_green = "#6ff0b8".into();
            p.bright_yellow = "#ffe08a".into();
            p.bright_blue = "#9ad1ff".into();
            p.bright_magenta = "#e0aaff".into();
            p.bright_cyan = "#8af0ea".into();
            p.bright_white = "#f4f8fc".into();
            p.bright_foreground = Some("#f4f8fc".into());
            p.dim_foreground = "#78889c".into();
            TerminalTheme::new(Box::new(p))
        },
    }
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            30,
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).color(color).strong());
        });
}

fn usage_color(pct: f32) -> Color32 {
    if pct >= 90.0 {
        RED
    } else if pct >= 70.0 {
        AMBER
    } else {
        GREEN
    }
}

/// 一个带迷你进度条的指标胶囊。
fn metric(
    ui: &mut egui::Ui,
    label: &str,
    value: impl Into<String>,
    frac: Option<f32>,
    color: Color32,
) -> egui::Response {
    egui::Frame::NONE
        .fill(card_color())
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(9, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(RichText::new(label).size(10.3).color(dim_color()));
                ui.label(RichText::new(value.into()).size(12.0).color(color).strong());
            });
            if let Some(f) = frac {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(86.0, 3.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(2), Color32::from_rgb(34, 48, 68));
                let width = rect.width() * f.clamp(0.0, 1.0);
                if width > 0.0 {
                    p.rect_filled(
                        Rect::from_min_size(rect.min, Vec2::new(width, rect.height())),
                        CornerRadius::same(2),
                        color,
                    );
                }
            }
        })
        .response
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.2, color);
}

/// 顶部状态栏用的紧凑图标按钮。
///
/// 状态栏横向空间宝贵，文字按钮（「详情」「置顶」）会把第一行挤得很杂，
/// 因此统一用单字符图标 + 悬停提示。选中态用高亮色区分。
fn icon_button(ui: &mut egui::Ui, glyph: &str, color: Color32, tip: &str) -> bool {
    ui.add(
        egui::Button::new(RichText::new(glyph).size(13.0).color(color))
            .frame(false)
            .min_size(Vec2::splat(18.0)),
    )
    .on_hover_text(tip)
    .clicked()
}

pub fn status_bar(app: &mut WrenApp, ctx: &egui::Context) {
    let Some(idx) = app.active_index() else {
        return;
    };
    let session = &app.sessions[idx];
    let snap = session.stats.as_ref().map(|s| s.latest()).unwrap_or_default();
    let has_stats = session.stats.is_some();
    let is_remote = session.kind.is_remote();
    let badge_text = session.kind.badge();
    let target = session.kind.target();
    let is_local = matches!(session.kind, SessionKind::Local);
    let host = if !snap.host.trim().is_empty() {
        snap.host.clone()
    } else if is_local {
        std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into())
    } else {
        target.clone()
    };
    let os = if snap.os.trim().is_empty() {
        "正在采集状态…".to_string()
    } else {
        snap.os.clone()
    };
    let details_open = app.details_open;
    let screen_w = ctx.screen_rect().width();
    let wide = screen_w >= 1080.0;
    let error = snap.error.clone();
    let connected = snap.connected;

    let dot = if !has_stats {
        Color32::from_rgb(90, 100, 116)
    } else if error.is_some() {
        RED
    } else if connected {
        GREEN
    } else {
        AMBER
    };
    let state_text = if !has_stats {
        "状态轮询关闭"
    } else if error.is_some() {
        "状态离线"
    } else if snap.updated.is_none() {
        "正在连接"
    } else {
        "实时"
    };

    let mut toggle_details = false;
    let mut open_connect = false;
    let mut toggle_top = false;
    let always_on_top = app.cfg.always_on_top;

    egui::TopBottomPanel::top("wren-status")
        .frame(
            egui::Frame::NONE
                .fill(panel_color())
                .inner_margin(Margin::symmetric(10, 6))
                .stroke(Stroke::new(1.0_f32, border_color())),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // 第一行只保留「这是什么会话」的最小信息，把版面让给下面的电脑状态指标。
                badge(ui, badge_text, if is_remote { BLUE } else { accent_color() });
                status_dot(ui, dot);
                ui.label(
                    RichText::new(format::shorten(&host, 30))
                        .size(12.5)
                        .color(text_color())
                        .strong(),
                )
                .on_hover_text(format!(
                    "{} · {}\nWren v{} · 本地 / WSL / SSH",
                    target,
                    snap.os,
                    env!("CARGO_PKG_VERSION")
                ));
                if wide {
                    ui.label(
                        RichText::new(format::shorten(&os, 34))
                            .size(10.8)
                            .color(dim_color()),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // 图标按钮：文字标签会让这一行显得杂乱，改用符号 + tooltip。
                    if icon_button(ui, "＋", accent_color(), "新建本地 / WSL / SSH 连接  (Ctrl+Shift+N)") {
                        open_connect = true;
                    }
                    if icon_button(
                        ui,
                        "◫",
                        if details_open { accent_color() } else { dim_color() },
                        "展开/收起系统详情  (F12)",
                    ) {
                        toggle_details = true;
                    }
                    if icon_button(ui, if always_on_top { "◉" } else { "○" }, if always_on_top { accent_color() } else { dim_color() }, "窗口保持在最前") {
                        toggle_top = true;
                    }
                    ui.label(RichText::new(format::clock()).size(11.5).color(dim_color()));
                    // 只在异常/离线时才占用版面提示，正常时不打扰。
                    if error.is_some() || !has_stats {
                        ui.label(
                            RichText::new(state_text).size(10.3).color(dot),
                        );
                    }
                });
            });

            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if !has_stats {
                    metric(ui, "状态", "未启用远端轮询", None, AMBER)
                        .on_hover_text("在 SSH 配置中开启“轮询远端系统状态”");
                } else if let Some(err) = &error {
                    metric(ui, "状态", "离线", None, RED)
                        .on_hover_text(format!("{err}\n\nSSH 状态轮询需要免密登录（密钥或 ssh-agent）。"));
                }

                if snap.updated.is_some() {
                    let cpu = snap.cpu_usage.clamp(0.0, 100.0);
                    metric(ui, "CPU", format::pct(cpu), Some(cpu / 100.0), usage_color(cpu))
                        .on_hover_text(format!(
                            "{} · {} 核",
                            if snap.cpu_model.is_empty() {
                                "CPU"
                            } else {
                                &snap.cpu_model
                            },
                            snap.cores.len()
                        ));
                    let mem = snap.mem_pct();
                    metric(
                        ui,
                        "内存",
                        format!(
                            "{} / {}",
                            format::bytes(snap.mem_used),
                            format::bytes(snap.mem_total)
                        ),
                        Some(mem / 100.0),
                        usage_color(mem),
                    )
                    .on_hover_text(format!("可用 {}", format::bytes(snap.mem_available)));
                    let disk = snap.disk_pct();
                    metric(
                        ui,
                        "磁盘",
                        format!(
                            "{} / {}",
                            format::bytes(snap.disk_used),
                            format::bytes(snap.disk_total)
                        ),
                        Some(disk / 100.0),
                        usage_color(disk),
                    )
                    .on_hover_text("系统盘 / 根分区");
                    metric(
                        ui,
                        "网络",
                        format!(
                            "↓ {}  ↑ {}",
                            format::rate(snap.net_rx_rate),
                            format::rate(snap.net_tx_rate)
                        ),
                        None,
                        BLUE,
                    );
                    if wide {
                        metric(
                            ui,
                            "负载",
                            snap.load
                                .map(|l| format!("{:.2} {:.2} {:.2}", l[0], l[1], l[2]))
                                .unwrap_or_else(|| "—".into()),
                            None,
                            text_color(),
                        );
                        metric(
                            ui,
                            "运行",
                            if snap.uptime > 0 {
                                format::duration(snap.uptime)
                            } else {
                                "—".into()
                            },
                            None,
                            text_color(),
                        );
                        if is_remote && has_stats {
                            metric(ui, "时延", format::latency(snap.latency), None, text_color());
                        }
                        if snap.processes > 0 {
                            metric(ui, "进程", snap.processes.to_string(), None, text_color());
                        }
                    }
                } else if is_local {
                    ui.label(
                        RichText::new("正在读取系统状态…")
                            .size(11.5)
                            .color(dim_color()),
                    );
                } else if has_stats {
                    metric(ui, "状态", "正在连接…", None, AMBER);
                }
            });
        });

    if toggle_details {
        app.details_open = !app.details_open;
        app.cfg.details_open = app.details_open;
        app.cfg.save();
    }
    if toggle_top {
        app.set_always_on_top(!always_on_top, ctx);
    }
    if open_connect {
        app.open_connect();
    }
}

pub fn tab_bar(app: &mut WrenApp, ctx: &egui::Context) {
    let mut select: Option<usize> = None;
    let mut close: Option<usize> = None;
    let mut new_kind: Option<SessionKind> = None;
    let mut open_connect = false;
    let mut new_ssh_form = false;
    // 右键菜单产生的动作。
    let mut rename_at: Option<usize> = None;
    let mut duplicate: Option<usize> = None;
    let mut move_from_to: Option<(usize, usize)> = None;
    let mut split_at: Option<usize> = None;
    let mut unsplit = false;
    let mut wsl_redetect = false;

    egui::TopBottomPanel::top("wren-tabs")
        .frame(
            egui::Frame::NONE
                .fill(bg_color())
                .inner_margin(Margin::symmetric(8, 3))
                .stroke(Stroke::new(1.0_f32, border_color())),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("wren-tab-scroll")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let count = app.sessions.len();
                            for i in 0..count {
                                let active = i == app.active;
                                let state = app.sessions[i].state;
                                let raw_title = app.sessions[i].title();
                                let hover_target = app.sessions[i].kind.target();
                                let term_title = app.sessions[i].term_title().map(str::to_string);
                                let (dot, title) = match state {
                                    SessionState::Running => (
                                        if active { accent_color() } else { dim_color() },
                                        raw_title,
                                    ),
                                    SessionState::Exited(_) => (RED, raw_title),
                                    SessionState::Failed => (RED, raw_title),
                                };
                                let short = format::shorten(&title, 28);
                                let renaming_this = app.renaming == Some(i);
                                // 正在右栏分屏的标签在标题前加一个标记，避免看不出哪一个被分出去了。
                                let split_this = app.is_split_target(i);
                                let tab_label = if split_this {
                                    format!("◫ {short}")
                                } else {
                                    short.clone()
                                };

                                let mut label_resp: Option<egui::Response> = None;
                                let frame_resp = egui::Frame::NONE
                                    .fill(if active { card_hover_color() } else { Color32::TRANSPARENT })
                                    .corner_radius(CornerRadius::same(6))
                                    .stroke(if active {
                                        Stroke::new(1.0_f32, border_color())
                                    } else {
                                        Stroke::NONE
                                    })
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let (rect, _) = ui.allocate_exact_size(
                                                Vec2::splat(7.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                rect.center(),
                                                3.0,
                                                dot,
                                            );

                                            if renaming_this {
                                                // 重命名：回车提交，Esc 取消，失焦也提交。
                                                let edit = ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut app.rename_buffer,
                                                    )
                                                    .desired_width(120.0)
                                                    .font(egui::TextStyle::Small),
                                                );
                                                if app.rename_focus_pending {
                                                    // 只抢一次焦点；每帧抢会让标签按钮点不动。
                                                    edit.request_focus();
                                                    app.rename_focus_pending = false;
                                                } else if !edit.has_focus() {
                                                    // 焦点被别处拿走（点了终端/别的标签）就当作放弃编辑。
                                                    app.cancel_rename();
                                                }
                                                if ui.input(|inp| {
                                                    inp.key_pressed(egui::Key::Enter)
                                                }) {
                                                    app.commit_rename();
                                                } else if ui.input(|inp| {
                                                    inp.key_pressed(egui::Key::Escape)
                                                }) {
                                                    app.cancel_rename();
                                                }
                                            } else {
                                                let label = ui.add(
                                                    egui::Button::new(
                                                        RichText::new(tab_label)
                                                            .size(12.0)
                                                            .color(if active { text_color() } else { dim_color() }),
                                                    )
                                                    .frame(false),
                                                );
                                                if label.clicked() {
                                                    select = Some(i);
                                                }
                                                if label.double_clicked() {
                                                    // 双击标签直接进入重命名，比「重连」更常用。
                                                    rename_at = Some(i);
                                                }
                                                // 右键菜单必须挂在这个文字按钮上，不能挂外框。
                                                // `context_menu()` 内部会对传入的 response
                                                // 执行 `interact(Sense::click())`，把覆盖整块
                                                // 标签的外框注册成可点击控件；它和这里的按钮
                                                // 矩形完全重叠、又后注册，命中测试会优先取它，
                                                // 结果标签点不动、× 也点不动。
                                                label_resp = Some(label);
                                                let close_btn = ui.add(
                                                    egui::Button::new(
                                                        RichText::new("×").size(12.0).color(dim_color()),
                                                    )
                                                    .frame(false),
                                                );
                                                if close_btn.clicked() {
                                                    close = Some(i);
                                                }
                                            }
                                        });
                                    });

                                if !renaming_this {
                                    // 菜单挂在文字按钮上（见上文 label_resp 处的说明）。
                                    // 拿不到 label_resp 只可能出现在重命名分支，那里已被
                                    // renaming_this 排除，这里用 if let 兜底而不用 unwrap。
                                    if let Some(label_resp) = label_resp {
                                        label_resp.context_menu(|ui| {
                                            if ui.button("重命名 (F2)").clicked() {
                                                rename_at = Some(i);
                                                ui.close_menu();
                                            }
                                            if ui.button("复制为新标签").clicked() {
                                                duplicate = Some(i);
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if app.is_split_target(i) {
                                                if ui.button("取消分屏").clicked() {
                                                    unsplit = true;
                                                    ui.close_menu();
                                                }
                                            } else if ui
                                                .add_enabled(
                                                    count > 1,
                                                    egui::Button::new("在右侧分屏"),
                                                )
                                                .clicked()
                                            {
                                                split_at = Some(i);
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui
                                                .add_enabled(i > 0, egui::Button::new("左移"))
                                                .clicked()
                                            {
                                                move_from_to = Some((i, i - 1));
                                                ui.close_menu();
                                            }
                                            if ui
                                                .add_enabled(
                                                    i + 1 < count,
                                                    egui::Button::new("右移"),
                                                )
                                                .clicked()
                                            {
                                                move_from_to = Some((i, i + 1));
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button("关闭标签").clicked() {
                                                close = Some(i);
                                                ui.close_menu();
                                            }
                                            if ui.button("关闭其它标签").clicked() {
                                                close = Some(usize::MAX - i);
                                                ui.close_menu();
                                            }
                                        });
                                    }
                                }

                                frame_resp.response.on_hover_text(match term_title {
                                    Some(t) => format!("{hover_target}\n终端标题：{t}"),
                                    None => hover_target,
                                });
                                ui.add_space(2.0);
                            }

                            ui.menu_button(RichText::new("＋").size(15.0).color(accent_color()), |ui| {
                                if ui.button("新建本地终端").clicked() {
                                    new_kind = Some(SessionKind::Local);
                                    ui.close_menu();
                                }
                                ui.separator();
                                ui.menu_button("WSL 发行版", |ui| {
                                    use crate::connect::WslState;
                                    match &app.wsl_state {
                                        WslState::Loading => {
                                            ui.label(
                                                RichText::new("正在检测 WSL 发行版…")
                                                    .color(dim_color()),
                                            );
                                        }
                                        WslState::Error(err) => {
                                            ui.label(
                                                RichText::new(err.title()).color(RED),
                                            );
                                            // 正文给出具体原因（哪个程序、为什么
                                            // 启动不了）和下一步该查什么。
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(err.message())
                                                        .size(10.3)
                                                        .color(dim_color()),
                                                )
                                                .wrap(),
                                            );
                                            if ui.button("重新检测").clicked() {
                                                wsl_redetect = true;
                                                ui.close_menu();
                                            }
                                        }
                                        _ => {
                                            if app.wsl_distros.is_empty() {
                                                ui.label(
                                                    RichText::new(
                                                        "没有检测到已安装的 WSL 发行版",
                                                    )
                                                    .color(dim_color()),
                                                );
                                                ui.label(
                                                    RichText::new(
                                                        "可在终端执行 wsl --install 安装",
                                                    )
                                                    .size(10.3)
                                                    .color(dim_color()),
                                                );
                                                if ui.button("重新检测").clicked() {
                                                    wsl_redetect = true;
                                                    ui.close_menu();
                                                }
                                            } else {
                                                for d in &app.wsl_distros {
                                                    let label = if d.is_default {
                                                        format!("WSL · {}（默认）", d.name)
                                                    } else {
                                                        format!("WSL · {}", d.name)
                                                    };
                                                    if ui.button(label).clicked() {
                                                        new_kind = Some(SessionKind::Wsl {
                                                            distro: Some(d.name.clone()),
                                                        });
                                                        ui.close_menu();
                                                    }
                                                }
                                                ui.separator();
                                                if ui.button("重新检测").clicked() {
                                                    wsl_redetect = true;
                                                    ui.close_menu();
                                                }
                                            }
                                        }
                                    }
                                });
                                ui.menu_button("SSH 服务器", |ui| {
                                    if app.cfg.ssh_profiles.is_empty() {
                                        ui.label(RichText::new("还没有保存的服务器").color(dim_color()));
                                    } else {
                                        for p in &app.cfg.ssh_profiles {
                                            if ui.button(p.display_name()).clicked() {
                                                new_kind =
                                                    Some(SessionKind::Ssh { profile: p.clone() });
                                                ui.close_menu();
                                            }
                                        }
                                        ui.separator();
                                    }
                                    if ui.button("新建 SSH 连接…").clicked() {
                                        new_ssh_form = true;
                                        ui.close_menu();
                                    }
                                });
                                ui.separator();
                                if ui.button("连接管理…").clicked() {
                                    open_connect = true;
                                    ui.close_menu();
                                }
                            });
                        });
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("连接").size(11.5).color(accent_color()),
                            )
                            .frame(false),
                        )
                        .on_hover_text("打开连接管理器 (Ctrl+Shift+N)")
                        .clicked()
                    {
                        open_connect = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("⌕").size(13.0).color(dim_color()),
                            )
                            .frame(false),
                        )
                        .on_hover_text("在终端中查找 (Ctrl+F)")
                        .clicked()
                    {
                        app.find_open = !app.find_open;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("⚙").size(13.0).color(dim_color()),
                            )
                            .frame(false),
                        )
                        .on_hover_text("设置 (Ctrl+,)")
                        .clicked()
                    {
                        app.settings_open = true;
                    }
                });
            });
        });

    if let Some(i) = select {
        app.select_tab(i);
    }
    if let Some(i) = close {
        // 高位标记表示「关闭其它标签」：usize::MAX - i 会落在极大值，
        // 用这个约定避免再引入一个额外的局部枚举。
        if i > app.sessions.len() {
            let keep = usize::MAX - i;
            app.close_other_sessions(keep);
        } else {
            app.close_session(i);
        }
    }
    if let Some(i) = rename_at {
        // 走 select_tab 统一处理分屏/焦点，不要裸赋值 active。
        app.select_tab(i);
        app.begin_rename_at(Some(i));
    }
    if let Some(i) = duplicate {
        if let Some(kind) = app.sessions.get(i).map(|s| s.kind.clone()) {
            app.open_session(kind);
        }
    }
    if let Some((from, to)) = move_from_to {
        app.move_session(from, to);
    }
    if let Some(i) = split_at {
        app.open_split(Some(i));
    }
    if unsplit {
        app.close_split();
    }
    if wsl_redetect {
        app.start_wsl_detection();
    }
    if let Some(kind) = new_kind {
        app.open_session(kind);
    }
    if new_ssh_form {
        app.connect_open = true;
        app.connect_tab = crate::connect::ConnectTab::Ssh;
        app.start_wsl_detection();
        app.begin_new_ssh();
        app.focus_terminal = false;
    } else if open_connect {
        app.open_connect();
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(title)
            .size(10.8)
            .color(dim_color())
            .strong(),
    );
    ui.add_space(2.0);
}

fn kv(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(label).size(11.3).color(dim_color()));
        ui.label(RichText::new(value.into()).size(11.8).color(text_color()));
    });
}

fn usage_bar(ui: &mut egui::Ui, frac: f32, color: Color32, text: &str, height: f32) {
    let width = ui.available_width().max(120.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(30, 43, 61));
    let w = rect.width() * frac.clamp(0.0, 1.0);
    if w > 0.0 {
        p.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(w, rect.height())),
            CornerRadius::same(4),
            color,
        );
    }
    p.text(
        rect.left_center() + Vec2::new(8.0, 0.0),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(10.8),
        Color32::from_rgb(240, 246, 252),
    );
}

fn core_bars(ui: &mut egui::Ui, snap: &Snapshot) {
    if snap.cores.len() <= 1 {
        return;
    }
    ui.add_space(4.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        ui.horizontal_wrapped(|ui| {
            for (i, core) in snap.cores.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(13.0, 26.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(2), Color32::from_rgb(28, 40, 57));
                let h = rect.height() * (core.usage / 100.0).clamp(0.0, 1.0);
                if h > 0.5 {
                    p.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(rect.left(), rect.bottom() - h),
                            rect.right_bottom(),
                        ),
                        CornerRadius::same(2),
                        usage_color(core.usage),
                    );
                }
                resp.on_hover_text(format!("核心 {}: {}", i, format::pct(core.usage)));
            }
        });
    });
}

pub fn details_panel(app: &mut WrenApp, ctx: &egui::Context) {
    let Some(idx) = app.active_index() else {
        return;
    };
    let session = &app.sessions[idx];
    let snap = session.stats.as_ref().map(|s| s.latest()).unwrap_or_default();
    let has_stats = session.stats.is_some();
    let kind = session.kind.clone();
    let mut open = app.details_open;

    egui::SidePanel::right("wren-details")
        .frame(
            egui::Frame::NONE
                .fill(panel_color())
                .inner_margin(Margin::symmetric(12, 8))
                .stroke(Stroke::new(1.0_f32, border_color())),
        )
        .resizable(true)
        .default_width(342.0)
        .min_width(300.0)
        .max_width(480.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                status_dot(
                    ui,
                    if snap.error.is_some() {
                        RED
                    } else if snap.connected {
                        GREEN
                    } else {
                        AMBER
                    },
                );
                ui.label(RichText::new("系统详情").size(14.0).color(text_color()).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("×").size(15.0).color(dim_color()))
                                .frame(false),
                        )
                        .clicked()
                    {
                        open = false;
                    }
                });
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                badge(ui, kind.badge(), if kind.is_remote() { BLUE } else { accent_color() });
                ui.label(
                    RichText::new(format::shorten(&kind.target(), 40))
                        .size(11.0)
                        .color(dim_color()),
                );
            });

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !has_stats {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("该会话未启用远端状态轮询")
                                .size(13.0)
                                .color(AMBER),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "在 SSH 连接设置中开启轮询后，即可在这里查看远端系统的详细信息。",
                            )
                            .size(11.5)
                            .color(dim_color()),
                        );
                        return;
                    }

                    if let Some(err) = &snap.error {
                        ui.add_space(8.0);
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(42, 24, 28))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("状态读取失败")
                                        .size(11.5)
                                        .color(RED)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(err)
                                        .size(10.8)
                                        .color(Color32::from_rgb(214, 176, 176)),
                                );
                                if kind.is_remote() {
                                    ui.add_space(3.0);
                                    ui.label(
                                        RichText::new(
                                            "提示：SSH 状态轮询使用独立的免密连接，请配置密钥或 ssh-agent。",
                                        )
                                        .size(10.3)
                                        .color(dim_color()),
                                    );
                                }
                            });
                    }

                    section(ui, "连接");
                    kv(ui, "类型", kind.badge());
                    kv(ui, "目标", kind.target());
                    kv(
                        ui,
                        "状态",
                        if snap.error.is_some() {
                            "状态离线".to_string()
                        } else if snap.connected {
                            "已连接".to_string()
                        } else {
                            "正在连接".to_string()
                        },
                    );
                    if kind.is_remote() {
                        kv(ui, "时延", format::latency(snap.latency));
                        kv(ui, "数据更新", format::age(snap.updated));
                        if let Some(t) = snap.remote_time() {
                            kv(ui, "远端时间", t);
                        }
                        if let Some(offset) = snap.clock_offset {
                            kv(ui, "时钟偏差", format!("{offset:+} 秒"));
                        }
                    }
                    kv(ui, "本地时间", format::datetime());
                    if let Some(t) = session.term_title() {
                        kv(ui, "终端标题", t);
                    }

                    section(ui, "系统");
                    kv(ui, "主机名", if snap.host.is_empty() { "—" } else { &snap.host });
                    kv(ui, "操作系统", if snap.os.is_empty() { "—" } else { &snap.os });
                    kv(ui, "内核", if snap.kernel.is_empty() { "—" } else { &snap.kernel });
                    kv(ui, "架构", if snap.arch.is_empty() { "—" } else { &snap.arch });
                    if snap.uptime > 0 {
                        kv(ui, "运行时长", format::duration(snap.uptime));
                        kv(ui, "启动时间", &snap.boot_time);
                    }
                    if snap.processes > 0 {
                        kv(ui, "进程数", snap.processes.to_string());
                    }
                    if let Some(load) = snap.load {
                        kv(
                            ui,
                            "负载",
                            format!("{:.2} / {:.2} / {:.2}", load[0], load[1], load[2]),
                        );
                    }

                    section(ui, "CPU");
                    if !snap.cpu_model.is_empty() {
                        kv(ui, "型号", &snap.cpu_model);
                    }
                    let cpu = snap.cpu_usage.clamp(0.0, 100.0);
                    usage_bar(
                        ui,
                        cpu / 100.0,
                        usage_color(cpu),
                        &format!("{} · {} 核", format::pct(cpu), snap.cores.len()),
                        18.0,
                    );
                    core_bars(ui, &snap);

                    section(ui, "内存");
                    let mem = snap.mem_pct();
                    usage_bar(
                        ui,
                        mem / 100.0,
                        usage_color(mem),
                        &format!(
                            "{} / {} · {}",
                            format::bytes(snap.mem_used),
                            format::bytes(snap.mem_total),
                            format::pct(mem)
                        ),
                        18.0,
                    );
                    kv(ui, "可用", format::bytes(snap.mem_available));
                    if snap.swap_total > 0 {
                        let swap = if snap.swap_total == 0 {
                            0.0
                        } else {
                            snap.swap_used as f32 / snap.swap_total as f32 * 100.0
                        };
                        kv(
                            ui,
                            "交换分区",
                            format!(
                                "{} / {} · {}",
                                format::bytes(snap.swap_used),
                                format::bytes(snap.swap_total),
                                format::pct(swap)
                            ),
                        );
                    }

                    section(ui, "磁盘");
                    if snap.disks.is_empty() {
                        ui.label(RichText::new("—").size(11.5).color(dim_color()));
                    }
                    for d in snap.disks.iter().take(8) {
                        let pct = if d.total == 0 {
                            0.0
                        } else {
                            d.used as f32 / d.total as f32 * 100.0
                        };
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let mount = ui.label(
                                RichText::new(format::shorten(&d.mount, 26))
                                    .size(11.2)
                                    .color(text_color()),
                            );
                            mount.on_hover_text(format!(
                                "{}\n设备：{}\n可用：{}",
                                d.mount,
                                if d.name.is_empty() { "—" } else { &d.name },
                                format::bytes(d.available)
                            ));
                            if !d.file_system.is_empty() {
                                ui.label(
                                    RichText::new(&d.file_system).size(9.8).color(dim_color()),
                                );
                            }
                            if d.removable {
                                ui.label(RichText::new("可移动").size(9.3).color(AMBER));
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format::pct(pct))
                                        .size(10.5)
                                        .color(usage_color(pct)),
                                );
                            });
                        });
                        usage_bar(
                            ui,
                            pct / 100.0,
                            usage_color(pct),
                            &format!(
                                "{} / {}",
                                format::bytes(d.used),
                                format::bytes(d.total)
                            ),
                            12.0,
                        );
                    }

                    section(ui, "网络");
                    kv(
                        ui,
                        "当前速率",
                        format!(
                            "↓ {}   ↑ {}",
                            format::rate(snap.net_rx_rate),
                            format::rate(snap.net_tx_rate)
                        ),
                    );
                    kv(
                        ui,
                        "累计流量",
                        format!(
                            "↓ {}   ↑ {}",
                            format::bytes(snap.net_rx_total),
                            format::bytes(snap.net_tx_total)
                        ),
                    );
                    for iface in snap.ifaces.iter().take(8) {
                        let mut addrs = if iface.addrs.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", iface.addrs.join(", "))
                        };
                        if iface.rx_rate > 0.0 || iface.tx_rate > 0.0 {
                            addrs.push_str(&format!(
                                " · ↓ {} ↑ {}",
                                format::rate(iface.rx_rate),
                                format::rate(iface.tx_rate)
                            ));
                        }
                        kv(ui, &iface.name, addrs);
                    }
                    if !kind.is_remote() && snap.net_rx_rate == 0.0 && snap.net_tx_rate == 0.0 {
                        ui.label(
                            RichText::new("网络速率在第一次采样后显示")
                                .size(10.3)
                                .color(dim_color()),
                        );
                    }

                    section(ui, "进程");
                    if snap.top_procs.is_empty() {
                        ui.label(RichText::new("—").size(11.5).color(dim_color()));
                    }
                    for p in snap.top_procs.iter().take(8) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format::shorten(&p.name, 24))
                                    .size(11.0)
                                    .color(text_color()),
                            );
                            ui.label(
                                RichText::new(format!("PID {}", p.pid))
                                    .size(9.8)
                                    .color(dim_color()),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "CPU {:.0}% · 内存 {:.1}%",
                                        p.cpu, p.mem_pct
                                    ))
                                    .size(9.8)
                                    .color(dim_color()),
                                );
                            });
                        });
                    }

                    ui.add_space(14.0);
                    ui.separator();
                    ui.label(
                        RichText::new("本地 1.5s · WSL 4s · SSH 8s 自动刷新")
                            .size(9.8)
                            .color(dim_color()),
                    );
                    ui.add_space(6.0);
                });
        });

    if !open {
        app.details_open = false;
        app.cfg.details_open = false;
        app.cfg.save();
    }
}

/// 终端内查找栏（Ctrl+F）。
///
/// 命中结果每次打开栏、修改关键词或勾选大小写时重新计算；
/// 当前定位的命中项会滚动到可视区并加高亮，其它命中项不单独渲染
/// （终端库里同时维护多个高亮会显著增加渲染复杂度，收益有限）。
pub fn find_bar(app: &mut WrenApp, ctx: &egui::Context) {
    if !app.find_open {
        return;
    }
    let Some(idx) = app.focused_index() else {
        app.find_open = false;
        return;
    };
    if app.sessions[idx].backend.is_none() {
        app.find_open = false;
        return;
    }

    let mut close_bar = false;
    // 命中索引（0 表示没有定位）。
    let mut goto: Option<usize> = None;

    // 关键词或大小写策略变化时重算命中列表；否则复用缓存，
    // 避免每帧都扫一遍回滚缓冲（长历史下会明显掉帧）。
    let key = (app.find_query.clone(), app.find_case_sensitive);
    if app.find_cache_key.as_ref() != Some(&key) {
        app.find_cache = app.sessions[idx]
            .backend
            .as_ref()
            .map(|b| b.find_all(&app.find_query, app.find_case_sensitive))
            .unwrap_or_default();
        app.find_cache_key = Some(key);
        app.find_current = 0;
        app.find_hits = app.find_cache.len();
    }

    egui::TopBottomPanel::bottom("wren-find")
        .frame(
            egui::Frame::NONE
                .fill(card_color())
                .inner_margin(Margin::symmetric(10, 6))
                .stroke(Stroke::new(1.0_f32, border_color())),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("查找").size(11.5).color(dim_color()));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.find_query)
                        .hint_text("输入要查找的文本")
                        .desired_width(220.0)
                        .font(egui::TextStyle::Small),
                );
                // 只在刚打开查找栏时抢一次焦点；每帧 request_focus 会让
                // 「上一个/下一个」按钮永远点不动。
                if app.find_focus_pending {
                    response.request_focus();
                    app.find_focus_pending = false;
                }

                let mut cs = app.find_case_sensitive;
                if ui.checkbox(&mut cs, RichText::new("区分大小写").size(11.0)).changed() {
                    app.find_case_sensitive = cs;
                    // 大小写策略变化后缓存失效，下一帧重算。
                    app.find_cache_key = None;
                    app.find_current = 0;
                }

                if ui.button("上一个").clicked() {
                    goto = Some(usize::MAX);
                }
                if ui.button("下一个").clicked() {
                    goto = Some(usize::MAX - 1);
                }
                if ui.button("关闭").clicked() {
                    close_bar = true;
                }

                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close_bar = true;
                }

                // 右侧显示命中计数。
                let total = app.find_cache.len();
                if !app.find_query.is_empty() {
                    let label = if total == 0 {
                        "无匹配".to_string()
                    } else {
                        format!("{}/{}", app.find_current.min(total), total)
                    };
                    ui.label(RichText::new(label).size(11.0).color(dim_color()));
                }
            });
        });

    if close_bar {
        app.find_open = false;
        app.find_query.clear();
        app.find_hits = 0;
        app.find_current = 0;
        app.find_cache_key = None;
        app.find_cache.clear();
        if let Some(b) = app.sessions[idx].backend.as_mut() {
            b.clear_search_hit();
        }
        app.focus_terminal = true;
        return;
    }

    if let Some(dir) = goto {
        navigate_find(app, idx, dir == usize::MAX);
    }
}

/// 在命中列表里前后移动并高亮当前项。
fn navigate_find(app: &mut WrenApp, idx: usize, backward: bool) {
    let hits = app.find_cache.clone();
    if hits.is_empty() {
        if let Some(backend) = app.sessions[idx].backend.as_mut() {
            backend.clear_search_hit();
        }
        app.find_current = 0;
        return;
    }
    let Some(backend) = app.sessions[idx].backend.as_mut() else {
        return;
    };
    // 环形移动：到末尾继续往前回到第一条。
    let n = hits.len();
    let cur = app.find_current.min(n - 1);
    let next = if backward {
        (cur + n - 1) % n
    } else {
        (cur + 1) % n
    };
    app.find_current = next + 1; // 对外用 1-based 显示
    let hit = hits[next];
    // 把命中行滚动到可视区中部附近，避免它贴在屏幕边缘。
    let line = hit.start.line.0;
    backend.process_command(BackendCommand::ScrollToLine(line));
    backend.process_command(BackendCommand::SelectRange(hit.start, hit.end));
    app.focus_terminal = false;
}

/// 设置面板（Ctrl+,）。
pub fn settings_window(app: &mut WrenApp, ctx: &egui::Context) {
    if !app.settings_open {
        return;
    }
    let mut open = app.settings_open;
    let mut theme_changed: Option<String> = None;
    let mut font_changed = false;
    let mut scrollback_changed = false;

    egui::Window::new("设置")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .min_width(520.0)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(520.0)
                .show(ui, |ui| {
                    egui::Grid::new("wren-settings-grid")
                        .num_columns(2)
                        .spacing([16.0, 10.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("终端配色").size(12.0).color(text_color()));
                            let mut selected = app.cfg.theme.clone();
                            egui::ComboBox::from_id_salt("wren-theme-select")
                                .selected_text(selected.clone())
                                .show_ui(ui, |ui| {
                                    for name in crate::ui::THEME_NAMES {
                                        if ui
                                            .selectable_value(
                                                &mut selected,
                                                name.to_string(),
                                                name,
                                            )
                                            .clicked()
                                        {
                                            theme_changed = Some(name.to_string());
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label(RichText::new("字号").size(12.0).color(text_color()));
                            ui.horizontal(|ui| {
                                let mut size = app.cfg.font_size;
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut size,
                                            app.cfg.font_size_min..=app.cfg.font_size_max,
                                        )
                                        .step_by(0.5),
                                    )
                                    .changed()
                                {
                                    app.cfg.font_size = size;
                                    font_changed = true;
                                }
                                if ui.button("恢复默认").clicked() {
                                    app.reset_font();
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("回滚缓冲").size(12.0).color(text_color()));
                            ui.horizontal(|ui| {
                                let mut lines = app.cfg.scrollback_lines;
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut lines,
                                            1_000..=200_000usize,
                                        )
                                        .logarithmic(true)
                                        .suffix(" 行"),
                                    )
                                    .changed()
                                {
                                    app.cfg.scrollback_lines = lines;
                                    scrollback_changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("本地刷新").size(12.0).color(text_color()));
                            ui.horizontal(|ui| {
                                let mut ms = app.cfg.refresh_local_ms;
                                if ui
                                    .add(
                                        egui::Slider::new(&mut ms, 200..=10_000u64)
                                            .suffix(" ms"),
                                    )
                                    .changed()
                                {
                                    app.cfg.refresh_local_ms = ms;
                                    scrollback_changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("WSL 刷新").size(12.0).color(text_color()));
                            ui.add(
                                egui::Slider::new(&mut app.cfg.refresh_wsl_ms, 500..=60_000u64)
                                    .suffix(" ms"),
                            );
                            ui.end_row();

                            ui.label(RichText::new("SSH 刷新").size(12.0).color(text_color()));
                            ui.add(
                                egui::Slider::new(&mut app.cfg.refresh_ssh_ms, 1000..=60_000u64)
                                    .suffix(" ms"),
                            );
                            ui.end_row();

                            ui.label(RichText::new("恢复标签").size(12.0).color(text_color()));
                            ui.checkbox(
                                &mut app.cfg.restore_tabs,
                                RichText::new("下次启动恢复上次的标签").size(11.5),
                            );
                            ui.end_row();

                            ui.label(RichText::new("分屏").size(12.0).color(text_color()));
                            ui.horizontal(|ui| {
                                let mut ratio = app.cfg.split_ratio;
                                if ui
                                    .add(
                                        egui::Slider::new(&mut ratio, 0.2..=0.8)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    app.cfg.split_ratio = ratio;
                                }
                                let pct = (app.cfg.split_ratio * 100.0).round() as i32;
                                ui.label(
                                    RichText::new(format!("左 {pct}% / 右 {}", 100 - pct))
                                        .size(11.0)
                                        .color(dim_color()),
                                );
                                if app.split_backend.is_some() {
                                    if ui.button("取消分屏").clicked() {
                                        app.close_split();
                                    }
                                } else if ui
                                    .add_enabled(
                                        app.sessions.len() > 1,
                                        egui::Button::new("分屏"),
                                    )
                                    .clicked()
                                {
                                    app.open_split(None);
                                }
                            });
                            ui.end_row();
                        });

                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(
                            "提示：回滚缓冲与刷新间隔的改动对已打开的标签不生效，需要重开标签或重启应用。",
                        )
                        .size(10.5)
                        .color(dim_color()),
                    );

                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(RichText::new("快捷键").size(12.0).color(text_color()).strong());
                    ui.add_space(4.0);
                    egui::Grid::new("wren-shortcuts-grid")
                        .num_columns(2)
                        .spacing([18.0, 4.0])
                        .show(ui, |ui| {
                            for (key, desc) in crate::ui::SHORTCUTS {
                                ui.label(
                                    RichText::new(*key)
                                        .size(11.0)
                                        .color(accent_color())
                                        .monospace(),
                                );
                                ui.label(RichText::new(*desc).size(11.0).color(dim_color()));
                                ui.end_row();
                            }
                        });
                });
        });

    if let Some(name) = theme_changed {
        app.set_theme(&name);
    }
    if font_changed {
        app.cfg.save();
    }
    if scrollback_changed {
        app.note_scrollback_change();
    }
    if !open {
        app.settings_open = false;
        app.cfg.save();
    }
}

/// 分屏两栏与中间分隔条的矩形。
pub struct SplitRects {
    pub left: Rect,
    pub splitter: Rect,
    pub right: Rect,
}

/// 分隔条宽度。
const SPLIT_GAP: f32 = 6.0;
/// 单栏最小宽度。窗口窄于两栏之和时会被压缩，但不会出现负宽度。
const SPLIT_MIN_PANE: f32 = 200.0;

/// 按比例切分可用区域。
///
/// 分成两步夹紧：先按「每栏至少 SPLIT_MIN_PANE」算出允许的左右宽度范围，
/// 再让 `left_w` 落在这个区间里。窗口非常窄（连两栏最小宽度都放不下）时
/// 退化为对半分，保证两栏始终非空、也不会互相穿透。
pub fn split_rects(full: Rect, ratio: f32) -> SplitRects {
    let usable = (full.width() - SPLIT_GAP).max(0.0);
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.2, 0.8)
    } else {
        0.5
    };

    let left_w = if usable <= SPLIT_MIN_PANE * 2.0 {
        // 放不下两栏最小宽度，对半分。
        usable / 2.0
    } else {
        (usable * ratio).clamp(SPLIT_MIN_PANE, usable - SPLIT_MIN_PANE)
    };

    let splitter = Rect::from_min_size(
        Pos2::new(full.left() + left_w, full.top()),
        Vec2::new(SPLIT_GAP, full.height()),
    );
    SplitRects {
        left: Rect::from_min_max(
            full.min,
            Pos2::new(splitter.left(), full.bottom()),
        ),
        splitter,
        right: Rect::from_min_max(
            Pos2::new(splitter.right(), full.top()),
            full.max,
        ),
    }
}

pub fn terminal_area(app: &mut WrenApp, ui: &mut egui::Ui) {
    // 会话被关闭后分屏状态可能指向已消失的 backend_id，这里先修一遍。
    app.normalize_split();

    let Some(left) = app.active_index() else {
        welcome(app, ui);
        return;
    };
    let full = ui.available_rect_before_wrap();

    let Some(right) = app.split_index() else {
        // 未分屏：和以前完全一样，只渲染当前标签。
        let focus = app.focus_terminal;
        if terminal_pane(app, ui, left, focus) {
            app.focus_terminal = true;
        }
        return;
    };

    // ---- 左右分屏 ----
    let panes = split_rects(full, app.cfg.split_ratio);
    let splitter_rect = panes.splitter;
    let left_rect = panes.left;
    let right_rect = panes.right;
    let usable = (full.width() - SPLIT_GAP).max(1.0);

    let focus_right = app.split_focus_right;
    let focus_enabled = app.focus_terminal;

    let left_clicked = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt("wren-pane-left")
                .max_rect(left_rect),
            |ui| terminal_pane(app, ui, left, focus_enabled && !focus_right),
        )
        .inner;

    // 分隔条：拖动调整比例，双击恢复 50/50。
    let bar_resp = ui.interact(
        splitter_rect,
        egui::Id::new("wren-splitter"),
        Sense::click_and_drag(),
    );
    let bar_hot = bar_resp.hovered() || bar_resp.dragged();
    ui.painter().rect_filled(
        splitter_rect,
        CornerRadius::same(2),
        if bar_hot { accent_color() } else { border_color() },
    );
    if bar_hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if bar_resp.dragged() {
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            let r = ((pos.x - full.left()) / usable).clamp(0.2, 0.8);
            app.cfg.split_ratio = r;
        }
    }
    if bar_resp.drag_stopped() {
        app.cfg.save();
    }
    if bar_resp.double_clicked() {
        app.cfg.split_ratio = 0.5;
        app.cfg.save();
    }
    bar_resp.on_hover_text("拖动调整左右宽度 · 双击恢复 1:1");

    let right_clicked = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt("wren-pane-right")
                .max_rect(right_rect),
            |ui| terminal_pane(app, ui, right, focus_enabled && focus_right),
        )
        .inner;

    // 点哪一栏，键盘焦点就跟到哪一栏。
    if left_clicked && focus_right {
        app.split_focus_right = false;
    }
    if right_clicked && !focus_right {
        app.split_focus_right = true;
    }
    if left_clicked || right_clicked {
        app.focus_terminal = true;
    }
}

/// 渲染单个会话的终端区域。返回用户是否点中了这一栏（用于分屏时转移焦点）。
fn terminal_pane(app: &mut WrenApp, ui: &mut egui::Ui, idx: usize, focus: bool) -> bool {
    if app.sessions.get(idx).is_none() {
        return false;
    }

    if app.sessions[idx].backend.is_none() {
        failed_session(app, ui, idx);
        return false;
    }

    let state = app.sessions[idx].state;
    let backend_id = app.sessions[idx].backend_id;
    let size = app.cfg.font_size;
    let theme = app.term_theme.clone();
    // 退出提示浮层需要贴在「这一栏」的底部，而不是整个窗口底部，
    // 否则分屏时两个浮层会叠在一起。
    let pane_rect = ui.max_rect();

    let mut clicked_focus = false;
    let mut restart = false;
    let mut close_tab = false;
    // 右键菜单里的复制/粘贴给出一次轻量反馈，避免「点了不知道有没有生效」。
    let mut clipboard_notice: Option<&'static str> = None;

    {
        let session = &mut app.sessions[idx];
        // 上面虽然已经检查过；这里再用 let-else 兜底，避免状态被并发修改时 panic。
        let Some(backend) = session.backend.as_mut() else {
            return false;
        };
        egui::Frame::NONE
            .fill(Color32::from_rgb(10, 16, 26))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                let font = TerminalFont::new(FontSettings {
                    font_type: FontId::monospace(size),
                });
                ui.set_min_width(ui.available_width());
                // 右侧固定留出 12px 给滚动条，避免拖动滚动条时误触发终端选区。
                let available = ui.available_size();
                let term_width = (available.x - 12.0).max(120.0);
                let resp = TerminalView::new(ui, backend)
                    .set_size(Vec2::new(term_width, available.y))
                    .set_font(font)
                    .set_theme(theme)
                    .set_focus(focus)
                    .ui(ui);
                if resp.clicked() {
                    clicked_focus = true;
                }

                // Ctrl+C 复制成功后的提示（标记由 view 层置位）。
                if crate::view::take_copied_notice(ui.ctx()) {
                    clipboard_notice = Some("已复制到剪贴板");
                }

                // 终端区域右键菜单。
                //
                // Windows 用户的直觉是「右键复制/粘贴」，此前终端只支持
                // Ctrl+Shift+C/V，完全没有右键入口。这里补齐标准四项。
                // 有选区才允许「复制」，无选区时置灰，避免点了没反应。
                let has_selection = backend.has_selection();
                resp.context_menu(|ui| {
                    if ui
                        .add_enabled(has_selection, egui::Button::new("复制"))
                        .clicked()
                    {
                        let text = backend.selectable_content();
                        if !text.is_empty() {
                            ui.ctx().copy_text(text);
                            clipboard_notice = Some("已复制到剪贴板");
                        }
                        ui.close_menu();
                    }

                    if ui.button("粘贴").clicked() {
                        if let Some(text) = read_clipboard_text() {
                            if !text.is_empty() {
                                let bracketed = backend
                                    .last_content()
                                    .terminal_mode
                                    .contains(
                                        alacritty_terminal::term::TermMode::BRACKETED_PASTE,
                                    );
                                let payload =
                                    crate::view::paste_payload(&text, bracketed);
                                backend.process_command(
                                    crate::backend::BackendCommand::Write(payload),
                                );
                                clicked_focus = true;
                            }
                        }
                        ui.close_menu();
                    }

                    ui.separator();

                    if ui.button("全选").clicked() {
                        backend.process_command(
                            crate::backend::BackendCommand::SelectAll,
                        );
                        clicked_focus = true;
                        ui.close_menu();
                    }

                    if ui.button("清屏").clicked() {
                        backend.process_command(
                            crate::backend::BackendCommand::ClearSelection,
                        );
                        // 清屏同时清掉回滚缓冲与可视区，等价于 clear 命令。
                        backend.process_command(
                            crate::backend::BackendCommand::Write(b"clear\r".to_vec()),
                        );
                        clicked_focus = true;
                        ui.close_menu();
                    }
                });

                let (offset, history) = backend.scroll_state();
                if history > 0 {
                    let screen_lines = backend.size().lines() as usize;
                    let lane = Rect::from_min_max(
                        Pos2::new(resp.rect.right() + 2.0, resp.rect.top()),
                        Pos2::new(resp.rect.right() + 12.0, resp.rect.bottom()),
                    );
                    if lane.width() >= 4.0 && lane.height() > 10.0 {
                        let bar_resp = ui.interact(
                            lane,
                            egui::Id::new(("wren-term-scroll", backend_id)),
                            Sense::click_and_drag(),
                        );
                        let p = ui.painter();
                        p.rect_filled(lane, CornerRadius::same(4), Color32::from_rgb(18, 27, 42));
                        let total = (history + screen_lines).max(1) as f32;
                        let thumb_h = (lane.height() * screen_lines as f32 / total)
                            .clamp(28.0, lane.height());
                        let max_offset = history as f32;
                        let frac = if max_offset > 0.0 {
                            (offset as f32 / max_offset).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let top =
                            lane.bottom() - thumb_h - (lane.height() - thumb_h) * frac;
                        let thumb = Rect::from_min_size(
                            Pos2::new(lane.left() + 1.0, top),
                            Vec2::new(lane.width() - 2.0, thumb_h),
                        );
                        let hovering = bar_resp.hovered() || bar_resp.dragged();
                        p.rect_filled(
                            thumb,
                            CornerRadius::same(3),
                            if hovering {
                                Color32::from_rgb(184, 202, 224)
                            } else {
                                Color32::from_rgb(130, 152, 178)
                            },
                        );
                        if bar_resp.dragged() || bar_resp.clicked() {
                            if let Some(pos) = ui.ctx().pointer_interact_pos() {
                                let track = (lane.height() - thumb_h).max(1.0);
                                let t = ((pos.y - lane.top() - thumb_h / 2.0) / track)
                                    .clamp(0.0, 1.0);
                                let desired = ((1.0 - t) * max_offset).round() as usize;
                                let delta = desired as i32 - offset as i32;
                                if delta != 0 {
                                    backend.process_command(BackendCommand::Scroll(delta));
                                }
                            }
                        }
                        bar_resp.on_hover_text(format!(
                            "拖动查看历史输出 · 已回滚 {} 行",
                            offset
                        ));
                    }
                }
            });
    }

    if state != SessionState::Running {
        let overlay_pos = Pos2::new(
            (pane_rect.center().x - 110.0).max(pane_rect.left()),
            (pane_rect.bottom() - 58.0).max(pane_rect.top()),
        );
        egui::Area::new(egui::Id::new(("wren-exit", backend_id)))
            .fixed_pos(overlay_pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgb(20, 30, 45))
                    .stroke(Stroke::new(1.0_f32, border_color()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (text, color) = match state {
                                SessionState::Exited(0) => {
                                    ("会话已结束".to_string(), dim_color())
                                }
                                SessionState::Exited(code) => {
                                    (format!("会话已结束（退出码 {code}）"), AMBER)
                                }
                                _ => ("会话未运行".to_string(), RED),
                            };
                            ui.label(RichText::new(text).size(11.5).color(color));
                            if ui.button("重新连接").clicked() {
                                restart = true;
                            }
                            if ui.button("关闭标签").clicked() {
                                close_tab = true;
                            }
                        });
                    });
            });
    }

    if restart {
        app.restart_session(idx);
    } else if close_tab {
        app.close_session(idx);
    }

    if let Some(msg) = clipboard_notice {
        app.toast(msg.to_string());
    }

    clicked_focus
}


fn failed_session(app: &mut WrenApp, ui: &mut egui::Ui, idx: usize) {
    let kind = app.sessions[idx].kind.clone();
    let err = app
        .sessions[idx]
        .spawn_error
        .clone()
        .unwrap_or_else(|| "未知错误".into());
    let mut restart = false;
    let mut close_tab = false;
    let mut open_connect = false;

    ui.vertical_centered(|ui| {
        ui.add_space(70.0);
        ui.label(RichText::new("无法启动会话").size(20.0).color(RED).strong());
        ui.add_space(6.0);
        ui.label(
            RichText::new(kind.target())
                .size(12.5)
                .color(dim_color()),
        );
        ui.add_space(14.0);
        egui::Frame::NONE
            .fill(Color32::from_rgb(38, 22, 26))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(&err)
                        .size(11.5)
                        .color(Color32::from_rgb(230, 190, 190)),
                );
                if matches!(kind, SessionKind::Wsl { .. }) {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("提示：确认 WSL 已安装，并在终端执行 wsl --list --verbose 检查发行版。")
                            .size(10.8)
                            .color(dim_color()),
                    );
                }
                if matches!(kind, SessionKind::Ssh { .. }) {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("提示：确认 ssh.exe 可用、主机地址与端口正确，并已接受主机指纹。")
                            .size(10.8)
                            .color(dim_color()),
                    );
                }
            });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.button("重试").clicked() {
                restart = true;
            }
            if ui.button("连接管理").clicked() {
                open_connect = true;
            }
            if ui.button("关闭标签").clicked() {
                close_tab = true;
            }
        });
    });

    if restart {
        app.restart_session(idx);
    } else if close_tab {
        app.close_session(idx);
    } else if open_connect {
        app.open_connect();
    }
}

fn welcome(app: &mut WrenApp, ui: &mut egui::Ui) {
    let mut local = false;
    let mut connect = false;
    ui.vertical_centered(|ui| {
        ui.add_space(90.0);
        ui.label(RichText::new("◆ WREN").size(34.0).color(accent_color()).strong());
        ui.add_space(4.0);
        ui.label(
            RichText::new("Windows 上的 Linux 风格终端 · 状态栏常驻 · 本地 / WSL / SSH")
                .size(12.5)
                .color(dim_color()),
        );
        ui.add_space(28.0);
        ui.horizontal(|ui| {
            if ui
                .add_sized(
                    [120.0, 32.0],
                    egui::Button::new(RichText::new("新建本地终端").size(13.0)),
                )
                .clicked()
            {
                local = true;
            }
            if ui
                .add_sized(
                    [120.0, 32.0],
                    egui::Button::new(RichText::new("连接 WSL / SSH").size(13.0)),
                )
                .clicked()
            {
                connect = true;
            }
        });
        ui.add_space(26.0);
        ui.label(
            RichText::new("Ctrl+Shift+T 新建本地  ·  Ctrl+Shift+N 连接  ·  Ctrl+Tab 切换标签  ·  F12 系统详情")
                .size(10.5)
                .color(dim_color()),
        );
    });
    if local {
        app.open_session(SessionKind::Local);
    } else if connect {
        app.open_connect();
    }
}

/// 直接读系统剪贴板的文本内容。
///
/// egui 的 `ViewportCommand::RequestPaste` 只会把内容送给获得焦点的 TextEdit，
/// 终端部件拿不到；右键菜单的「粘贴」因此需要自己读一次剪贴板。
/// 失败（剪贴板被占用、内容不是 UTF-8 文本）时返回 None，不弹错误——
/// 用户按了没反应总比弹一个技术异常好。
fn read_clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(w: f32) -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(w, 600.0))
    }

    #[test]
    fn ui_colors_follow_theme_background() {
        // 每套主题派生出的背景都应与该主题的终端背景同族，而不是固定的深蓝。
        let wren = ui_colors_for("wren");
        let solar = ui_colors_for("solarized-dark");
        let gruv = ui_colors_for("gruvbox-dark");
        assert_ne!(wren.bg, solar.bg, "不同主题应有不同界面底色");
        assert_ne!(solar.bg, gruv.bg);
        // solarized 是偏青的深蓝，蓝分量应明显高于红分量。
        assert!(solar.bg.b() > solar.bg.r(), "solarized 底应偏蓝绿");
    }

    #[test]
    fn ui_colors_have_readable_contrast() {
        for name in ["wren", "default", "solarized-dark", "gruvbox-dark"] {
            let c = ui_colors_for(name);
            let lum = |x: &Color32| {
                0.2126 * x.r() as f32 + 0.7152 * x.g() as f32 + 0.0722 * x.b() as f32
            };
            let text_l = lum(&c.text);
            let bg_l = lum(&c.bg);
            assert!(
                (text_l - bg_l).abs() > 80.0,
                "{name}: 正文与背景亮度差过小（{text_l} vs {bg_l}）"
            );
            let dim_l = lum(&c.dim);
            assert!(
                (dim_l - bg_l).abs() > 40.0,
                "{name}: 次要文本对比度不足（{dim_l} vs {bg_l}）"
            );
            // 层次必须单调：bg < card_alt < card < card_hover
            assert!(lum(&c.bg) <= lum(&c.card_alt) + 1.0, "{name}: 层次顺序错误");
            assert!(lum(&c.card_alt) <= lum(&c.card) + 1.0, "{name}: 层次顺序错误");
            assert!(lum(&c.card) <= lum(&c.card_hover) + 1.0, "{name}: 层次顺序错误");
        }
    }

    #[test]
    fn ui_colors_unknown_theme_falls_back() {
        // 未知名回退到 wren，不能 panic 也不能返回全黑。
        let c = ui_colors_for("no-such-theme-xyz");
        assert_eq!(c.bg, ui_colors_for("wren").bg);
    }

    #[test]
    fn shade_mixes_monotonically() {
        let base = Color32::from_rgb(10, 20, 40);
        let black = shade(base, Color32::BLACK, 0.5);
        let white = shade(base, Color32::WHITE, 0.5);
        assert!(black.r() < base.r() && black.g() < base.g());
        assert!(white.r() > base.r() && white.g() > base.g());
        // 边界不应越界
        assert_eq!(shade(base, Color32::BLACK, 0.0), base);
        assert_eq!(shade(base, Color32::BLACK, 1.0), Color32::BLACK);
    }

    #[test]
    fn split_rects_are_contiguous_and_non_overlapping() {
        let full = area(1200.0);
        for ratio in [0.2f32, 0.35, 0.5, 0.66, 0.8] {
            let p = split_rects(full, ratio);
            assert!(p.left.width() > 0.0, "左栏宽度必须为正");
            assert!(p.right.width() > 0.0, "右栏宽度必须为正");
            assert!((p.left.right() - p.splitter.left()).abs() < 0.01);
            assert!((p.splitter.right() - p.right.left()).abs() < 0.01);
            assert!((p.right.right() - full.right()).abs() < 0.01);
            assert!((p.left.left() - full.left()).abs() < 0.01);
        }
    }

    #[test]
    fn split_rects_respect_min_pane() {
        let p = split_rects(area(1200.0), 0.2);
        // 比例想给 20%（240px），但下限是 200，仍然满足；关键是右栏不能被挤没。
        assert!(p.left.width() >= SPLIT_MIN_PANE - 0.01);
        assert!(p.right.width() >= SPLIT_MIN_PANE - 0.01);
    }

    #[test]
    fn split_rects_handles_narrow_window() {
        // 宽度不足以放下两栏最小宽度：退化为对半分，且不允许出现负宽/重叠。
        let full = area(300.0);
        let p = split_rects(full, 0.8);
        assert!(p.left.width() > 0.0);
        assert!(p.right.width() > 0.0);
        assert!(p.left.right() <= p.splitter.left() + 0.01);
        assert!(p.splitter.right() <= p.right.left() + 0.01);
    }

    #[test]
    fn split_rects_clamps_bad_ratio() {
        let full = area(1200.0);
        // NaN 不能让布局塌掉。
        let a = split_rects(full, f32::NAN);
        assert!(a.left.width() > 0.0 && a.right.width() > 0.0);
        // 越界比例夹回 20%~80%。
        let lo = split_rects(full, -5.0);
        let hi = split_rects(full, 99.0);
        assert!((lo.left.width() - full.width() * 0.2).abs() < 40.0);
        assert!((hi.left.width() - full.width() * 0.8).abs() < 40.0);
    }

    /// 真正跑一帧 egui：`scope_builder` + `interact` + `painter` 的组合
    /// 在 debug 构建下会触发布局断言，只有跑帧才能验证。
    #[test]
    fn split_layout_survives_a_real_frame() {
        for width in [320.0f32, 640.0, 1200.0, 2400.0] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(width, 600.0),
                )),
                ..Default::default()
            };
            // 跑两帧：egui 的布局与交互状态需要两帧才稳定。
            for _ in 0..2 {
                let out = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let full = ui.available_rect_before_wrap();
                        let p = split_rects(full, 0.5);
                        let mut seen = 0;
                        for (salt, rect) in [
                            ("test-pane-left", p.left),
                            ("test-pane-right", p.right),
                        ] {
                            ui.scope_builder(
                                egui::UiBuilder::new().id_salt(salt).max_rect(rect),
                                |ui| {
                                    ui.label("x");
                                    seen += 1;
                                },
                            );
                        }
                        assert_eq!(seen, 2, "两栏都必须被绘制");
                        let resp = ui.interact(
                            p.splitter,
                            egui::Id::new("test-splitter"),
                            Sense::click_and_drag(),
                        );
                        ui.painter().rect_filled(
                            resp.rect,
                            CornerRadius::same(2),
                            accent_color(),
                        );
                    });
                });
                assert!(
                    !out.shapes.is_empty(),
                    "宽度 {width} 下必须产出绘制指令"
                );
                input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(width, 600.0),
                    )),
                    ..Default::default()
                };
            }
        }
    }

    #[test]
    fn split_rects_keeps_full_height() {
        let full = area(1200.0);
        let p = split_rects(full, 0.5);
        assert!((p.left.height() - full.height()).abs() < 0.01);
        assert!((p.right.height() - full.height()).abs() < 0.01);
        assert!((p.splitter.height() - full.height()).abs() < 0.01);
    }

    // ---- 标签栏点击回归测试 ----
    //
    // 0.4.4 之前，标签右键菜单挂在 `Frame` 的外框 response 上。`context_menu()`
    // 内部会对该 response 执行 `interact(Sense::click())`，于是覆盖整块标签
    // （含文字与 × 按钮）的外框也成了可点击控件。它和内部按钮矩形完全重叠、
    // 又更晚注册，命中测试优先取它，结果标签点不动、× 也点不动。
    //
    // 下面两个测试把这个机制钉住：菜单挂外框时必须复现「点不动」，
    // 挂到文字按钮上时必须能点动。以后谁再改回外框，测试会立刻失败。

    /// 模拟一次真实点击（按下 + 抬起），返回目标是否被判定为 clicked。
    ///
    /// `menu_on` 指定右键菜单挂在哪：0 = 外框（错误做法），1 = 文字按钮（正确做法）。
    /// 返回 (标签是否被点击, 关闭按钮是否被点击)。
    fn click_tab_with_menu(menu_on: u8, target: egui::Pos2, measure_close: bool) -> (bool, bool) {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(400.0, 200.0),
            )),
            ..Default::default()
        };

        let mut tab_hit = false;
        let mut close_hit = false;

        for frame in 0..4 {
            input.events = match frame {
                0 => vec![],
                1 => vec![
                    egui::Event::PointerMoved(target),
                    egui::Event::PointerButton {
                        pos: target,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                2 => vec![egui::Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                _ => vec![],
            };

            let _ = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut label_resp: Option<egui::Response> = None;
                    let frame_resp = egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("●");
                                let label = ui.add(
                                    egui::Button::new("Zhe").frame(false),
                                );
                                if label.clicked() {
                                    tab_hit = true;
                                }
                                if measure_close {
                                    let x = ui.add(
                                        egui::Button::new("×").frame(false),
                                    );
                                    if x.clicked() {
                                        close_hit = true;
                                    }
                                }
                                label_resp = Some(label);
                            });
                        });

                    if menu_on == 0 {
                        // 错误做法：挂外框。
                        frame_resp.response.context_menu(|ui| {
                            let _ = ui.button("重命名");
                        });
                    } else if let Some(l) = label_resp {
                        // 正确做法：挂文字按钮。
                        l.context_menu(|ui| {
                            let _ = ui.button("重命名");
                        });
                    }
                });
            });
        }

        (tab_hit, close_hit)
    }

    /// 量出标签文字与 × 按钮的中心坐标。
    fn tab_widget_positions() -> (egui::Pos2, egui::Pos2) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(400.0, 200.0),
            )),
            ..Default::default()
        };
        let mut label_pos = Pos2::ZERO;
        let mut close_pos = Pos2::ZERO;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("●");
                            let l = ui.add(egui::Button::new("Zhe").frame(false));
                            label_pos = l.rect.center();
                            let x = ui.add(egui::Button::new("×").frame(false));
                            close_pos = x.rect.center();
                        });
                    });
            });
        });
        (label_pos, close_pos)
    }

    #[test]
    fn context_menu_on_frame_swallows_tab_click() {
        // 钉住 bug 的成因：菜单挂外框时，标签文字点不动。
        // 这个断言看起来是「在验证 bug」，其实是把这个 egui 行为记下来：
        // 一旦 egui 升级后行为变了，这里会失败，提醒我们重新评估外框挂法。
        let (label_pos, _) = tab_widget_positions();
        let (tab_hit, _) = click_tab_with_menu(0, label_pos, false);
        assert!(
            !tab_hit,
            "菜单挂外框时点击会被吞——若这里开始为 true，说明 egui 行为已变"
        );
    }

    #[test]
    fn context_menu_on_label_keeps_tab_clickable() {
        // 正确的挂法：菜单挂文字按钮，标签能点、× 也能点。
        let (label_pos, close_pos) = tab_widget_positions();
        let (tab_hit, _) = click_tab_with_menu(1, label_pos, true);
        assert!(tab_hit, "菜单挂在文字按钮上时，标签必须能点动");

        let (_, close_hit) = click_tab_with_menu(1, close_pos, true);
        assert!(close_hit, "关闭按钮必须能点动");
    }
}
