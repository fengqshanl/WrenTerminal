//! Vendored from egui_term 0.1.0 (MIT, Copyright Ilya Shvyryalkin).
//! 修改：修复 PTY 事件线程在会话关闭后 panic / 空转的问题。

pub mod settings;

use crate::types::Size;
use alacritty_terminal::event::{
    Event, EventListener, Notify, OnResize, WindowSize,
};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{
    Selection, SelectionRange, SelectionType as AlacrittySelectionType,
};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{
    self, cell::Cell, test::TermSize, viewport_to_point, Term, TermMode,
};
use alacritty_terminal::{tty, Grid};
use egui::Modifiers;
pub use settings::BackendSettings;
use std::borrow::Cow;
use std::cmp::min;
use std::io::Result;
use std::ops::{Index, RangeInclusive};
use std::sync::mpsc::Sender;
use std::sync::{mpsc, Arc};

pub type TerminalMode = TermMode;
pub type PtyEvent = Event;
pub type SelectionType = AlacrittySelectionType;

#[derive(Debug, Clone)]
pub enum BackendCommand {
    Write(Vec<u8>),
    Scroll(i32),
    Resize(Size, Size),
    SelectStart(SelectionType, f32, f32),
    SelectUpdate(f32, f32),
    ProcessLink(LinkAction, Point),
    MouseReport(MouseButton, Modifiers, Point, bool),
    /// 把视图滚动到指定的绝对行（负数表示历史区），用于查找命中定位。
    ScrollToLine(i32),
    /// 选中一段区域（查找命中项高亮）。
    SelectRange(Point, Point),
    /// 全选：从回滚缓冲最顶行第一列选到光标所在行末尾。
    SelectAll,
    /// 清空选区（右键菜单「清屏」后，以及 Esc 取消选择时使用）。
    ClearSelection,
}

#[derive(Debug, Clone)]
pub enum MouseMode {
    Sgr,
    Normal(bool),
}

impl From<TermMode> for MouseMode {
    fn from(term_mode: TermMode) -> Self {
        if term_mode.contains(TermMode::SGR_MOUSE) {
            MouseMode::Sgr
        } else if term_mode.contains(TermMode::UTF8_MOUSE) {
            MouseMode::Normal(true)
        } else {
            MouseMode::Normal(false)
        }
    }
}

#[derive(Debug, Clone)]
pub enum MouseButton {
    LeftButton = 0,
    MiddleButton = 1,
    RightButton = 2,
    LeftMove = 32,
    MiddleMove = 33,
    RightMove = 34,
    NoneMove = 35,
    ScrollUp = 64,
    ScrollDown = 65,
    Other = 99,
}

#[derive(Debug, Clone)]
pub enum LinkAction {
    Clear,
    Hover,
    Open,
}

#[derive(Clone, Copy, Debug)]
pub struct TerminalSize {
    pub cell_width: u16,
    pub cell_height: u16,
    num_cols: u16,
    num_lines: u16,
    layout_size: Size,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            cell_width: 1,
            cell_height: 1,
            num_cols: 80,
            num_lines: 50,
            layout_size: Size::default(),
        }
    }
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.num_lines as usize
    }

    fn columns(&self) -> usize {
        self.num_cols as usize
    }

    fn last_column(&self) -> Column {
        Column(self.num_cols as usize - 1)
    }

    fn bottommost_line(&self) -> Line {
        Line(self.num_lines as i32 - 1)
    }
}

impl TerminalSize {
    pub fn cols(&self) -> u16 {
        self.num_cols
    }

    pub fn lines(&self) -> u16 {
        self.num_lines
    }
}

impl From<TerminalSize> for WindowSize {
    fn from(size: TerminalSize) -> Self {
        Self {
            num_lines: size.num_lines,
            num_cols: size.num_cols,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        }
    }
}

pub struct TerminalBackend {
    pub id: u64,
    /// 链接识别正则。构造失败时为 None（仅关闭链接识别，不影响终端本身）。
    pub url_regex: Option<RegexSearch>,
    term: Arc<FairMutex<Term<EventProxy>>>,
    size: TerminalSize,
    notifier: Notifier,
    last_content: RenderableContent,
}

