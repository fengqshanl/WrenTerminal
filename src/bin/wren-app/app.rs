//! 应用状态、标签页生命周期与主循环。

use crate::backend::{BackendCommand, PtyEvent};
use crate::config::{self, AppConfig, SshProfile};
use crate::connect::{ConnectTab, SshForm, WslState};
use crate::session::{Session, SessionKind, SessionState};
use crate::stats::WslDistro;
use crate::theme::TerminalTheme;
use eframe::egui::{self, Key, Modifiers};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct WrenApp {
    pub ctx: egui::Context,
    pub cfg: AppConfig,
    pub sessions: Vec<Session>,
    pub active: usize,
    pub next_backend_id: u64,
    tx: mpsc::Sender<(u64, PtyEvent)>,
    rx: mpsc::Receiver<(u64, PtyEvent)>,

    pub focus_terminal: bool,
    pub details_open: bool,
    pub term_theme: TerminalTheme,

    pub connect_open: bool,
    pub connect_tab: ConnectTab,
    pub wsl_state: WslState,
    pub wsl_distros: Vec<WslDistro>,
    pub wsl_rx: Option<
        mpsc::Receiver<Result<Vec<WslDistro>, crate::stats::WslProbeError>>,
    >,
    pub ssh_form: SshForm,
    pub ssh_form_open: bool,
    pub editing_profile: Option<u64>,

    pub toast: Option<(String, Instant)>,
    /// 上一帧 UI 代码发生 panic 时的错误摘要，用于在顶部显示恢复横幅。
    pub crash_notice: Option<String>,

    // ---- 终端内查找（Ctrl+F）----
    /// 查找栏是否显示。
    pub find_open: bool,
    /// 当前查找关键词。
    pub find_query: String,
    /// 是否区分大小写。
    pub find_case_sensitive: bool,
    /// 每个标签的查找命中数量与当前定位（简单实现：只统计当前标签）。
    pub find_hits: usize,
    /// 当前定位到第几个命中（1-based，0 表示未定位）。
    pub find_current: usize,
    /// 上一次查找使用的 (关键词, 区分大小写)，用于判断缓存是否还有效。
    pub find_cache_key: Option<(String, bool)>,
    /// 缓存的命中区域。每帧重算全量命中会拖垮帧率，因此只在关键词变化时刷新。
    pub find_cache: Vec<alacritty_terminal::selection::SelectionRange>,
    /// 打开查找栏时请求一次输入框焦点；之后不再抢焦点，否则按钮点不动。
    pub find_focus_pending: bool,

    // ---- 设置面板（Ctrl+,）----
    pub settings_open: bool,

    // ---- 标签重命名（F2）----
    /// 正在重命名的标签索引；None 表示未在编辑。
    pub renaming: Option<usize>,
    /// 重命名输入框的临时内容。
    pub rename_buffer: String,
    /// 进入重命名后只在首帧抢焦点。
    ///
    /// 每帧都 `request_focus()` 会让标签按钮永远拿不到点击事件（egui 的
    /// Button 需要先获得焦点才响应 clicked），表现为「点标签没反应」。
    pub rename_focus_pending: bool,

    // ---- 左右分屏 ----
    /// 右侧栏显示的会话 backend_id；None 表示未分屏。
    ///
    /// 这里存 backend_id 而不是标签索引：标签可以拖动、关闭，
    /// 存索引会在变动后指到别的会话上。
    pub split_backend: Option<u64>,
    /// 焦点是否在右栏（否则在左栏）。
    ///
    /// 两栏各自都是一个完整终端，同一时刻只能有一个接收键盘输入，
    /// 否则一次按键会被两个会话各执行一遍。
    pub split_focus_right: bool,

    last_window_size: [f32; 2],
    last_save: Instant,
    top_applied: bool,
    /// 正在按配置恢复标签。期间不做持久化，避免把「恢复了一半」的列表写回磁盘。
    restoring: bool,
}

