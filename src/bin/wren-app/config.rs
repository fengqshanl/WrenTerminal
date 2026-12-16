//! 应用配置与 SSH 服务器配置的持久化。
//!
//! 配置文件位于 `%APPDATA%\Wren\app.json`，与 CLI 版 Wren 的历史记录分开存放。

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

/// 一条保存下来的 SSH 服务器配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SshProfile {
    pub id: u64,
    /// 显示名称，留空时显示 user@host。
    pub name: String,
    pub host: String,
    pub user: String,
    pub port: u16,
    /// 私钥路径，留空则使用 ssh-agent / 默认密钥。
    pub identity_file: String,
    /// 是否在连接后轮询远端系统状态（需要免密登录）。
    pub poll_status: bool,

    // ---- 以下是新增的可选连接参数，旧配置缺少时由 Default 补齐 ----
    /// 跳板机（`ssh -J` 的值，形如 `user@jump.example.com:2222`）。留空表示直连。
    pub proxy_jump: String,
    /// 保活间隔（秒）。0 表示使用默认（30 秒）。
    pub keepalive_secs: u64,
    /// 连接超时（秒）。0 表示使用默认（10 秒）。
    pub connect_timeout_secs: u64,
}

impl Default for SshProfile {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            host: String::new(),
            user: String::new(),
            port: 22,
            identity_file: String::new(),
            poll_status: true,
            proxy_jump: String::new(),
            keepalive_secs: 0,
            connect_timeout_secs: 0,
        }
    }
}

impl SshProfile {
    /// `user@host`，未填用户名时只用主机名。
    pub fn target(&self) -> String {
        if self.user.trim().is_empty() {
            self.host.trim().to_string()
        } else {
            format!("{}@{}", self.user.trim(), self.host.trim())
        }
    }

    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            self.target()
        } else {
            name.to_string()
        }
    }

    pub fn valid(&self) -> bool {
        !self.host.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub ssh_profiles: Vec<SshProfile>,
    /// 终端字号。
    pub font_size: f32,
    /// 顶部状态栏详情面板是否展开。
    pub details_open: bool,
    /// 上次关闭时的窗口逻辑尺寸。
    pub window_size: Option<[f32; 2]>,
    /// 上次使用的 WSL 发行版。
    pub last_wsl_distro: Option<String>,
    /// 窗口是否保持置顶（由状态栏的“置顶”按钮控制）。
    pub always_on_top: bool,

    // ---- 以下为新增的可配置项，旧配置缺少这些字段时由 Default 补齐 ----
    /// 终端回滚缓冲的最大行数。越大占用内存越多。
    pub scrollback_lines: usize,
    /// 本地状态刷新间隔（毫秒）。
    pub refresh_local_ms: u64,
    /// WSL 状态刷新间隔（毫秒）。
    pub refresh_wsl_ms: u64,
    /// SSH 状态刷新间隔（毫秒）。
    pub refresh_ssh_ms: u64,
    /// 终端配色方案名称（见 theme.rs 的 NAMED_THEMES）。
    pub theme: String,
    /// 终端等宽字体族名称；空字符串表示用内置默认。
    pub font_family: String,
    /// 字号下限与上限（供设置面板调节）。
    pub font_size_min: f32,
    pub font_size_max: f32,
    /// 关闭窗口时是否记住当前打开的标签，下次启动自动恢复。
    pub restore_tabs: bool,
    /// 分屏时左右两栏的宽度比例（左栏占比，0.2~0.8）。
    pub split_ratio: f32,
    /// 上次关闭时打开的标签（用于恢复）。
    pub last_sessions: Vec<SessionSpec>,
}

/// 一个可持久化的标签描述（用于恢复上次会话）。
///
/// 只记录「如何重连」所需的信息，不包含任何活跃进程状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SessionSpec {
    /// 类型：`local` / `wsl` / `ssh`
    pub kind: String,
    /// WSL 发行版名，或 SSH 配置 id（字符串形式）。
    pub target: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ssh_profiles: Vec::new(),
            font_size: 14.0,
            details_open: false,
            window_size: None,
            last_wsl_distro: None,
            always_on_top: false,
            scrollback_lines: 10_000,
            refresh_local_ms: 1500,
            refresh_wsl_ms: 4000,
            refresh_ssh_ms: 8000,
            theme: "default".to_string(),
            font_family: String::new(),
            font_size_min: 10.0,
            font_size_max: 28.0,
            restore_tabs: false,
            split_ratio: 0.5,
            last_sessions: Vec::new(),
        }
    }
}