impl TerminalBackend {
    pub fn new(
        id: u64,
        app_context: egui::Context,
        pty_event_proxy_sender: Sender<(u64, PtyEvent)>,
        settings: BackendSettings,
    ) -> Result<Self> {
        let pty_config = tty::Options {
            shell: Some(tty::Shell::new(settings.shell, settings.args)),
            working_directory: settings.working_directory,
            ..tty::Options::default()
        };
        let config = term::Config {
            // 回滚行数来自配置；原先用 default() 固定 10000 行，用户无法调整。
            scrolling_history: settings.scrolling_history,
            ..term::Config::default()
        };
        let terminal_size = TerminalSize::default();
        let pty = tty::new(&pty_config, terminal_size.into(), id)?;
        let (event_sender, event_receiver) = mpsc::channel();
        let event_proxy = EventProxy(event_sender);
        let mut term = Term::new(config, &terminal_size, event_proxy.clone());
        let initial_content = RenderableContent {
            grid: term.grid().clone(),
            selectable_range: None,
            search_hit: None,
            terminal_mode: *term.mode(),
            terminal_size,
            cursor: term.grid_mut().cursor_cell().clone(),
            hovered_hyperlink: None,
        };
        let term = Arc::new(FairMutex::new(term));
        let pty_event_loop =
            EventLoop::new(term.clone(), event_proxy, pty, false, false)?;
        let notifier = Notifier(pty_event_loop.channel());
        // 链接识别用的正则；即使将来正则写法有误，也只是关闭链接识别，
        // 不应该让整个终端会话创建失败。
        let url_regex = match RegexSearch::new(r#"(ipfs:|ipns:|magnet:|mailto:|gemini://|gopher://|https://|http://|news:|file://|git://|ssh:|ftp://)[^\u{0000}-\u{001F}\u{007F}-\u{009F}<>"\s{-}\^⟨⟩`]+"#) {
            Ok(re) => Some(re),
            Err(e) => {
                crate::config::log(&format!("链接识别正则初始化失败，已禁用超链接: {e}"));
                None
            }
        };
        let _pty_event_loop_thread = pty_event_loop.spawn();
        let _pty_event_subscription = std::thread::Builder::new()
            .name(format!("pty_event_subscription_{}", id))
            .spawn(move || {
                // 原实现有两个问题：接收端断开后 `if let Ok` 会空转占满 CPU；
                // 应用关闭标签、丢弃事件接收端时 send 失败会 panic。
                // 这里让两种情况都安静地退出。
                // 整段再包一层 catch_unwind：单个会话的事件线程异常不应波及其它标签页。
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    while let Ok(event) = event_receiver.recv() {
                        let is_exit = matches!(event, Event::Exit);
                        if pty_event_proxy_sender.send((id, event)).is_err() {
                            break;
                        }
                        app_context.request_repaint();
                        if is_exit {
                            break;
                        }
                    }
                }));
                if outcome.is_err() {
                    crate::config::log(&format!(
                        "终端事件订阅线程异常退出（id={id}），该会话可能已断开"
                    ));
                }
            })?;

        Ok(Self {
            id,
            url_regex,
            term: term.clone(),
            size: terminal_size,
            notifier,
            last_content: initial_content,
        })
    }

    /// 当前终端行列数，供 CSI 18 t 等尺寸查询使用。
    pub fn size(&self) -> TerminalSize {
        self.size
    }

    /// 返回 (当前回滚位置, 可回滚的总行数)。位置 0 表示停在最底部。
    pub fn scroll_state(&self) -> (usize, usize) {
        let term = self.term.lock();
        (term.grid().display_offset(), term.grid().history_size())
    }

    pub fn process_command(&mut self, cmd: BackendCommand) {        let term = self.term.clone();
        let mut term = term.lock();
        match cmd {
            BackendCommand::Write(input) => {
                self.write(input);
                term.scroll_display(Scroll::Bottom);
            },
            BackendCommand::Scroll(delta) => {
                self.scroll(&mut term, delta);
            },
            BackendCommand::Resize(layout_size, font_size) => {
                self.resize(&mut term, layout_size, font_size);
            },
            BackendCommand::SelectStart(selection_type, x, y) => {
                self.start_selection(&mut term, selection_type, x, y);
            },
            BackendCommand::SelectUpdate(x, y) => {
                self.update_selection(&mut term, x, y);
            },
            BackendCommand::ProcessLink(link_action, point) => {
                self.process_link_action(&term, link_action, point);
            },
            BackendCommand::MouseReport(button, modifiers, point, pressed) => {
                self.process_mouse_report(button, modifiers, point, pressed);
            },
            BackendCommand::ScrollToLine(line) => {
                // display_offset 是「向上回滚的行数」，line 是负数的历史行号，
                // 两者互为相反数。夹紧交给 scroll_display。
                let target = (-line).max(0);
                term.grid_mut().scroll_display(Scroll::Top);
                // 先到底部再上滚到目标行，避免中间态越界。
                term.grid_mut().scroll_display(Scroll::Bottom);
                term.grid_mut().scroll_display(Scroll::Delta(target));
            },
            BackendCommand::SelectRange(start, end) => {
                // 查找命中只做高亮，复用选区渲染但存放在独立字段，
                // 避免覆盖用户手动拖选的内容（否则 Ctrl+C 会复制查找词）。
                let (start, end) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                self.last_content.search_hit =
                    Some(SelectionRange::new(start, end, false));
            },
            BackendCommand::SelectAll => {
                // 从缓冲区最顶行（含回滚历史）选到最底行最后一列，
                // 用 bottommost_line 而非 screen_lines，历史区才会一起被选中。
                let top = term.topmost_line();
                let bottom = term.grid().bottommost_line();
                let start = Point::new(top, Column(0));
                let end = Point::new(bottom, term.grid().last_column());
                term.selection = Some(Selection::new(
                    SelectionType::Simple,
                    start,
                    Side::Right,
                ));
                // Selection::new 只记住起点，终点要靠 update 推过去。
                if let Some(ref mut sel) = term.selection {
                    sel.update(end, Side::Right);
                }
            },
            BackendCommand::ClearSelection => {
                term.selection = None;
                self.last_content.search_hit = None;
            },
        };
    }

    pub fn selection_point(
        x: f32,
        y: f32,
        terminal_size: &TerminalSize,
        display_offset: usize,
    ) -> Point {
        let col = (x as usize) / (terminal_size.cell_width as usize);
        let col = min(Column(col), Column(terminal_size.num_cols as usize - 1));

        let line = (y as usize) / (terminal_size.cell_height as usize);
        let line = min(line, terminal_size.num_lines as usize - 1);

        viewport_to_point(display_offset, Point::new(line, col))
    }

    /// 是否已有非空选区。
    ///
    /// 右键菜单需要据此决定「复制」是否可点，逐字符拼一遍太浪费。
    pub fn has_selection(&self) -> bool {
        self.last_content()
            .selectable_range
            .is_some_and(|r| r.start != r.end)
    }

    /// 把选区内的格子拼成文本。
    ///
    /// 抽成独立函数是为了可测：这里同时处理三件容易出错的事——
    /// 行间插入 `\n`、裁掉等宽格子带来的行尾填充空格、跳过宽字符占位格
    /// （否则中文会被复制两遍）。
    fn join_selection_cells<I>(cells: I) -> String
    where
        I: Iterator<Item = (i32, char, bool)>,
    {
        let mut result = String::new();
        let mut line_text = String::new();
        let mut current_line: Option<i32> = None;

        for (line, ch, is_wide_spacer) in cells {
            if current_line.is_some() && current_line != Some(line) {
                result.push_str(line_text.trim_end());
                result.push('\n');
                line_text.clear();
            }
            current_line = Some(line);
            if !is_wide_spacer {
                line_text.push(ch);
            }
        }
        result.push_str(line_text.trim_end());
        result
    }

    pub fn selectable_content(&self) -> String {
        let content = self.last_content();
        let Some(range) = content.selectable_range else {
            return String::new();
        };

        // 必须从选区起点开始遍历，不能用 display_iter()。
        // display_iter() 只覆盖当前视口的 screen_lines 行，当选区延伸到
        // 回滚历史区（或跨屏拖选）时，视口之外的部分会被整段丢弃，
        // 表现为"拖选一大段只复制到一小部分"。
        let cells = content
            .grid
            .iter_from(range.start)
            .take_while(move |indexed| indexed.point <= range.end)
            .filter(move |indexed| range.contains(indexed.point))
            .map(|indexed| {
                let is_wide_spacer = indexed
                    .cell
                    .flags
                    .contains(term::cell::Flags::WIDE_CHAR_SPACER);
                (indexed.point.line.0, indexed.c, is_wide_spacer)
            });

        Self::join_selection_cells(cells)
    }

    pub fn sync(&mut self) -> &RenderableContent {
        let term = self.term.clone();
        let mut terminal = term.lock();
        let selectable_range = match &terminal.selection {
            Some(s) => s.to_range(&terminal),
            None => None,
        };
        // 查找命中区域已随命令写入 last_content，这里只重新计算坐标随滚动变化的部分。
        let search_hit = self.last_content.search_hit;

        let cursor = terminal.grid_mut().cursor_cell().clone();
        self.last_content.grid = terminal.grid().clone();
        self.last_content.selectable_range = selectable_range;
        self.last_content.search_hit = search_hit;
        self.last_content.cursor = cursor.clone();
        self.last_content.terminal_mode = *terminal.mode();
        self.last_content.terminal_size = self.size;
        self.last_content()
    }

    pub fn last_content(&self) -> &RenderableContent {
        &self.last_content
    }

    /// 在回滚缓冲 + 可视区域内查找 `query`，返回所有命中（按行从上到下）。
    ///
    /// `case_sensitive` 为 false 时按 Unicode 小写比较。空查询返回空列表。
    pub fn find_all(&self, query: &str, case_sensitive: bool) -> Vec<SelectionRange> {
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        // 大小写折叠只对单字符映射安全；这里按字符逐个折叠，
        // 保证 `İ` 之类的多字节字符也能正确比较而不会 panic。
        let needle: Vec<char> = if case_sensitive {
            query.chars().collect()
        } else {
            query
                .chars()
                .flat_map(|c| c.to_lowercase().collect::<Vec<_>>())
                .collect()
        };
        if needle.is_empty() {
            return hits;
        }

        let term = self.term.lock();
        let grid = term.grid();
        let lines = grid.screen_lines() as i32;
        let cols = grid.columns();
        if cols == 0 {
            return hits;
        }
        let top = -(grid.history_size() as i32);
        let bottom = lines - 1;

        // 整行拼成一个字符串再匹配，避免在网格里手写状态机。
        for line in top..=bottom {
            let row = &grid[Line(line)];
            let mut text: Vec<char> = Vec::with_capacity(cols);
            for col in 0..cols {
                let c = row[Column(col)].c;
                text.push(if case_sensitive {
                    c
                } else {
                    c.to_lowercase().next().unwrap_or(c)
                });
            }
            // 朴素子串匹配：终端查找的关键词通常很短，KMP 的收益可以忽略。
            if needle.len() > text.len() {
                continue;
            }
            for start in 0..=(text.len() - needle.len()) {
                if text[start..start + needle.len()] == needle[..] {
                    hits.push(SelectionRange::new(
                        Point::new(Line(line), Column(start)),
                        Point::new(Line(line), Column(start + needle.len() - 1)),
                        false,
                    ));
                }
            }
            // 命中过多时截断，避免超长历史配合短查询把 UI 卡住。
            if hits.len() >= 2000 {
                break;
            }
        }
        hits
    }

    /// 清除查找高亮。
    pub fn clear_search_hit(&mut self) {
        self.last_content.search_hit = None;
    }

    fn process_link_action(
        &mut self,
        terminal: &Term<EventProxy>,
        link_action: LinkAction,
        point: Point,
    ) {
        match link_action {
            LinkAction::Hover => {
                self.last_content.hovered_hyperlink = match self.url_regex.clone() {
                    Some(mut regex) => self.regex_match_at(terminal, point, &mut regex),
                    None => None,
                };
            },
            LinkAction::Clear => {
                self.last_content.hovered_hyperlink = None;
            },
            LinkAction::Open => {
                self.open_link();
            },
        };
    }

    fn open_link(&self) {
        if let Some(range) = &self.last_content.hovered_hyperlink {
            let start = range.start();
            let end = range.end();

            let mut url = String::from(self.last_content.grid.index(*start).c);
            for indexed in self.last_content.grid.iter_from(*start) {
                url.push(indexed.c);
                if indexed.point == *end {
                    break;
                }
            }

            // 打不开链接（系统未注册处理程序、权限不足等）时只记录日志，
            // 不能因为一次点击就让整个终端应用 panic 退出。
            if let Err(e) = open::that(&url) {
                crate::config::log(&format!("打开链接失败 {url}: {e}"));
            }
        }
    }

    fn process_mouse_report(
        &self,
        button: MouseButton,
        modifiers: Modifiers,
        point: Point,
        pressed: bool,
    ) {
        let mut mods = 0;
        if modifiers.contains(Modifiers::SHIFT) {
            mods += 4;
        }
        if modifiers.contains(Modifiers::ALT) {
            mods += 8;
        }
        if modifiers.contains(Modifiers::COMMAND) {
            mods += 16;
        }

        match MouseMode::from(self.last_content().terminal_mode) {
            MouseMode::Sgr => {
                self.sgr_mouse_report(point, button as u8 + mods, pressed)
            },
            MouseMode::Normal(is_utf8) => {
                if pressed {
                    self.normal_mouse_report(
                        point,
                        button as u8 + mods,
                        is_utf8,
                    )
                } else {
                    self.normal_mouse_report(point, 3 + mods, is_utf8)
                }
            },
        }
    }

    fn sgr_mouse_report(&self, point: Point, button: u8, pressed: bool) {
        let c = if pressed { 'M' } else { 'm' };

        let msg = format!(
            "\x1b[<{};{};{}{}",
            button,
            point.column + 1,
            point.line + 1,
            c
        );

        self.notifier.notify(msg.as_bytes().to_vec());
    }

    fn normal_mouse_report(&self, point: Point, button: u8, is_utf8: bool) {
        let Point { line, column } = point;
        let max_point = if is_utf8 { 2015 } else { 223 };

        if line >= max_point || column >= max_point {
            return;
        }

        let mut msg = vec![b'\x1b', b'[', b'M', 32 + button];

        let mouse_pos_encode = |pos: usize| -> Vec<u8> {
            let pos = 32 + 1 + pos;
            let first = 0xC0 + pos / 64;
            let second = 0x80 + (pos & 63);
            vec![first as u8, second as u8]
        };

        if is_utf8 && column >= Column(95) {
            msg.append(&mut mouse_pos_encode(column.0));
        } else {
            msg.push(32 + 1 + column.0 as u8);
        }

        if is_utf8 && line >= 95 {
            msg.append(&mut mouse_pos_encode(line.0 as usize));
        } else {
            msg.push(32 + 1 + line.0 as u8);
        }

        self.notifier.notify(msg);
    }

    fn start_selection(
        &mut self,
        terminal: &mut Term<EventProxy>,
        selection_type: SelectionType,
        x: f32,
        y: f32,
    ) {
        let location = Self::selection_point(
            x,
            y,
            &self.size,
            terminal.grid().display_offset(),
        );
        terminal.selection = Some(Selection::new(
            selection_type,
            location,
            self.selection_side(x),
        ));
    }

    fn update_selection(
        &mut self,
        terminal: &mut Term<EventProxy>,
        x: f32,
        y: f32,
    ) {
        let display_offset = terminal.grid().display_offset();
        if let Some(ref mut selection) = terminal.selection {
            let location =
                Self::selection_point(x, y, &self.size, display_offset);
            selection.update(location, self.selection_side(x));
        }
    }

    fn selection_side(&self, x: f32) -> Side {
        let cell_x = x as usize % self.size.cell_width as usize;
        let half_cell_width = (self.size.cell_width as f32 / 2.0) as usize;

        if cell_x > half_cell_width {
            Side::Right
        } else {
            Side::Left
        }
    }

    fn resize(
        &mut self,
        terminal: &mut Term<EventProxy>,
        layout_size: Size,
        font_size: Size,
    ) {
        if layout_size == self.size.layout_size
            && font_size.width as u16 == self.size.cell_width
            && font_size.height as u16 == self.size.cell_height
        {
            return;
        }

        let lines = (layout_size.height / font_size.height.floor()) as u16;
        let cols = (layout_size.width / font_size.width.floor()) as u16;
        if lines > 0 && cols > 0 {
            self.size = TerminalSize {
                layout_size,
                cell_height: font_size.height as u16,
                cell_width: font_size.width as u16,
                num_lines: lines,
                num_cols: cols,
            };

            self.notifier.on_resize(self.size.into());
            terminal.resize(TermSize::new(
                self.size.num_cols as usize,
                self.size.num_lines as usize,
            ));
        }
    }

    fn write<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.notifier.notify(input);
    }

    fn scroll(&mut self, terminal: &mut Term<EventProxy>, delta_value: i32) {
        if delta_value != 0 {
            let scroll = Scroll::Delta(delta_value);
            if terminal
                .mode()
                .contains(TermMode::ALTERNATE_SCROLL | TermMode::ALT_SCREEN)
            {
                let line_cmd = if delta_value > 0 { b'A' } else { b'B' };
                let mut content = vec![];

                for _ in 0..delta_value.abs() {
                    content.push(0x1b);
                    content.push(b'O');
                    content.push(line_cmd);
                }

                self.notifier.notify(content);
            } else {
                terminal.grid_mut().scroll_display(scroll);
            }
        }
    }

    /// Based on alacritty/src/display/hint.rs > regex_match_at
    /// Retrieve the match, if the specified point is inside the content matching the regex.
    fn regex_match_at(
        &self,
        terminal: &Term<EventProxy>,
        point: Point,
        regex: &mut RegexSearch,
    ) -> Option<Match> {
        let x = visible_regex_match_iter(terminal, regex)
            .find(|rm| rm.contains(&point));
        x
    }
}

