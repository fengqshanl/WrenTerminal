//! Vendored from egui_term 0.1.0 (MIT, Copyright Ilya Shvyryalkin).
//! 修改：焦点在终端上时即可输入，不要求鼠标停在终端区域；粘贴行为更符合 Windows 习惯。

use alacritty_terminal::index::Point as TerminalGridPoint;
use alacritty_terminal::term::cell;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use egui::epaint::RectShape;
use egui::{CornerRadius, Key};
use egui::Color32;
use egui::Modifiers;
use egui::MouseWheelUnit;
use egui::Shape;
use egui::Widget;
use egui::{Align2, Painter, Pos2, Rect, Response, Stroke, Vec2};
use egui::{Id, PointerButton};

use crate::backend::BackendCommand;
use crate::backend::TerminalBackend;
use crate::backend::{LinkAction, MouseButton, SelectionType};
use crate::bindings::Binding;
use crate::bindings::{BindingAction, BindingsLayout, InputKind};
use crate::font::TerminalFont;
use crate::theme::TerminalTheme;
use crate::types::Size;

const EGUI_TERM_WIDGET_ID_PREFIX: &str = "egui_term::instance::";

/// 判定"真的在拖选"而非"单击"的位移阈值（像素）。
///
/// 触控板与高 DPI 鼠标按下时常有 1~2px 的抖动，阈值取 4px 可以滤掉；
/// 同时又不至于让用户觉得拖了一小段却没选中。
const DRAG_THRESHOLD: f32 = 4.0;

#[derive(Debug, Clone)]
enum InputAction {
    BackendCall(BackendCommand),
    WriteToClipboard(String),
    Ignore,
}

#[derive(Clone, Default)]
pub struct TerminalViewState {
    is_dragged: bool,
    /// 本次拖拽是否已经真正开始建选区。
    ///
    /// 单击只应改变焦点、不应清掉已有选区，所以按下时不立刻 `SelectStart`，
    /// 等指针移动超过阈值后再建。双击/三击例外——它们必须在按下时就建好选区。
    selection_started: bool,
    /// 按下时的坐标，用来判断是否已经越过拖动阈值。
    press_position: Option<Pos2>,
    /// 本帧是否刚完成一次成功的 Ctrl+C 复制（用于弹一次提示）。
    copied_notice: bool,
    scroll_pixels: f32,
    current_mouse_position_on_grid: TerminalGridPoint,
    /// 输入法正在拼写（未上屏）的预编辑文本。为空表示当前没有组合。
    ///
    /// egui 的 IME 提交走独立事件 `Event::Ime(ImeEvent::Commit)`，与
    /// `Event::Text` 互斥；原实现只处理 `Text`，因此中文选词上屏的字符被丢弃。
    ime_preedit: String,
}

pub struct TerminalView<'a> {
    widget_id: Id,
    has_focus: bool,
    size: Vec2,
    backend: &'a mut TerminalBackend,
    font: TerminalFont,
    theme: TerminalTheme,
    bindings_layout: BindingsLayout,
}

impl Widget for TerminalView<'_> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let (layout, painter) =
            ui.allocate_painter(self.size, egui::Sense::click());

        let widget_id = self.widget_id;
        let mut state = ui.memory(|m| {
            m.data
                .get_temp::<TerminalViewState>(widget_id)
                .unwrap_or_default()
        });

        self.focus(&layout)
            .resize(&layout)
            .process_input(&layout, &mut state)
            .show(&mut state, &layout, &painter);

        // Ctrl+C 复制成功后留一个一次性标记，由外层取走并弹提示。
        // 放在这里而不是直接在 view 内调用 app.toast，是因为 view 拿不到 app。
        if state.copied_notice {
            state.copied_notice = false;
            ui.ctx().data_mut(|d| {
                d.insert_temp(Id::new("wren-copied-notice"), true)
            });
        }

        ui.memory_mut(|m| m.data.insert_temp(widget_id, state));
        layout
    }
}