impl WrenApp {
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: AppConfig) -> Self {
        // 按保存的主题初始化样式，保证首次启动就是用户上次选的配色。
        crate::ui::apply_style_for(&cc.egui_ctx, &cfg.theme);
        let (tx, rx) = mpsc::channel();
        let initial_size = cfg.window_size.unwrap_or([1280.0, 820.0]);
        let term_theme = crate::ui::terminal_theme_named(&cfg.theme);
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            cfg,
            sessions: Vec::new(),
            active: 0,
            next_backend_id: 1,
            tx,
            rx,
            focus_terminal: true,
            details_open: false,
            term_theme,
            connect_open: false,
            connect_tab: ConnectTab::Wsl,
            wsl_state: WslState::Idle,
            wsl_distros: Vec::new(),
            wsl_rx: None,
            ssh_form: SshForm::default(),
            ssh_form_open: false,
            editing_profile: None,
            toast: None,
            crash_notice: None,
            find_open: false,
            find_query: String::new(),
            find_case_sensitive: false,
            find_hits: 0,
            find_current: 0,
            find_cache_key: None,
            find_cache: Vec::new(),
            find_focus_pending: false,
            settings_open: false,
            renaming: None,
            rename_buffer: String::new(),
            rename_focus_pending: false,
            split_backend: None,
            split_focus_right: false,
            last_window_size: initial_size,
            last_save: Instant::now(),
            top_applied: false,
            restoring: false,
        };
        app.details_open = app.cfg.details_open;
        // 上次关闭时的标签：开启 restore_tabs 才自动重建，否则只开一个本地终端。
        // 自动恢复 SSH 意味着可能触发登录，所以默认关闭，由用户在设置里主动开启。
        if app.cfg.restore_tabs && !app.cfg.last_sessions.is_empty() {
            app.restoring = true;
            app.restore_sessions();
            app.restoring = false;
        } else {
            app.open_session(SessionKind::Local);
        }
        // 启动即在后台探测 WSL 发行版：`＋` 菜单里可以直接列出并连接，
        // 不必先弹「连接管理器」再等一轮检测。检测是异步的，不阻塞首帧。
        app.start_wsl_detection();
        app
    }

    pub fn active_index(&self) -> Option<usize> {
        if self.sessions.is_empty() {
            None
        } else {
            Some(self.active.min(self.sessions.len() - 1))
        }
    }

    pub fn active_session(&self) -> Option<&Session> {
        self.active_index().map(|i| &self.sessions[i])
    }

    pub fn open_session(&mut self, kind: SessionKind) {
        if let SessionKind::Wsl { distro } = &kind {
            self.cfg.last_wsl_distro = distro.clone();
        }
        let id = self.next_backend_id;
        self.next_backend_id = self.next_backend_id.saturating_add(1);
        let session = Session::spawn_with(id, kind, &self.ctx, self.tx.clone(), &self.cfg);
        self.sessions.push(session);
        self.active = self.sessions.len() - 1;
        self.connect_open = false;
        self.ssh_form_open = false;
        self.focus_terminal = true;
        self.persist_now();
    }

    pub fn close_session(&mut self, idx: usize) {
        if idx >= self.sessions.len() {
            return;
        }
        self.sessions.remove(idx);
        if self.sessions.is_empty() {
            self.active = 0;
            self.focus_terminal = false;
        } else if idx < self.active {
            self.active -= 1;
        } else if self.active >= self.sessions.len() {
            self.active = self.sessions.len() - 1;
        }
        self.normalize_split();
        // 关标签后立刻落盘，否则崩溃/断电会恢复出已关闭的标签。
        if !self.restoring {
            self.persist_now();
        }
    }

    pub fn restart_session(&mut self, idx: usize) {
        let Some(old) = self.sessions.get(idx) else {
            return;
        };
        let kind = old.kind.clone();
        let id = self.next_backend_id;
        self.next_backend_id = self.next_backend_id.saturating_add(1);
        let session = Session::spawn_with(id, kind, &self.ctx, self.tx.clone(), &self.cfg);
        let failed = session.state == SessionState::Failed;
        // 重启会换掉 backend_id；如果该标签正在右栏分屏，分屏目标要跟着换过去，
        // 否则 normalize_split 会认为目标已消失而直接退出分屏。
        let was_split = self.is_split_target(idx);
        self.sessions[idx] = session;
        if was_split {
            // 重启的是右栏会话：只需把分屏目标换成新 id，左栏与焦点都不要动，
            // 否则 active 会被设成同一会话，左右两栏变成镜像而被 normalize_split 取消。
            self.split_backend = Some(id);
            self.focus_terminal = true;
        } else {
            self.active = idx;
            self.focus_terminal = true;
        }
        self.toast(if failed {
            "重新启动失败".into()
        } else {
            "会话已重新启动".into()
        });
    }

    // ---- 左右分屏 ----

    /// 当前接收键盘输入的会话索引。
    ///
    /// 未分屏时就是活动标签；分屏时跟着焦点走，
    /// 让查找、字号等操作作用在用户正在输入的那一栏上。
    pub fn focused_index(&self) -> Option<usize> {
        if self.split_focus_right {
            if let Some(i) = self.split_index() {
                return Some(i);
            }
        }
        self.active_index()
    }

    /// 右栏当前对应的标签索引（按 backend_id 反查）。
    ///
    /// 会话被关闭后会自动返回 None，界面也会随之退出分屏状态。
    pub fn split_index(&self) -> Option<usize> {
        let id = self.split_backend?;
        self.sessions.iter().position(|s| s.backend_id == id)
    }

    /// 指定标签是否正显示在右栏。
    pub fn is_split_target(&self, idx: usize) -> bool {
        self.sessions
            .get(idx)
            .map(|s| Some(s.backend_id) == self.split_backend)
            .unwrap_or(false)
    }

    /// 把某个标签分屏到右栏；未指定时用「当前不显示在左栏的第一个标签」。
    ///
    /// 只有一个标签时分屏没有意义，直接给出提示而不是开出一个重复的镜像。
    pub fn open_split(&mut self, idx: Option<usize>) {
        let target = match idx {
            Some(i) if i < self.sessions.len() => Some(i),
            _ => {
                let active = self.active_index();
                (0..self.sessions.len()).find(|i| Some(*i) != active)
            }
        };
        let Some(i) = target else {
            self.toast("需要至少两个标签才能分屏".into());
            return;
        };
        if self.is_split_target(i) {
            self.toast("该标签已在右侧分屏中".into());
            return;
        }
        self.split_backend = Some(self.sessions[i].backend_id);
        // 分屏后把焦点交给右栏，用户按 Ctrl+Shift+E 之后可以直接继续输入。
        self.split_focus_right = true;
        self.focus_terminal = true;
    }

    /// 退出分屏。右栏会话本身不会被关闭。
    pub fn close_split(&mut self) {
        self.split_backend = None;
        self.split_focus_right = false;
        self.focus_terminal = true;
    }

    /// 在左右两栏之间切换键盘焦点。
    pub fn toggle_split_focus(&mut self) {
        if self.split_backend.is_none() {
            return;
        }
        self.split_focus_right = !self.split_focus_right;
        self.focus_terminal = true;
    }

    /// 选择标签。若该标签正显示在右栏，则只切换焦点，不再重复显示。
    pub fn select_tab(&mut self, idx: usize) {
        if idx >= self.sessions.len() {
            return;
        }
        if self.is_split_target(idx) {
            self.split_focus_right = true;
            self.focus_terminal = true;
            return;
        }
        self.active = idx;
        self.split_focus_right = false;
        self.focus_terminal = true;
    }

    /// 会话被关闭/移动后修正分屏状态。
    pub fn normalize_split(&mut self) {
        if let Some(id) = self.split_backend {
            if !self.sessions.iter().any(|s| s.backend_id == id) {
                self.split_backend = None;
                self.split_focus_right = false;
            }
        }
        // 右栏目标和左栏是同一个会话时，分屏等于镜像，直接退出。
        if let Some(i) = self.split_index() {
            if Some(i) == self.active_index() {
                self.split_backend = None;
                self.split_focus_right = false;
            }
        }
    }

    /// 开始重命名指定标签；idx 为 None 时取当前活动标签。
    ///
    /// 重命名只影响显示名，不改变会话类型，也不会重连。
    pub fn begin_rename_at(&mut self, idx: Option<usize>) {
        let Some(i) = idx.or_else(|| self.focused_index()) else {
            return;
        };
        let Some(s) = self.sessions.get(i) else {
            return;
        };
        self.renaming = Some(i);
        self.rename_buffer = s.title();
        self.rename_focus_pending = true;
        self.focus_terminal = false;
    }

    /// 开始重命名当前标签（F2）。
    pub fn begin_rename(&mut self) {
        self.begin_rename_at(None);
    }

    /// 提交重命名：空字符串表示恢复自动标题。
    pub fn commit_rename(&mut self) {
        let Some(i) = self.renaming.take() else {
            return;
        };
        if let Some(s) = self.sessions.get_mut(i) {
            let name = self.rename_buffer.trim().to_string();
            let unchanged = name == s.kind.title();
            s.custom_title = if name.is_empty() || unchanged {
                None
            } else {
                Some(name)
            };
        }
        self.focus_terminal = true;
    }

    /// 放弃重命名。
    pub fn cancel_rename(&mut self) {
        self.renaming = None;
        self.rename_buffer.clear();
        self.focus_terminal = true;
    }

    /// 切换终端配色方案，并立即落盘。
    pub fn set_theme(&mut self, name: &str) {
        self.cfg.theme = name.to_string();
        self.term_theme = crate::ui::terminal_theme_named(name);
        // 界面样式也要跟着重算，否则输入框/菜单/滑块仍是旧配色。
        crate::ui::apply_style_for(&self.ctx, name);
        self.cfg.save();
    }

    /// 设置面板改变回滚行数后调用：新值对已存在的会话不生效，
    /// 由用户重开会话或重启应用生效（终端库不支持在线调整历史容量）。
    pub fn note_scrollback_change(&mut self) {
        self.cfg.save();
    }

    /// 把标签在列表中前后移动（右键菜单 / 拖动排序用）。
    pub fn move_session(&mut self, from: usize, to: usize) {
        if from >= self.sessions.len() || to >= self.sessions.len() || from == to {
            return;
        }
        let session = self.sessions.remove(from);
        self.sessions.insert(to, session);
        // 让活动标签跟着它移动后的位置走。
        if self.active == from {
            self.active = to;
        } else if from < self.active && to >= self.active {
            self.active -= 1;
        } else if from > self.active && to <= self.active {
            self.active += 1;
        }
        // 分屏按 backend_id 跟踪，移动标签不会改变它；但左右栏撞到同一个会话时退出。
        self.normalize_split();
    }

    /// 由配置生成「上次打开的标签」描述，用于恢复会话。
    fn session_specs(&self) -> Vec<config::SessionSpec> {
        self.sessions
            .iter()
            .map(|s| match &s.kind {
                SessionKind::Local => config::SessionSpec {
                    kind: "local".into(),
                    target: String::new(),
                },
                SessionKind::Wsl { distro } => config::SessionSpec {
                    kind: "wsl".into(),
                    target: distro.clone().unwrap_or_default(),
                },
                SessionKind::Ssh { profile } => config::SessionSpec {
                    kind: "ssh".into(),
                    target: profile.id.to_string(),
                },
            })
            .collect()
    }

    /// 按持久化的描述重建标签。找不到对应 SSH 配置时跳过，不阻塞启动。
    fn restore_sessions(&mut self) {
        let specs = std::mem::take(&mut self.cfg.last_sessions);
        for spec in specs {
            match spec.kind.as_str() {
                "local" => self.open_session(SessionKind::Local),
                "wsl" => self.open_session(SessionKind::Wsl {
                    distro: if spec.target.trim().is_empty() {
                        None
                    } else {
                        Some(spec.target.clone())
                    },
                }),
                "ssh" => {
                    let id = spec.target.trim().parse::<u64>().ok();
                    let profile = id.and_then(|id| {
                        self.cfg.ssh_profiles.iter().find(|p| p.id == id).cloned()
                    });
                    match profile {
                        Some(p) => self.open_session(SessionKind::Ssh { profile: p }),
                        None => crate::config::log(&format!(
                            "恢复会话时找不到 SSH 配置 id={}，已跳过",
                            spec.target
                        )),
                    }
                }
                other => crate::config::log(&format!("未知的会话类型 {other}，已跳过")),
            }
        }
        // 全部恢复失败时至少留一个本地标签，否则窗口会是空白。
        if self.sessions.is_empty() {
            self.open_session(SessionKind::Local);
        }
    }

    /// 关闭除 `keep` 之外的所有标签。`keep` 越界时退化为关闭全部。
    pub fn close_other_sessions(&mut self, keep: usize) {
        if keep >= self.sessions.len() {
            return;
        }
        let kept = self.sessions.remove(keep);
        self.sessions.clear();
        self.sessions.push(kept);
        self.active = 0;
        self.focus_terminal = true;
        self.normalize_split();
        if !self.restoring {
            self.persist_now();
        }
    }

    pub fn cycle_tab(&mut self, delta: isize) {
        if self.sessions.len() < 2 {
            return;
        }
        let n = self.sessions.len() as isize;
        let cur = self.active as isize;
        self.active = (((cur + delta) % n + n) % n) as usize;
        self.focus_terminal = true;
    }

    pub fn toast(&mut self, msg: String) {
        self.toast = Some((msg, Instant::now()));
    }

    pub fn persist_now(&mut self) {
        // 恢复会话过程中不写盘：此时 last_sessions 已被取出，写回会丢标签。
        if self.restoring {
            return;
        }
        self.cfg.details_open = self.details_open;
        if self.last_window_size[0] > 100.0 && self.last_window_size[1] > 100.0 {
            self.cfg.window_size = Some(self.last_window_size);
        }
        // 记录当前标签，供 restore_tabs 使用。
        self.cfg.last_sessions = self.session_specs();
        self.cfg.save();
    }

    fn save_if_needed(&mut self) {
        if self.last_save.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.last_save = Instant::now();
        let size_changed = self
            .cfg
            .window_size
            .map(|w| {
                (w[0] - self.last_window_size[0]).abs() > 1.0
                    || (w[1] - self.last_window_size[1]).abs() > 1.0
            })
            .unwrap_or(true);
        if size_changed || self.cfg.details_open != self.details_open {
            self.persist_now();
        }
    }

    /// 调整字号，并在配置的上下限内夹紧。
    /// 旧实现把 10.0..28.0 写死在这里，与 config.rs 里的 clamp 重复且容易不同步。
    pub fn adjust_font(&mut self, delta: f32) {
        let (lo, hi) = (self.cfg.font_size_min, self.cfg.font_size_max);
        self.cfg.font_size = (self.cfg.font_size + delta).clamp(lo, hi);
        self.cfg.save();
    }

    /// 恢复默认字号。
    pub fn reset_font(&mut self) {
        self.cfg.font_size = 14.0f32.clamp(self.cfg.font_size_min, self.cfg.font_size_max);
        self.cfg.save();
    }

    /// 切换窗口置顶。只有用户主动点击“置顶”按钮时才会调用。
    pub fn set_always_on_top(&mut self, on: bool, ctx: &egui::Context) {
        self.cfg.always_on_top = on;
        self.cfg.save();
        self.top_applied = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if on {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
        self.toast(if on {
            "窗口已置顶".into()
        } else {
            "已取消置顶".into()
        });
    }

    // ===================== 连接对话框 =====================

    pub fn open_connect(&mut self) {
        self.connect_open = true;
        self.ssh_form_open = false;
        self.focus_terminal = false;
        if matches!(self.wsl_state, WslState::Idle) {
            self.start_wsl_detection();
        }
    }

    pub fn close_connect(&mut self) {
        self.connect_open = false;
        self.ssh_form_open = false;
        self.editing_profile = None;
        self.focus_terminal = true;
    }

    pub fn start_wsl_detection(&mut self) {
        if matches!(self.wsl_state, WslState::Loading) {
            return;
        }
        self.wsl_state = WslState::Loading;
        self.wsl_rx = Some(crate::stats::detect_wsl_async());
    }

    fn poll_wsl(&mut self) {
        let Some(rx) = &self.wsl_rx else { return };
        match rx.try_recv() {
            Ok(Ok(distros)) => {
                self.wsl_distros = distros;
                self.wsl_state = WslState::Ready;
                self.wsl_rx = None;
            }
            Ok(Err(err)) => {
                self.wsl_state = WslState::Error(err);
                self.wsl_rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.wsl_state = WslState::Error(crate::stats::WslProbeError::Failed(
                    "WSL 检测线程异常结束，请点「重新检测」再试一次。".into(),
                ));
                self.wsl_rx = None;
            }
        }
    }

    pub fn begin_new_ssh(&mut self) {
        self.ssh_form = SshForm::default();
        self.editing_profile = None;
        self.ssh_form_open = true;
    }

    pub fn begin_edit_ssh(&mut self, profile: &SshProfile) {
        self.ssh_form = SshForm::from_profile(profile);
        self.editing_profile = Some(profile.id);
        self.ssh_form_open = true;
    }

    /// 返回 true 表示表单已保存（并可能已发起连接）。
    pub fn save_ssh_form(&mut self, connect_now: bool) -> bool {
        let profile = match self.ssh_form.to_profile(self.editing_profile.unwrap_or(0)) {
            Ok(p) => p,
            Err(e) => {
                self.toast(e);
                return false;
            }
        };
        self.cfg.upsert_profile(profile.clone());
        self.cfg.save();
        self.ssh_form_open = false;
        self.editing_profile = None;
        if connect_now {
            self.open_session(SessionKind::Ssh { profile });
        }
        true
    }

    pub fn delete_ssh_profile(&mut self, id: u64) {
        self.cfg.remove_profile(id);
        self.cfg.save();
        self.toast("已删除服务器配置".into());
    }

    // ===================== 事件 =====================

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok((backend_id, event)) = self.rx.try_recv() {
            let Some(idx) = self
                .sessions
                .iter()
                .position(|s| s.backend_id == backend_id)
            else {
                continue;
            };
            match event {
                PtyEvent::PtyWrite(text) => {
                    if let Some(backend) = self.sessions[idx].backend.as_mut() {
                        backend.process_command(BackendCommand::Write(text.into_bytes()));
                    }
                }
                PtyEvent::ClipboardStore(_, text) => {
                    ctx.copy_text(text);
                }
                PtyEvent::TextAreaSizeRequest(f) => {
                    if let Some(backend) = self.sessions[idx].backend.as_ref() {
                        let size = backend.size();
                        let reply = f(size.into());
                        if let Some(backend) = self.sessions[idx].backend.as_mut() {
                            backend.process_command(BackendCommand::Write(reply.into_bytes()));
                        }
                    }
                }
                PtyEvent::ChildExit(code) => {
                    self.sessions[idx].state = SessionState::Exited(code);
                    self.sessions[idx].term_title = None;
                }
                PtyEvent::Exit => {
                    if self.sessions[idx].state == SessionState::Running {
                        self.sessions[idx].state = SessionState::Exited(0);
                    }
                }
                PtyEvent::Title(title) => {
                    // ConPTY 的默认标题是子进程的完整路径（如 …\wren.exe），
                    // 这种标题没有信息量，忽略；只保留 shell/程序设置的真实标题。
                    let t = title.trim();
                    let noisy = t.is_empty()
                        || t.contains('\\')
                        || t.contains('/')
                        || t.to_ascii_lowercase().ends_with(".exe");
                    self.sessions[idx].term_title = if noisy {
                        None
                    } else {
                        Some(title)
                    };
                }
                PtyEvent::ResetTitle => {
                    self.sessions[idx].term_title = None;
                }
                _ => {}
            }
        }
    }

    // ===================== 快捷键 =====================

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.connect_open {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.close_connect();
            }
            return;
        }

        let mut new_local = false;
        let mut new_connect = false;
        let mut close = false;
        let mut next: Option<isize> = None;
        let mut toggle_details = false;
        let mut activate: Option<usize> = None;
        let mut font_delta = 0.0f32;
        let mut font_reset = false;
        // 新增快捷键：Ctrl+W 关闭标签、F2 重命名、Ctrl+, 打开设置、Ctrl+F 查找。
        let mut open_settings = false;
        let mut open_find = false;
        let mut open_rename = false;
        // 分屏：Ctrl+Shift+E 开关右栏，Ctrl+Shift+O 切换左右焦点。
        let mut toggle_split = false;
        let mut toggle_split_focus = false;

        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::T) {
                new_local = true;
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::N) {
                new_connect = true;
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::W) {
                close = true;
            }
            // Ctrl+W 也关闭当前标签（Windows 终端/VSCode 的通用习惯）。
            if i.consume_key(Modifiers::CTRL, Key::W) {
                close = true;
            }
            // Ctrl+F 打开终端内查找。
            if i.consume_key(Modifiers::CTRL, Key::F) {
                open_find = true;
            }
            // F2 重命名当前标签。
            if i.consume_key(Modifiers::NONE, Key::F2) {
                open_rename = true;
            }
            // Ctrl+, 打开设置面板。
            if i.consume_key(Modifiers::CTRL, Key::Comma) {
                open_settings = true;
            }
            // Ctrl+Shift+E 开关右侧分屏；Ctrl+Shift+O 在左右栏之间切换焦点。
            // 不用 Ctrl+\ 是因为部分键盘布局下反斜杠需要 AltGr 才能打出。
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::E) {
                toggle_split = true;
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::O) {
                toggle_split_focus = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::Tab) {
                next = Some(1);
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                next = Some(-1);
            }
            if i.consume_key(Modifiers::NONE, Key::F12) {
                toggle_details = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::Equals)
                || i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Plus)
            {
                font_delta = 1.0;
            }
            if i.consume_key(Modifiers::CTRL, Key::Minus) {
                font_delta = -1.0;
            }
            if i.consume_key(Modifiers::CTRL, Key::Num0) {
                // 复位到默认字号（由 reset_font 统一处理上下限）。
                font_reset = true;
            }
            for n in 1..=9usize {
                let key = match n {
                    1 => Key::Num1,
                    2 => Key::Num2,
                    3 => Key::Num3,
                    4 => Key::Num4,
                    5 => Key::Num5,
                    6 => Key::Num6,
                    7 => Key::Num7,
                    8 => Key::Num8,
                    _ => Key::Num9,
                };
                if i.consume_key(Modifiers::ALT, key) {
                    activate = Some(n - 1);
                }
            }
        });

        if new_local {
            self.open_session(SessionKind::Local);
        }
        if new_connect {
            self.open_connect();
        }
        if close {
            // 分屏时关闭的应该是「正在输入的那一栏」，而不是固定的左栏。
            if let Some(idx) = self.focused_index() {
                self.close_session(idx);
            }
        }
        if let Some(delta) = next {
            self.cycle_tab(delta);
        }
        if toggle_details {
            self.details_open = !self.details_open;
            self.cfg.details_open = self.details_open;
            self.cfg.save();
        }
        if let Some(idx) = activate {
            if idx < self.sessions.len() {
                self.select_tab(idx);
            }
        }
        if font_delta.abs() > f32::EPSILON {
            self.adjust_font(font_delta);
        }
        if font_reset {
            self.reset_font();
        }
        if open_find {
            // 再按一次 Ctrl+F 视为关闭查找栏（与 VS Code 一致）。
            self.find_open = !self.find_open;
            self.find_query.clear();
            self.find_current = 0;
            self.find_cache_key = None;
            self.find_cache.clear();
            self.find_focus_pending = self.find_open;
            if !self.find_open {
                if let Some(i) = self.active_index() {
                    if let Some(b) = self.sessions[i].backend.as_mut() {
                        b.clear_search_hit();
                    }
                }
            }
        }
        if open_rename {
            self.begin_rename();
        }
        if open_settings {
            self.settings_open = true;
        }
        if toggle_split {
            if self.split_backend.is_some() {
                self.close_split();
            } else {
                self.open_split(None);
            }
        }
        if toggle_split_focus {
            self.toggle_split_focus();
        }
    }
}