/// Copied from alacritty/src/display/hint.rs:
/// Iterate over all visible regex matches.
fn visible_regex_match_iter<'a>(
    term: &'a Term<EventProxy>,
    regex: &'a mut RegexSearch,
) -> impl Iterator<Item = Match> + 'a {
    let viewport_start = Line(-(term.grid().display_offset() as i32));
    let viewport_end = viewport_start + term.bottommost_line();
    let mut start =
        term.line_search_left(Point::new(viewport_start, Column(0)));
    let mut end = term.line_search_right(Point::new(viewport_end, Column(0)));
    start.line = start.line.max(viewport_start - 100);
    end.line = end.line.min(viewport_end + 100);

    RegexIter::new(start, end, Direction::Right, term, regex)
        .skip_while(move |rm| rm.end().line < viewport_start)
        .take_while(move |rm| rm.start().line <= viewport_end)
}

pub struct RenderableContent {
    pub grid: Grid<Cell>,
    pub hovered_hyperlink: Option<RangeInclusive<Point>>,
    pub selectable_range: Option<SelectionRange>,
    /// 查找命中的区域（仅用于高亮，与用户选区互相独立）。
    pub search_hit: Option<SelectionRange>,
    pub cursor: Cell,
    pub terminal_mode: TermMode,
    pub terminal_size: TerminalSize,
}