/// 取走「刚刚复制过」的一次性标记。外层每帧调用一次即可。
pub fn take_copied_notice(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| {
        d.remove_temp::<bool>(Id::new("wren-copied-notice"))
            .unwrap_or(false)
    })
}

impl<'a> TerminalView<'a> {
    pub fn new(ui: &mut egui::Ui, backend: &'a mut TerminalBackend) -> Self {
        let widget_id = ui.make_persistent_id(format!(
            "{}{}",
            EGUI_TERM_WIDGET_ID_PREFIX, backend.id
        ));

        Self {
            widget_id,
            has_focus: false,
            size: ui.available_size(),
            backend,
            font: TerminalFont::default(),
            theme: TerminalTheme::default(),
            bindings_layout: BindingsLayout::new(),
        }
    }

    #[inline]
    pub fn set_theme(mut self, theme: TerminalTheme) -> Self {
        self.theme = theme;
        self
    }

    #[inline]
    pub fn set_font(mut self, font: TerminalFont) -> Self {
        self.font = font;
        self
    }

    #[inline]
    pub fn set_focus(mut self, has_focus: bool) -> Self {
        self.has_focus = has_focus;
        self
    }

    #[inline]
    pub fn set_size(mut self, size: Vec2) -> Self {
        self.size = size;
        self
    }

    #[inline]
    pub fn add_bindings(
        mut self,
        bindings: Vec<(Binding<InputKind>, BindingAction)>,
    ) -> Self {
        self.bindings_layout.add_bindings(bindings);
        self
    }

    fn focus(self, layout: &Response) -> Self {
        if self.has_focus {
            layout.request_focus();
        } else {
            layout.surrender_focus();
        }

        self
    }

    fn resize(self, layout: &Response) -> Self {
        self.backend.process_command(BackendCommand::Resize(
            Size::from(layout.rect.size()),
            self.font.font_measure(&layout.ctx),
        ));

        self
    }