impl AppConfig {
    /// 把配置里不合理/越界的值夹回可用范围。
    ///
    /// 配置文件是纯文本，用户可能手工编辑，也可能来自旧版本，
    /// 因此读取后必须校验一遍，避免出现 0 号字、0 毫秒刷新间隔之类的情况。
    pub fn sanitize(&mut self) {
        // 字号上下限本身要合理，且下限不能大于上限。
        if !self.font_size_min.is_finite() || self.font_size_min < 6.0 {
            self.font_size_min = 6.0;
        }
        if !self.font_size_max.is_finite() || self.font_size_max > 72.0 {
            self.font_size_max = 72.0;
        }
        if self.font_size_min > self.font_size_max {
            std::mem::swap(&mut self.font_size_min, &mut self.font_size_max);
        }
        if !self.font_size.is_finite() {
            self.font_size = 14.0;
        }
        self.font_size = self.font_size.clamp(self.font_size_min, self.font_size_max);

        // 回滚缓冲：0 会让终端无法向上滚动，上限避免误填超大值吃光内存。
        self.scrollback_lines = self.scrollback_lines.clamp(100, 1_000_000);

        // 刷新间隔：过快会造成 CPU 空转，过慢则失去实时性。
        self.refresh_local_ms = self.refresh_local_ms.clamp(200, 60_000);
        self.refresh_wsl_ms = self.refresh_wsl_ms.clamp(200, 60_000);
        self.refresh_ssh_ms = self.refresh_ssh_ms.clamp(200, 60_000);

        if self.theme.trim().is_empty() {
            self.theme = "default".to_string();
        }

        // 分屏比例：太小会让某一栏挤成一条缝，夹到 20%~80%。
        if !self.split_ratio.is_finite() {
            self.split_ratio = 0.5;
        }
        self.split_ratio = self.split_ratio.clamp(0.2, 0.8);
    }

    pub fn load() -> Self {
        let Some(path) = config_file() else {
            return Self::default();
        };
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Self>(&bytes) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    cfg
                }
                Err(e) => {
                    log(&format!("配置文件解析失败，使用默认配置: {e}"));
                    // 把损坏的文件改名保留，避免下次保存时直接覆盖掉用户数据；
                    // 用户可以从 app.json.corrupt 里手工找回 SSH 配置。
                    let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
                    Self::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                log(&format!("读取配置文件失败: {e}"));
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let Some(path) = config_file() else { return };
        let Some(dir) = path.parent() else { return };
        if let Err(e) = std::fs::create_dir_all(dir) {
            log(&format!("创建配置目录失败: {e}"));
            return;
        }
        let data = match serde_json::to_vec_pretty(self) {
            Ok(d) => d,
            Err(e) => {
                log(&format!("序列化配置失败: {e}"));
                return;
            }
        };
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, data) {
            log(&format!("写入配置失败: {e}"));
            return;
        }
        // Windows 上 rename 不能覆盖已存在的文件，先删除旧的。
        let _ = std::fs::remove_file(&path);
        if let Err(e) = std::fs::rename(&tmp, &path) {
            log(&format!("替换配置文件失败: {e}"));
        }
    }

    pub fn next_profile_id(&self) -> u64 {
        self.ssh_profiles
            .iter()
            .map(|p| p.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    pub fn upsert_profile(&mut self, mut profile: SshProfile) -> u64 {
        if profile.id == 0 {
            profile.id = self.next_profile_id();
        }
        if let Some(existing) = self.ssh_profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile.clone();
        } else {
            self.ssh_profiles.push(profile.clone());
        }
        profile.id
    }

    pub fn remove_profile(&mut self, id: u64) {
        self.ssh_profiles.retain(|p| p.id != id);
    }
}

pub fn data_dir() -> Option<PathBuf> {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return Some(PathBuf::from(appdata).join("Wren"));
        }
    }
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|home| PathBuf::from(home).join(".wren"))
}

pub fn config_file() -> Option<PathBuf> {
    data_dir().map(|d| d.join("app.json"))
}

pub fn log_file() -> Option<PathBuf> {
    data_dir().map(|d| d.join("wren-app.log"))
}

/// 追加一行运行日志（超过 2 MiB 时轮转一次，避免无限增长）。
pub fn log(msg: &str) {
    let Some(path) = log_file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let _ = std::fs::rename(&path, path.with_extension("log.old"));
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[{}] {}", chrono::Local::now().format("%F %T"), msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_target_and_name() {
        let mut p = SshProfile::default();
        p.host = "example.com".into();
        assert_eq!(p.target(), "example.com");
        p.user = "root".into();
        assert_eq!(p.target(), "root@example.com");
        assert_eq!(p.display_name(), "root@example.com");
        p.name = "生产机".into();
        assert_eq!(p.display_name(), "生产机");
    }

    #[test]
    fn split_ratio_is_clamped() {
        let mut cfg = AppConfig::default();
        assert!((cfg.split_ratio - 0.5).abs() < f32::EPSILON);
        cfg.split_ratio = 0.0;
        cfg.sanitize();
        assert!((cfg.split_ratio - 0.2).abs() < f32::EPSILON);
        cfg.split_ratio = 5.0;
        cfg.sanitize();
        assert!((cfg.split_ratio - 0.8).abs() < f32::EPSILON);
        // NaN 不能让界面算出 NaN 宽度（会让 egui 布局整体塌掉）。
        cfg.split_ratio = f32::NAN;
        cfg.sanitize();
        assert!((cfg.split_ratio - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn upsert_and_remove_profiles() {
        let mut cfg = AppConfig::default();
        let id = cfg.upsert_profile(SshProfile {
            host: "a.example".into(),
            ..Default::default()
        });
        assert_eq!(cfg.ssh_profiles.len(), 1);
        cfg.upsert_profile(SshProfile {
            id,
            host: "b.example".into(),
            ..Default::default()
        });
        assert_eq!(cfg.ssh_profiles.len(), 1);
        assert_eq!(cfg.ssh_profiles[0].host, "b.example");
        cfg.remove_profile(id);
        assert!(cfg.ssh_profiles.is_empty());
    }
}