impl eframe::App for WrenApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // 界面代码里的任何 panic 都被限制在这一帧内：记录日志、显示提示，
        // 应用继续运行，用户不会因为一次绘制异常而丢失所有终端会话。
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.update_frame(ctx, frame);
        }));
        if let Err(payload) = outcome {
            let msg = panic_text(payload.as_ref());
            config::log(&format!("UI 帧发生 panic（已恢复运行）: {msg}"));
            self.crash_notice = Some(msg);
            ctx.request_repaint();
        }
    }
}

/// 从 panic payload 中提取可读文本。
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "未知 panic".to_string())
}

impl WrenApp {
    fn update_frame(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 上一帧发生过 panic 时，顶部显示一条可关闭的错误横幅。
        if self.crash_notice.is_some() {
            let mut dismiss = false;
            egui::TopBottomPanel::top("wren-crash-banner")
                .frame(
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgb(122, 32, 32))
                        .inner_margin(egui::Margin::symmetric(10, 6)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("界面发生错误，已自动恢复运行")
                                .color(egui::Color32::WHITE)
                                .strong(),
                        );
                        if let Some(msg) = &self.crash_notice {
                            ui.label(
                                egui::RichText::new(msg)
                                    .color(egui::Color32::from_rgb(255, 220, 220))
                                    .size(12.0),
                            );
                        }
                        if ui.button("关闭提示").clicked() {
                            dismiss = true;
                        }
                    });
                });
            if dismiss {
                self.crash_notice = None;
            }
        }

        self.handle_events(ctx);
        self.poll_wsl();
        self.handle_shortcuts(ctx);

        self.focus_terminal = !self.connect_open;
        let screen = ctx.screen_rect().size();
        self.last_window_size = [screen.x, screen.y];
        self.save_if_needed();

        // 首次启动时应用保存的置顶设置（默认关闭）。
        if !self.top_applied {
            self.top_applied = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                if self.cfg.always_on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                },
            ));
        }

        let title = self
            .active_session()
            .map(|s| s.title())
            .unwrap_or_else(|| "Wren".into());
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("Wren — {title}")));

        crate::ui::status_bar(self, ctx);
        crate::ui::tab_bar(self, ctx);
        // 查找栏是底部面板，必须在 CentralPanel 之前声明才不会被终端盖住。
        crate::ui::find_bar(self, ctx);
        if self.details_open {
            crate::ui::details_panel(self, ctx);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(crate::ui::bg_color()))
            .show(ctx, |ui| {
                crate::ui::terminal_area(self, ui);
            });

        if self.connect_open {
            crate::connect::connect_window(self, ctx);
        }
        // 设置面板浮在最上层。
        crate::ui::settings_window(self, ctx);

        if let Some((msg, at)) = &self.toast {
            if at.elapsed() < Duration::from_secs(3) {
                egui::Area::new(egui::Id::new("wren-toast"))
                    .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(crate::ui::toast_bg_color())
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(msg)
                                        .size(13.0)
                                        .color(egui::Color32::from_rgb(230, 238, 248)),
                                );
                            });
                    });
                ctx.request_repaint_after(Duration::from_millis(200));
            } else {
                self.toast = None;
            }
        }

        ctx.request_repaint_after(Duration::from_millis(500));
    }
}