    fn process_input(
        self,
        layout: &Response,
        state: &mut TerminalViewState,
    ) -> Self {
        // 原实现要求鼠标也停在终端区域内，用户把鼠标移到状态栏、标签栏后
        // 键盘输入就会失效。终端是当前活动标签时，仅凭焦点就应接收输入。
        //
        // 注意：粘贴不能受焦点限制。打开查找栏/设置面板后焦点在别处，
        // 但用户把内容从别处粘进终端是明确意图，这里单独放行 Paste 事件。
        let has_focus = layout.has_focus();
        let modifiers = layout.ctx.input(|i| i.modifiers);

        if !has_focus {
            let pasted = layout.ctx.input_mut(|i| {
                let mut out = Vec::new();
                i.events.retain(|e| match e {
                    egui::Event::Paste(text) => {
                        out.push(process_paste_event(text, self.backend));
                        false
                    },
                    _ => true,
                });
                out
            });
            for action in pasted {
                match action {
                    InputAction::BackendCall(cmd) => {
                        self.backend.process_command(cmd);
                    },
                    InputAction::WriteToClipboard(data) => {
                        layout.ctx.copy_text(data);
                    },
                    InputAction::Ignore => {},
                }
            }
            return self;
        }

        // 键盘/粘贴在焦点存在时始终处理；鼠标事件只在指针位于终端区域内时处理，
        // 否则右侧滚动条、状态栏等位置的点击会被误判为终端选区。
        let pointer_inside = layout.contains_pointer();

        // 主动向 egui 申请 IME。egui-winit 只有在 `platform_output.ime` 为 Some
        // 时才会调用 `window.set_ime_allowed(true)`；该项原本只由 TextEdit 设置，
        // 终端部件不设置就完全不弹输入法候选框，中文无法输入。
        // 矩形取终端区域，光标位置取左上角，候选框会贴在终端附近。
        let ime_rect = layout.rect;
        layout.ctx.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                rect: ime_rect,
                cursor_rect: egui::Rect::from_min_size(
                    ime_rect.min,
                    egui::vec2(1.0, self.font.font_type().size),
                ),
            });
        });

        let events = layout.ctx.input(|i| i.events.clone());
        for event in events {
            if !pointer_inside
                && matches!(
                    &event,
                    egui::Event::MouseWheel { .. }
                        | egui::Event::PointerButton { .. }
                        | egui::Event::PointerMoved(_)
                )
            {
                continue;
            }
            let mut input_actions = vec![];

            match event {
                egui::Event::Text(_)
                | egui::Event::Key { .. }
                | egui::Event::Copy
                | egui::Event::Paste(_) => {
                    input_actions.push(process_keyboard_event(
                        event,
                        self.backend,
                        &self.bindings_layout,
                        modifiers,
                    ))
                },
                // 输入法事件单独处理：Commit 才是真正的上屏文本，Preedit 只是候选。
                egui::Event::Ime(ime) => {
                    input_actions.push(process_ime_event(
                        ime,
                        self.backend,
                        &mut state.ime_preedit,
                    ))
                },
                egui::Event::MouseWheel { unit, delta, .. } => input_actions
                    .push(process_mouse_wheel(
                        state,
                        self.font.font_type().size,
                        unit,
                        delta,
                    )),
                egui::Event::PointerButton {
                    button,
                    pressed,
                    modifiers,
                    pos,
                    ..
                } => input_actions.push(process_button_click(
                    state,
                    layout,
                    self.backend,
                    &self.bindings_layout,
                    button,
                    pos,
                    &modifiers,
                    pressed,
                )),
                egui::Event::PointerMoved(pos) => {
                    input_actions = process_mouse_move(
                        state,
                        layout,
                        self.backend,
                        pos,
                        &modifiers,
                    )
                },
                _ => {},
            };

            for action in input_actions {
                match action {
                    InputAction::BackendCall(cmd) => {
                        self.backend.process_command(cmd);
                    },
                    InputAction::WriteToClipboard(data) => {
                        layout.ctx.copy_text(data);
                        state.copied_notice = true;
                    },
                    InputAction::Ignore => {},
                }
            }
        }

        self
    }

    fn show(
        self,
        state: &mut TerminalViewState,
        layout: &Response,
        painter: &Painter,
    ) {
        let content = self.backend.sync();
        let layout_min = layout.rect.min;
        let layout_max = layout.rect.max;
        let cell_height = content.terminal_size.cell_height as f32;
        let cell_width = content.terminal_size.cell_width as f32;
        let global_bg =
            self.theme.get_color(Color::Named(NamedColor::Background));

        let mut shapes = vec![Shape::Rect(RectShape::filled(
            Rect::from_min_max(layout_min, layout_max),
            CornerRadius::ZERO,
            global_bg,
        ))];

        for indexed in content.grid.display_iter() {
            let flags = indexed.cell.flags;
            let is_wide_char_spacer =
                flags.contains(cell::Flags::WIDE_CHAR_SPACER);
            if is_wide_char_spacer {
                continue;
            }

            let is_app_cursor_mode =
                content.terminal_mode.contains(TermMode::APP_CURSOR);
            let is_wide_char = flags.contains(cell::Flags::WIDE_CHAR);
            let is_inverse = flags.contains(cell::Flags::INVERSE);
            let is_dim =
                flags.intersects(cell::Flags::DIM | cell::Flags::DIM_BOLD);
            let is_selected = content
                .selectable_range
                .is_some_and(|r| r.contains(indexed.point));
            let is_hovered_hyperling =
                content.hovered_hyperlink.as_ref().is_some_and(|r| {
                    r.contains(&indexed.point)
                        && r.contains(&state.current_mouse_position_on_grid)
                });
            // 查找命中高亮：用独立配色，避免与用户选区混淆。
            let is_search_hit = content
                .search_hit
                .is_some_and(|r| r.contains(indexed.point));

            let x = layout_min.x + (cell_width * indexed.point.column.0 as f32);
            let line_num =
                indexed.point.line.0 + content.grid.display_offset() as i32;
            let y = layout_min.y + (cell_height * line_num as f32);

            let mut fg = self.theme.get_color(indexed.fg);
            let mut bg = self.theme.get_color(indexed.bg);
            let cell_width = if is_wide_char {
                cell_width * 2.0
            } else {
                cell_width
            };

            if is_dim {
                fg = fg.linear_multiply(0.7);
            }

            if is_inverse || is_selected {
                std::mem::swap(&mut fg, &mut bg);
            }

            // 查找命中：不改前后景，只在格子上盖一层半透明高亮，
            // 这样即使命中在彩色文本上也能看清原色。
            if is_search_hit {
                shapes.push(Shape::Rect(RectShape::filled(
                    Rect::from_min_size(
                        Pos2::new(x, y),
                        Vec2::new(cell_width + 1.0, cell_height + 1.0),
                    ),
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(255, 200, 80, 90),
                )));
            }

            if global_bg != bg {
                shapes.push(Shape::Rect(RectShape::filled(
                    Rect::from_min_size(
                        Pos2::new(x, y),
                        // + 1.0 is to fill grid border
                        Vec2::new(cell_width + 1., cell_height + 1.),
                    ),
                    CornerRadius::ZERO,
                    bg,
                )));
            }

            // Handle hovered hyperlink underline
            if is_hovered_hyperling {
                let underline_height = y + cell_height;
                shapes.push(Shape::LineSegment {
                    points: [
                        Pos2::new(x, underline_height),
                        Pos2::new(x + cell_width, underline_height),
                    ],
                    stroke: Stroke::new(cell_height * 0.15, fg).into(),
                });
            }

            // Handle cursor rendering
            if content.grid.cursor.point == indexed.point {
                let cursor_color = self.theme.get_color(content.cursor.fg);
                shapes.push(Shape::Rect(RectShape::filled(
                    Rect::from_min_size(
                        Pos2::new(x, y),
                        Vec2::new(cell_width, cell_height),
                    ),
                    CornerRadius::default(),
                    cursor_color,
                )));
            }

            // Draw text content
            if indexed.c != ' ' && indexed.c != '\t' {
                if content.grid.cursor.point == indexed.point
                    && is_app_cursor_mode
                {
                    std::mem::swap(&mut fg, &mut bg);
                }

                shapes.push(Shape::text(
                    &painter.fonts(|c| c.clone()),
                    Pos2 {
                        x: x + (cell_width / 2.0),
                        y,
                    },
                    Align2::CENTER_TOP,
                    indexed.c,
                    self.font.font_type(),
                    fg,
                ));
            }
        }

        painter.extend(shapes);
    }
}