impl Default for RenderableContent {
    fn default() -> Self {
        Self {
            grid: Grid::new(0, 0, 0),
            hovered_hyperlink: None,
            selectable_range: None,
            search_hit: None,
            cursor: Cell::default(),
            terminal_mode: TermMode::empty(),
            terminal_size: TerminalSize::default(),
        }
    }
}

impl Drop for TerminalBackend {
    fn drop(&mut self) {
        let _ = self.notifier.0.send(Msg::Shutdown);
    }
}

#[derive(Clone)]
pub struct EventProxy(mpsc::Sender<Event>);

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::TerminalBackend;

    /// 简单的辅助构造：把一条字符串铺成某一行，末尾补若干空格模拟等宽填充。
    fn row(line: i32, text: &str, pad: usize) -> Vec<(i32, char, bool)> {
        let mut v: Vec<_> = text.chars().map(|c| (line, c, false)).collect();
        v.extend(std::iter::repeat((line, ' ', false)).take(pad));
        v
    }

    /// 多行选区应逐行拼接，行间用单个 `\n`，且行尾填充空格被裁掉。
    #[test]
    fn join_selection_trims_trailing_padding() {
        let mut cells = row(0, "hello", 5);
        cells.extend(row(1, "world", 5));
        let out = TerminalBackend::join_selection_cells(cells.into_iter());
        assert_eq!(out, "hello\nworld");
    }

    /// 跨越多行（模拟跨屏/历史区选中）时每一行都不能丢。
    ///
    /// 这正是原实现用 display_iter 时丢掉视口外内容的回归点。
    #[test]
    fn join_selection_keeps_every_line_across_screens() {
        let mut cells = Vec::new();
        for line in 0..40 {
            cells.extend(row(line, &format!("L{line}"), 2));
        }
        let out = TerminalBackend::join_selection_cells(cells.into_iter());
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), 40, "40 行应全部保留");
        assert_eq!(lines[0], "L0");
        assert_eq!(lines[39], "L39");
    }

    /// 宽字符占位格要跳过，否则中文会被复制两遍。
    #[test]
    fn join_selection_skips_wide_char_spacers() {
        let cells = vec![
            (0, '中', false),
            (0, ' ', true), // 占位格
            (0, '文', false),
            (0, ' ', true), // 占位格
        ];
        let out = TerminalBackend::join_selection_cells(cells.into_iter());
        assert_eq!(out, "中文");
    }

    /// 纯空白行应变成空行，不残留空格。
    #[test]
    fn join_selection_blank_line_becomes_empty() {
        let mut cells = row(0, "abc", 0);
        cells.extend(row(1, "", 8));
        cells.extend(row(2, "def", 0));
        let out = TerminalBackend::join_selection_cells(cells.into_iter());
        assert_eq!(out, "abc\n\ndef");
    }
}