/// 供连接窗口在保存前展示表单校验错误。
pub fn validate_port(text: &str) -> Result<u16, String> {
    let port: u16 = text
        .trim()
        .parse()
        .map_err(|_| "端口必须是 1-65535 的数字".to_string())?;
    if port == 0 {
        return Err("端口必须在 1-65535 之间".into());
    }
    Ok(port)
}

/// 让日志中出现的 SSH 配置不包含敏感信息（当前没有密码字段，仅保留占位函数）。
pub fn log_connecting(profile: &SshProfile) {
    config::log(&format!("连接 SSH: {}", profile.target()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个不启动任何进程的会话，只用于验证标签/分屏的索引运算。
    fn fake_session(backend_id: u64) -> Session {
        Session {
            backend_id,
            kind: SessionKind::Local,
            backend: None,
            state: SessionState::Running,
            spawn_error: None,
            stats: None,
            term_title: None,
            custom_title: None,
        }
    }

    /// 无法构造完整 WrenApp（需要 egui 上下文与 PTY），
    /// 因此这里复刻分屏相关的字段运算，验证「按 backend_id 跟踪」的核心不变式。
    struct SplitModel {
        ids: Vec<u64>,
        active: usize,
        split: Option<u64>,
    }

    impl SplitModel {
        fn split_index(&self) -> Option<usize> {
            let id = self.split?;
            self.ids.iter().position(|x| *x == id)
        }
        fn is_split_target(&self, idx: usize) -> bool {
            self.ids.get(idx).map(|x| Some(*x) == self.split).unwrap_or(false)
        }
        fn normalize_split(&mut self) {
            if let Some(id) = self.split {
                if !self.ids.contains(&id) {
                    self.split = None;
                }
            }
            if let Some(i) = self.split_index() {
                if i == self.active {
                    self.split = None;
                }
            }
        }
        /// 与 `close_session` 相同的索引修正逻辑。
        fn close(&mut self, idx: usize) {
            self.ids.remove(idx);
            if self.ids.is_empty() {
                self.active = 0;
            } else if idx < self.active {
                self.active -= 1;
            } else if self.active >= self.ids.len() {
                self.active = self.ids.len() - 1;
            }
            self.normalize_split();
        }
        /// 与 `move_session` 相同的索引修正逻辑。
        fn move_to(&mut self, from: usize, to: usize) {
            if from == to || from >= self.ids.len() || to >= self.ids.len() {
                return;
            }
            let id = self.ids.remove(from);
            self.ids.insert(to, id);
            if self.active == from {
                self.active = to;
            } else if from < self.active && to >= self.active {
                self.active -= 1;
            } else if from > self.active && to <= self.active {
                self.active += 1;
            }
            self.normalize_split();
        }
    }

    #[test]
    fn split_follows_backend_id_across_tab_move() {
        let mut m = SplitModel {
            ids: vec![1, 2, 3],
            active: 0,
            split: Some(3),
        };
        assert_eq!(m.split_index(), Some(2));
        // 把右栏所在标签从末尾拖到最前：索引变了，但分屏仍然指着同一个会话。
        m.move_to(2, 0);
        assert_eq!(m.ids, vec![3, 1, 2]);
        assert_eq!(m.split_index(), Some(0));
        assert!(m.is_split_target(0));
        assert!(!m.is_split_target(2));
    }

    #[test]
    fn closing_split_target_exits_split() {
        let mut m = SplitModel {
            ids: vec![1, 2],
            active: 0,
            split: Some(2),
        };
        m.close(1);
        assert_eq!(m.split, None, "右栏会话被关闭后分屏状态必须清空");
        assert_eq!(m.active, 0);
    }

    #[test]
    fn split_onto_active_tab_is_rejected() {
        let mut m = SplitModel {
            ids: vec![1, 2],
            active: 0,
            split: Some(1),
        };
        m.normalize_split();
        assert_eq!(m.split, None, "左右两栏指向同一会话等于镜像，应退出分屏");
    }

    #[test]
    fn closing_other_tab_keeps_split_alive() {
        let mut m = SplitModel {
            ids: vec![1, 2, 3],
            active: 0,
            split: Some(3),
        };
        // 关掉既不是左栏也不是右栏的那个标签。
        m.close(1);
        assert_eq!(m.ids, vec![1, 3]);
        assert_eq!(m.split, Some(3));
        assert_eq!(m.split_index(), Some(1));
    }

    #[test]
    fn fake_session_helper_is_consistent() {
        let s = fake_session(7);
        assert_eq!(s.backend_id, 7);
        assert!(s.backend.is_none());
    }
}