/// 处理输入法事件。
///
/// - `Commit`：用户选词上屏，把文本写入 PTY（等价于键盘输入）。
/// - `Preedit`：正在拼写，尚未上屏，只更新本地状态用于界面提示，不能写入 PTY。
/// - `Enabled` / `Disabled`：清理预编辑状态即可。
///
/// 这是中文输入的关键路径：egui 不会为 IME 上屏的字符再发一次 `Event::Text`，
/// 只发 `Event::Ime(ImeEvent::Commit)`。
fn process_ime_event(
    ime: egui::ImeEvent,
    backend: &TerminalBackend,
    preedit: &mut String,
) -> InputAction {
    match ime {
        egui::ImeEvent::Commit(text) => {
            preedit.clear();
            if text.is_empty() {
                InputAction::Ignore
            } else {
                let _ = backend;
                InputAction::BackendCall(BackendCommand::Write(text.into_bytes()))
            }
        },
        egui::ImeEvent::Preedit(text) => {
            *preedit = text;
            InputAction::Ignore
        },
        egui::ImeEvent::Enabled | egui::ImeEvent::Disabled => {
            preedit.clear();
            InputAction::Ignore
        },
    }
}

fn process_keyboard_event(
    event: egui::Event,
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
    modifiers: Modifiers,
) -> InputAction {
    match event {
        egui::Event::Text(text) => {
            process_text_event(&text, modifiers, backend, bindings_layout)
        },
        // Ctrl+V / Ctrl+Shift+V 都直接粘贴（Windows 终端习惯）。
        // 具体归一化与 bracketed paste 处理见 `process_paste_event`。
        egui::Event::Paste(text) => process_paste_event(&text, backend),
        // 有选中内容时 Ctrl+C 复制；没有选中时发送 ^C 中断程序。
        egui::Event::Copy => {
            let content = backend.selectable_content();
            if content.is_empty() {
                InputAction::BackendCall(BackendCommand::Write([0x3].to_vec()))
            } else {
                InputAction::WriteToClipboard(content)
            }
        },
        // Ctrl+X：终端没有"剪切"的概念，但 egui-winit 会把它截获成 Event::Cut，
        // 不处理就落到 `_ => Ignore` 被静默吞掉，导致原本该发出的 ^X 丢失。
        egui::Event::Cut => {
            InputAction::BackendCall(BackendCommand::Write([0x18].to_vec()))
        },
        egui::Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } => process_keyboard_key(
            backend,
            bindings_layout,
            key,
            modifiers,
            pressed,
        ),
        _ => InputAction::Ignore,
    }
}

fn process_text_event(
    text: &str,
    modifiers: Modifiers,
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
) -> InputAction {
    if let Some(key) = Key::from_name(text) {
        if bindings_layout.get_action(
            InputKind::KeyCode(key),
            modifiers,
            backend.last_content().terminal_mode,
        ) == BindingAction::Ignore
        {
            InputAction::BackendCall(BackendCommand::Write(
                text.as_bytes().to_vec(),
            ))
        } else {
            InputAction::Ignore
        }
    } else {
        InputAction::BackendCall(BackendCommand::Write(
            text.as_bytes().to_vec(),
        ))
    }
}

/// 把剪贴板文本整理成终端能正确接收的字节流。
///
/// 两个必须的处理：
///
/// 1. **换行归一化**：PTY 里的 `\n`（LF）只负责下移一行、不回到行首，
///    直接写入多行文本会让每一行相对上一行右偏一格。必须转成 `\r\n`。
///    egui-winit 已经做过一次 `\r\n` → `\n`，所以这里只需 `\n` → `\r\n`。
///
/// 2. **bracketed paste**：程序（vim / less / htop 等）启用该模式时，
///    粘贴内容要用 `\x1b[200~` … `\x1b[201~` 包起来，它才知道这是粘贴
///    而不是逐字按键，否则会触发自动缩进、自动补全之类的副作用。
///
/// 右键菜单的「粘贴」也走这里，保证两条路径行为一致。
pub fn paste_payload(text: &str, bracketed: bool) -> Vec<u8> {
    if text.is_empty() {
        return Vec::new();
    }

    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");

    let mut payload = String::with_capacity(normalized.len() + 12);
    if bracketed {
        payload.push_str("\x1b[200~");
        payload.push_str(&normalized);
        payload.push_str("\x1b[201~");
    } else {
        payload.push_str(&normalized);
    }

    payload.into_bytes()
}

fn process_paste_event(text: &str, backend: &TerminalBackend) -> InputAction {
    let bracketed = backend
        .last_content()
        .terminal_mode
        .contains(TermMode::BRACKETED_PASTE);

    let payload = paste_payload(text, bracketed);
    if payload.is_empty() {
        return InputAction::Ignore;
    }
    InputAction::BackendCall(BackendCommand::Write(payload))
}

fn process_keyboard_key(
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
    key: Key,
    modifiers: Modifiers,
    pressed: bool,
) -> InputAction {
    if !pressed {
        return InputAction::Ignore;
    }

    let terminal_mode = backend.last_content().terminal_mode;
    let binding_action = bindings_layout.get_action(
        InputKind::KeyCode(key),
        modifiers,
        terminal_mode,
    );

    match binding_action {
        BindingAction::Char(c) => {
            let mut buf = [0, 0, 0, 0];
            let str = c.encode_utf8(&mut buf);
            InputAction::BackendCall(BackendCommand::Write(
                str.as_bytes().to_vec(),
            ))
        },
        BindingAction::Esc(seq) => InputAction::BackendCall(
            BackendCommand::Write(seq.as_bytes().to_vec()),
        ),
        _ => InputAction::Ignore,
    }
}

fn process_mouse_wheel(
    state: &mut TerminalViewState,
    font_size: f32,
    unit: MouseWheelUnit,
    delta: Vec2,
) -> InputAction {
    match unit {
        MouseWheelUnit::Line => {
            let lines = delta.y.signum() * delta.y.abs().ceil();
            InputAction::BackendCall(BackendCommand::Scroll(lines as i32))
        },
        MouseWheelUnit::Point => {
            state.scroll_pixels -= delta.y;
            let lines = (state.scroll_pixels / font_size).trunc();
            state.scroll_pixels %= font_size;
            if lines != 0.0 {
                InputAction::BackendCall(BackendCommand::Scroll(-lines as i32))
            } else {
                InputAction::Ignore
            }
        },
        MouseWheelUnit::Page => InputAction::Ignore,
    }
}

fn process_button_click(
    state: &mut TerminalViewState,
    layout: &Response,
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
    button: PointerButton,
    position: Pos2,
    modifiers: &Modifiers,
    pressed: bool,
) -> InputAction {
    match button {
        PointerButton::Primary => process_left_button(
            state,
            layout,
            backend,
            bindings_layout,
            position,
            modifiers,
            pressed,
        ),
        _ => InputAction::Ignore,
    }
}

fn process_left_button(
    state: &mut TerminalViewState,
    layout: &Response,
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
    position: Pos2,
    modifiers: &Modifiers,
    pressed: bool,
) -> InputAction {
    let terminal_mode = backend.last_content().terminal_mode;
    if terminal_mode.intersects(TermMode::MOUSE_MODE) {
        InputAction::BackendCall(BackendCommand::MouseReport(
            MouseButton::LeftButton,
            *modifiers,
            state.current_mouse_position_on_grid,
            pressed,
        ))
    } else if pressed {
        process_left_button_pressed(state, layout, position, modifiers)
    } else {
        process_left_button_released(
            state,
            layout,
            backend,
            bindings_layout,
            position,
            modifiers,
        )
    }
}

fn process_left_button_pressed(
    state: &mut TerminalViewState,
    layout: &Response,
    position: Pos2,
    modifiers: &Modifiers,
) -> InputAction {
    state.is_dragged = true;
    state.selection_started = false;
    state.press_position = Some(position);

    // 双击选词、三击选整行必须在按下时就建好选区；普通单击则先不动选区，
    // 否则"点一下就把刚拖好的选区清掉"——用户想复制的内容还没按 Ctrl+C 就没了。
    if layout.double_clicked() || layout.triple_clicked() || modifiers.alt {
        state.selection_started = true;
        InputAction::BackendCall(build_start_select_command(layout, position, modifiers))
    } else {
        InputAction::Ignore
    }
}

fn process_left_button_released(
    state: &mut TerminalViewState,
    layout: &Response,
    backend: &TerminalBackend,
    bindings_layout: &BindingsLayout,
    _position: Pos2,
    modifiers: &Modifiers,
) -> InputAction {
    state.is_dragged = false;
    state.selection_started = false;
    state.press_position = None;

    // 双击/三击在按下时已经建好选区，这里不再重建，否则会把
    // 刚落定的整词/整行选区又覆盖回单点选区。
    if layout.double_clicked() || layout.triple_clicked() {
        return InputAction::Ignore;
    }

    // 纯单击没有建选区（见 process_left_button_pressed），已有选区因此得以保留；
    // 这里只负责判断是不是点在超链接上。
    let terminal_content = backend.last_content();
    let binding_action = bindings_layout.get_action(
        InputKind::Mouse(PointerButton::Primary),
        *modifiers,
        terminal_content.terminal_mode,
    );

    if binding_action == BindingAction::LinkOpen {
        InputAction::BackendCall(BackendCommand::ProcessLink(
            LinkAction::Open,
            state.current_mouse_position_on_grid,
        ))
    } else {
        InputAction::Ignore
    }
}

fn build_start_select_command(
    layout: &Response,
    cursor_position: Pos2,
    modifiers: &Modifiers,
) -> BackendCommand {
    // Alt+拖拽是块选择，Shift+拖拽是扩展选区，双击选词，三击选整行。
    // 顺序有讲究：块选择的优先级最高，因为它是用户明确按下的修饰键。
    let selection_type = if modifiers.alt {
        SelectionType::Block
    } else if layout.double_clicked() {
        SelectionType::Semantic
    } else if layout.triple_clicked() {
        SelectionType::Lines
    } else {
        SelectionType::Simple
    };

    BackendCommand::SelectStart(
        selection_type,
        cursor_position.x - layout.rect.min.x,
        cursor_position.y - layout.rect.min.y,
    )
}

fn process_mouse_move(
    state: &mut TerminalViewState,
    layout: &Response,
    backend: &TerminalBackend,
    position: Pos2,
    modifiers: &Modifiers,
) -> Vec<InputAction> {
    let terminal_content = backend.last_content();
    let cursor_x = position.x - layout.rect.min.x;
    let cursor_y = position.y - layout.rect.min.y;
    state.current_mouse_position_on_grid = TerminalBackend::selection_point(
        cursor_x,
        cursor_y,
        &terminal_content.terminal_size,
        terminal_content.grid.display_offset(),
    );

    let mut actions = vec![];
    // Handle command or selection update based on terminal mode and modifiers
    if state.is_dragged {
        let terminal_mode = terminal_content.terminal_mode;

        // 单击不该建选区，只有指针真的移动了一段距离才开始拖选。
        // 阈值取 4px：小于这个距离的抖动（触控板/高 DPI 鼠标常见）不算拖动。
        if !state.selection_started
            && !terminal_mode.intersects(TermMode::MOUSE_MODE)
            && state
                .press_position
                .is_some_and(|p| p.distance(position) >= DRAG_THRESHOLD)
        {
            state.selection_started = true;
            // 从按下点开始建选区，而不是从当前位置——否则会丢掉起手那一小段。
            if let Some(p) = state.press_position {
                actions.push(InputAction::BackendCall(
                    build_start_select_command(layout, p, modifiers),
                ));
            }
        }

        // 还没有真正开始拖选时不发 SelectUpdate，否则会把选区重置成单点。
        // 注意不能 `return`——那样会跳过后面的链接悬停检测。
        if state.selection_started {
            let cmd = if terminal_mode.contains(TermMode::MOUSE_MOTION)
                && modifiers.is_none()
            {
                InputAction::BackendCall(BackendCommand::MouseReport(
                    MouseButton::LeftMove,
                    *modifiers,
                    state.current_mouse_position_on_grid,
                    true,
                ))
            } else {
                InputAction::BackendCall(BackendCommand::SelectUpdate(
                    cursor_x, cursor_y,
                ))
            };

            actions.push(cmd);
        }
    }

    // Handle link hover if applicable
    if modifiers.command_only() {
        actions.push(InputAction::BackendCall(BackendCommand::ProcessLink(
            LinkAction::Hover,
            state.current_mouse_position_on_grid,
        )));
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::paste_payload;

    /// 单行文本原样写入，不应被加上多余的回车。
    #[test]
    fn paste_single_line_is_untouched() {
        assert_eq!(paste_payload("ls -la", false), b"ls -la".to_vec());
    }

    /// 多行文本的每个换行都必须变成 CRLF。
    ///
    /// 这是「粘贴多行后每行往右偏一格」的根因：PTY 里 LF 只下移不回行首。
    #[test]
    fn paste_multiline_converts_lf_to_crlf() {
        let out = paste_payload("a\nb\nc", false);
        assert_eq!(out, b"a\r\nb\r\nc".to_vec());
    }

    /// 已经带 CRLF 的文本不应变成 CRCRLF。
    #[test]
    fn paste_crlf_is_not_doubled() {
        let out = paste_payload("a\r\nb", false);
        assert_eq!(out, b"a\r\nb".to_vec());
    }

    /// 启用 bracketed paste 时必须加上起止标记，否则 vim 会当成逐字输入。
    #[test]
    fn paste_bracketed_wraps_payload() {
        let out = paste_payload("echo hi", true);
        let expected = b"\x1b[200~echo hi\x1b[201~".to_vec();
        assert_eq!(out, expected);
    }

    /// bracketed paste 下的多行同样要做 CRLF 转换，且标记在最外层。
    #[test]
    fn paste_bracketed_multiline_keeps_crlf_inside_markers() {
        let out = paste_payload("a\nb", true);
        let expected = b"\x1b[200~a\r\nb\x1b[201~".to_vec();
        assert_eq!(out, expected);
    }

    /// 空文本不产生任何字节，避免往终端里塞空写入。
    #[test]
    fn paste_empty_yields_nothing() {
        assert!(paste_payload("", false).is_empty());
        assert!(paste_payload("", true).is_empty());
    }
}

#[cfg(test)]
mod paste_roundtrip_tests {
    use super::paste_payload;

    /// 模拟完整链路：Windows 剪贴板的 CRLF
    /// → egui-winit 归一化成 LF → 我们的 paste_payload 再转回 CRLF。
    ///
    /// 终端最终收到的必须还是每个换行一个 CRLF，不能变成 CRCRLF，
    /// 也不能退化成裸 LF（那会让每行往右偏一格）。
    #[test]
    fn windows_clipboard_survives_the_full_roundtrip() {
        let from_windows = "echo A\r\necho B\r\necho C";
        // egui-winit 做的事（见 egui-winit-0.31.1/src/lib.rs:775）
        let after_winit = from_windows.replace("\r\n", "\n");
        assert_eq!(after_winit, "echo A\necho B\necho C");

        let payload = paste_payload(&after_winit, false);
        let text = String::from_utf8(payload).expect("valid utf8");
        assert_eq!(text, "echo A\r\necho B\r\necho C");
        // 关键：不能出现 CRCRLF
        assert!(!text.contains("\r\r\n"));
    }

    /// 中文与多字节字符在换行转换中不能被破坏。
    #[test]
    fn paste_preserves_multibyte_text() {
        let out = paste_payload("中文第一行\n中文第二行", false);
        let text = String::from_utf8(out).expect("valid utf8");
        assert_eq!(text, "中文第一行\r\n中文第二行");
    }

    /// 末尾单个换行要被保留（用户可能就想粘一个空行）。
    #[test]
    fn paste_keeps_trailing_newline() {
        let out = paste_payload("cmd\n", false);
        assert_eq!(out, b"cmd\r\n".to_vec());
    }

    /// 只有换行时也要正常处理，不能 panic 或返回空。
    #[test]
    fn paste_only_newlines_is_handled() {
        let out = paste_payload("\n\n", false);
        assert_eq!(out, b"\r\n\r\n".to_vec());
    }
}
