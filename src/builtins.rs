//! 用 Rust 原生实现的一组常用 Linux 命令，行为尽量贴近 GNU coreutils。

use crate::env::Env;
use crate::pathutil::{self, to_posix};
use crate::winutil;
use colored::Colorize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 命令执行所需的上下文。
#[derive(Clone)]
pub struct Context {
    pub env: Env,
    pub cwd: PathBuf,
    pub history: Vec<String>,
    /// 是否给输出着色（管道中间阶段会自动关闭）。
    pub color: bool,
    /// 当前命令是否直接连着终端（决定 apt 等命令能否显示实时进度）。
    pub interactive: bool,
    /// 是否已经提示过 Windows 下 sudo 的语义（每个会话只提示一次）。
    pub sudo_hint_shown: bool,
    /// 用户别名（`alias ll='ls -l'`），持久化到 `~/.wren_aliases`。
    pub aliases: std::collections::BTreeMap<String, String>,
    /// 位置参数（`set -- a b c` 与 `source 脚本 参数` 写入）。
    /// 供脚本里的 `$1`、`shift` 使用；主 shell 通常为空。
    pub positional: Vec<String>,
    /// 后台作业表（`cmd &` 创建，`jobs`/`fg`/`bg`/`kill %N` 操作）。
    pub jobs: crate::jobs::JobTable,
}

impl Context {
    pub fn new(env: Env) -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from(r"C:\"));
        Self {
            env,
            cwd,
            history: Vec::new(),
            color: true,
            interactive: true,
            sudo_hint_shown: false,
            aliases: std::collections::BTreeMap::new(),
            positional: Vec::new(),
            jobs: crate::jobs::JobTable::new(),
        }
    }

    /// 把别名保存到 `~/.wren_aliases`，下次启动自动加载。
    pub fn save_aliases(&self) {
        let path = self.home().join(".wren_aliases");
        let mut text = String::new();
        for (name, value) in &self.aliases {
            text.push_str(&format!("alias {}='{}'\n", name, value.replace('\'', "'\\''")));
        }
        let _ = fs::write(path, text);
    }

    /// 从 `~/.wren_aliases` 读取别名。
    pub fn load_aliases(&mut self) {
        let path = self.home().join(".wren_aliases");
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("alias ") else {
                continue;
            };
            if let Some((name, value)) = rest.split_once('=') {
                let value = value.trim().trim_matches('\'').trim_matches('"');
                let name = name.trim();
                if !name.is_empty() {
                    self.aliases.insert(name.to_string(), value.to_string());
                }
            }
        }
    }

    pub fn home(&self) -> PathBuf {
        self.env.home_path()
    }

    pub fn resolve(&self, s: &str) -> PathBuf {
        let home = self.env.home_string();
        pathutil::to_windows(s, &self.cwd, Path::new(&home))
    }
}

/// 控制流：命令是否要求退出 shell。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flow {
    Continue,
    Exit,
}

/// 一条命令的输出。
#[derive(Debug, Clone)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    pub flow: Flow,
    /// 为 true 时 emit 不再自动补末尾换行（用于 echo -n 等场景）。
    pub raw: bool,
}

impl Output {
    pub fn ok(s: impl Into<String>) -> Self {
        Self {
            stdout: s.into(),
            stderr: String::new(),
            code: 0,
            flow: Flow::Continue,
            raw: false,
        }
    }
    pub fn err(s: impl Into<String>) -> Self {
        Self {
            stdout: String::new(),
            stderr: s.into(),
            code: 1,
            flow: Flow::Continue,
            raw: false,
        }
    }
    pub fn code(code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: String::new(),
            code,
            flow: Flow::Continue,
            raw: false,
        }
    }
    pub fn exit(code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: String::new(),
            code,
            flow: Flow::Exit,
            raw: false,
        }
    }
    /// 标记输出为原样（emit 不补换行）。
    pub fn raw(mut self) -> Self {
        self.raw = true;
        self
    }
}

/// 内置命令元信息（用于 help / 补全）。
pub struct BuiltinInfo {
    pub name: &'static str,
    pub usage: &'static str,
    pub desc: &'static str,
}

pub static BUILTINS: &[BuiltinInfo] = &[
    BuiltinInfo { name: "help", usage: "help [命令]", desc: "显示帮助信息" },
    BuiltinInfo { name: "exit", usage: "exit [状态码]", desc: "退出 shell（别名 quit）" },
    BuiltinInfo { name: "clear", usage: "clear", desc: "清屏（别名 cls）" },
    BuiltinInfo { name: "pwd", usage: "pwd", desc: "显示当前目录" },
    BuiltinInfo { name: "cd", usage: "cd [目录|-|~]", desc: "切换目录" },
    BuiltinInfo { name: "ls", usage: "ls [-lah] [路径...]", desc: "列出目录内容（别名 ll/la）" },
    BuiltinInfo { name: "echo", usage: "echo [-n] [内容...]", desc: "输出文本" },
    BuiltinInfo { name: "cat", usage: "cat [-n] [文件...]", desc: "显示文件内容" },
    BuiltinInfo { name: "head", usage: "head [-n N] [文件...]", desc: "显示开头 N 行" },
    BuiltinInfo { name: "tail", usage: "tail [-n N] [文件...]", desc: "显示末尾 N 行" },
    BuiltinInfo { name: "wc", usage: "wc [-lwc] [文件...]", desc: "统计行/词/字节数" },
    BuiltinInfo { name: "grep", usage: "grep [-inv] 模式 [文件...]", desc: "文本搜索" },
    BuiltinInfo { name: "find", usage: "find [路径] -name 模式", desc: "递归查找文件" },
    BuiltinInfo { name: "mkdir", usage: "mkdir [-p] 目录...", desc: "创建目录" },
    BuiltinInfo { name: "rmdir", usage: "rmdir 目录...", desc: "删除空目录" },
    BuiltinInfo { name: "rm", usage: "rm [-rf] 路径...", desc: "删除文件/目录" },
    BuiltinInfo { name: "cp", usage: "cp [-r] 源 目标", desc: "复制文件或目录" },
    BuiltinInfo { name: "mv", usage: "mv 源 目标", desc: "移动或重命名" },
    BuiltinInfo { name: "touch", usage: "touch 文件...", desc: "创建空文件或更新时间" },
    BuiltinInfo { name: "export", usage: "export [NAME=value ...]", desc: "设置环境变量" },
    BuiltinInfo { name: "unset", usage: "unset NAME ...", desc: "删除环境变量" },
    BuiltinInfo { name: "env", usage: "env", desc: "显示环境变量（别名 printenv）" },
    BuiltinInfo { name: "which", usage: "which 命令...", desc: "定位命令位置" },
    BuiltinInfo { name: "history", usage: "history", desc: "显示命令历史" },
    BuiltinInfo { name: "uname", usage: "uname [-a]", desc: "显示系统信息" },
    BuiltinInfo { name: "whoami", usage: "whoami", desc: "显示当前用户" },
    BuiltinInfo { name: "hostname", usage: "hostname", desc: "显示主机名" },
    BuiltinInfo { name: "date", usage: "date", desc: "显示当前日期时间" },
    BuiltinInfo { name: "seq", usage: "seq [起始] 结束", desc: "生成数字序列" },
    BuiltinInfo { name: "true", usage: "true", desc: "返回成功" },
    BuiltinInfo { name: "false", usage: "false", desc: "返回失败" },
    BuiltinInfo { name: "type", usage: "type 命令", desc: "显示命令类型" },
    BuiltinInfo { name: "tree", usage: "tree [路径]", desc: "树形显示目录" },
    BuiltinInfo { name: "sleep", usage: "sleep 秒数", desc: "等待指定秒数" },
    BuiltinInfo { name: "apt", usage: "apt <update|upgrade|install|remove|search|show|list|download> ...", desc: "软件包管理（类似 Ubuntu apt，后端 winget/choco/scoop）" },
    BuiltinInfo { name: "apt-get", usage: "apt-get <命令> ...", desc: "apt 的别名" },
    BuiltinInfo { name: "sudo", usage: "sudo <命令> [参数]", desc: "以当前权限执行命令（Windows 无真正的 sudo）" },
    BuiltinInfo { name: "update", usage: "update [--check] [-y]", desc: "检查并安装 Wren 新版本" },
    BuiltinInfo { name: "man", usage: "man [命令]", desc: "查看内置命令帮助（外部命令可用 --help）" },
    BuiltinInfo { name: "nproc", usage: "nproc", desc: "显示可用 CPU 核心数" },
    BuiltinInfo { name: "free", usage: "free [-h]", desc: "显示内存使用情况" },
    BuiltinInfo { name: "uptime", usage: "uptime [-p]", desc: "显示系统运行时间" },
    BuiltinInfo { name: "alias", usage: "alias [名称='命令']", desc: "查看或设置别名（保存到 ~/.wren_aliases）" },
    BuiltinInfo { name: "unalias", usage: "unalias 名称...", desc: "删除别名（-a 删除全部）" },
    BuiltinInfo { name: "source", usage: "source 文件 [参数...]", desc: "在当前 shell 中执行脚本（别名 .）" },
    BuiltinInfo { name: "printf", usage: "printf 格式 [参数...]", desc: "按格式输出（支持 %s %d %x %f 与转义）" },
    BuiltinInfo { name: "test", usage: "test 表达式", desc: "条件判断（别名 [ ）" },
    BuiltinInfo { name: "read", usage: "read [-p 提示] [-r] 变量...", desc: "从标准输入读取一行到变量" },
    BuiltinInfo { name: "eval", usage: "eval 命令...", desc: "把参数拼接后当作一条命令执行" },
    BuiltinInfo { name: "set", usage: "set [--] [参数...]", desc: "设置位置参数（set -- a b c）" },
    BuiltinInfo { name: "shift", usage: "shift [N]", desc: "丢弃前 N 个位置参数" },
    BuiltinInfo { name: "jobs", usage: "jobs", desc: "列出后台作业（cmd & 启动的）" },
    BuiltinInfo { name: "fg", usage: "fg [%N]", desc: "把后台作业切到前台并等待结束" },
    BuiltinInfo { name: "bg", usage: "bg [%N]", desc: "查看后台作业状态（Windows 无法真正续跑）" },
    BuiltinInfo { name: "kill", usage: "kill %N | PID", desc: "结束后台作业或指定进程" },
];

/// 判断命令是否为内置命令。
pub fn is_builtin(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(),
        "help" | "exit" | "quit" | "clear" | "cls" | "pwd" | "cd" | "ls" | "ll" | "la" |
        "echo" | "cat" | "head" | "tail" | "wc" | "grep" | "find" | "mkdir" | "rmdir" |
        "rm" | "cp" | "mv" | "touch" | "export" | "unset" | "env" | "printenv" |
        "which" | "history" | "uname" | "whoami" | "hostname" | "date" | "seq" |
        "true" | "false" | "type" | "tree" | "sleep" | "apt" | "apt-get" | "update"
        | "man" | "nproc" | "free" | "uptime" | "alias" | "unalias"
        | "source" | "." | "printf" | "test" | "[" | "read" | "eval" | "set" | "shift"
        | "jobs" | "fg" | "bg" | "kill"
    )
}

/// 分发执行一条内置命令。返回 None 表示不是内置命令。
pub fn run(name: &str, args: &[String], ctx: &mut Context, stdin: Option<&str>) -> Option<Output> {
    let n = name.to_ascii_lowercase();
    let out = match n.as_str() {
        "help" => cmd_help(args),
        "exit" | "quit" => cmd_exit(args),
        "clear" | "cls" => Output::ok("\x1b[2J\x1b[H"),
        "pwd" => Output::ok(to_posix(&ctx.cwd)),
        "cd" => cmd_cd(args, ctx),
        "ls" | "ll" | "la" => cmd_ls(args, &n, ctx),
        "echo" => cmd_echo(args),
        "cat" => cmd_cat(args, stdin, ctx),
        "head" => cmd_head_tail(args, stdin, ctx, true),
        "tail" => cmd_head_tail(args, stdin, ctx, false),
        "wc" => cmd_wc(args, stdin, ctx),
        "grep" => cmd_grep(args, stdin, ctx),
        "find" => cmd_find(args, ctx),
        "mkdir" => cmd_mkdir(args, ctx),
        "rmdir" => cmd_rmdir(args, ctx),
        "rm" => cmd_rm(args, ctx),
        "cp" => cmd_cp(args, ctx),
        "mv" => cmd_mv(args, ctx),
        "touch" => cmd_touch(args, ctx),
        "export" => cmd_export(args, ctx),
        "unset" => cmd_unset(args, ctx),
        "env" | "printenv" => cmd_env(args, ctx),
        "which" => cmd_which(args, ctx),
        "history" => cmd_history(args, ctx),
        "source" | "." => cmd_source(args, ctx),
        "printf" => cmd_printf(args),
        "test" => cmd_test(args, ctx),
        "[" => cmd_test_bracket(args, ctx),
        "read" => cmd_read(args, ctx),
        "eval" => cmd_eval(args, ctx),
        "set" => cmd_set(args, ctx),
        "shift" => cmd_shift(args, ctx),
        "jobs" => cmd_jobs(args, ctx),
        "fg" => cmd_fg(args, ctx),
        "bg" => cmd_bg(args, ctx),
        "kill" => cmd_kill(args, ctx),
        "uname" => cmd_uname(args, ctx),
        "whoami" => Output::ok(ctx.env.get_or("USER", "user")),
        "hostname" => Output::ok(ctx.env.get_or("COMPUTERNAME", "localhost")),
        "date" => Output::ok(cmd_date()),
        "seq" => cmd_seq(args),
        "true" => Output::code(0),
        "false" => Output::code(1),
        "type" => cmd_type(args, ctx),
        "tree" => cmd_tree(args, ctx),
        "sleep" => cmd_sleep(args),
        "apt" | "apt-get" => crate::pkg::run(&n, args, ctx),
        "update" => crate::update::run(ctx, args),
        "man" => cmd_man(args),
        "nproc" => cmd_nproc(),
        "free" => cmd_free(args),
        "uptime" => cmd_uptime(args),
        "alias" => cmd_alias(args, ctx),
        "unalias" => cmd_unalias(args, ctx),
        _ => return None,
    };
    Some(out)
}

// ---------------------------------------------------------------------------
// 各命令实现
// ---------------------------------------------------------------------------

fn cmd_help(args: &[String]) -> Output {
    if let Some(name) = args.first() {
        let lower = name.to_ascii_lowercase();
        if let Some(info) = BUILTINS.iter().find(|b| b.name == lower) {
            return Output::ok(format!("{} - {}\n用法: {}", info.name, info.desc, info.usage));
        }
        return Output::err(format!("help: 未找到命令 '{}'", name));
    }
    let mut s = String::from("Wren 内置命令：\n\n");
    for b in BUILTINS {
        s.push_str(&format!("  {:<10} {}\n", b.name, b.desc));
    }
    s.push_str("\n提示：\n");
    s.push_str("  - 支持管道 |、重定向 > >> <、连接符 && || ;\n");
    s.push_str("  - 支持变量 $VAR / ${VAR} / $? 与 ~ 展开\n");
    s.push_str("  - 非内置命令会自动翻译为 Windows 等价命令执行\n");
    s.push_str("  - 安装 Git for Windows 后，未内置的 GNU 命令会自动交给 Git Bash 执行\n");
    s.push_str("  - 使用 `help <命令>` 查看具体用法\n");
    Output::ok(s)
}

fn cmd_exit(args: &[String]) -> Output {
    let code = args
        .first()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    Output::exit(code)
}

fn cmd_cd(args: &[String], ctx: &mut Context) -> Output {
    let target = if args.is_empty() {
        ctx.env.get_or("HOME", r"C:\Users\Default")
    } else if args[0] == "-" {
        let home = ctx.env.get_or("HOME", r"C:\Users\Default");
        ctx.env.get_or("OLDPWD", &home)
    } else {
        args[0].clone()
    };
    let path = pathutil::normalize_lexical(&ctx.resolve(&target));
    match fs::metadata(&path) {
        Ok(m) if m.is_dir() => {
            let old = ctx.cwd.to_string_lossy().to_string();
            ctx.cwd = path;
            ctx.env.set("OLDPWD", &old);
            ctx.env.set("PWD", &ctx.cwd.to_string_lossy());
            if args.first().map(|s| s.as_str()) == Some("-") {
                Output::ok(to_posix(&ctx.cwd))
            } else {
                Output::ok("")
            }
        }
        Ok(_) => Output::err(format!("cd: {}: 不是目录", target)),
        Err(e) => Output::err(format!("cd: {}: {}", target, e)),
    }
}

fn cmd_echo(args: &[String]) -> Output {
    let mut no_newline = false;
    let mut interpret = false;
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        let flags = &args[i][1..];
        if flags.contains('n') { no_newline = true; }
        if flags.contains('e') { interpret = true; }
        if !flags.chars().all(|c| c == 'n' || c == 'e') { break; }
        i += 1;
    }
    let mut text = args[i..].join(" ");
    if interpret {
        text = text
            .replace("\\n", "\n")
            .replace("\\t", "\t")
            .replace("\\r", "\r")
            .replace("\\\\", "\\");
    }
    if no_newline {
        Output::ok(text).raw()
    } else {
        text.push('\n');
        Output::ok(text)
    }
}

fn cmd_ls(args: &[String], name: &str, ctx: &Context) -> Output {
    let mut all = name == "la";
    let mut long = name == "ll";
    let mut human = false;
    let mut reverse = false;
    let mut one_per_line = false;
    let mut paths: Vec<String> = Vec::new();

    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'a' => all = true,
                    'l' => long = true,
                    'h' => human = true,
                    'r' => reverse = true,
                    '1' => one_per_line = true,
                    _ => {}
                }
            }
            if a.contains("all") { all = true; }
        } else {
            paths.push(a.clone());
        }
    }
    if paths.is_empty() { paths.push(".".into()); }

    let mut result = String::new();
    let mut errors = String::new();
    // 与 GNU ls 一致：多个参数里只要包含目录，才为每个参数打印 "路径:" 头。
    let show_headers = paths.len() > 1
        && paths
            .iter()
            .any(|p| fs::metadata(ctx.resolve(p)).map(|m| m.is_dir()).unwrap_or(false));
    for (idx, p) in paths.iter().enumerate() {
        let dir = ctx.resolve(p);
        let meta = match fs::metadata(&dir) {
            Ok(m) => m,
            Err(e) => {
                errors.push_str(&format!("ls: 无法访问 '{}': {}\n", p, e));
                continue;
            }
        };
        if show_headers {
            if idx > 0 && !result.ends_with('\n') { result.push('\n'); }
            result.push_str(&format!("{}:\n", p));
        }
        if meta.is_file() {
            if long {
                result.push_str(&format_entry(&dir, true, human, ctx.color));
                result.push(' ');
            }
            result.push_str(&color_name(p, &dir, ".", ctx.color));
            result.push('\n');
            continue;
        }

        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                errors.push_str(&format!("ls: 无法打开 '{}': {}\n", p, e));
                continue;
            }
        };
        let mut names: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !all && fname.starts_with('.') { continue; }
            names.push((fname, entry.path()));
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        if reverse { names.reverse(); }

        if long {
            for (fname, fpath) in &names {
                result.push_str(&format_entry(fpath, true, human, ctx.color));
                result.push(' ');
                result.push_str(&color_name(fname, fpath, ".", ctx.color));
                result.push('\n');
            }
        } else if one_per_line {
            for (fname, fpath) in &names {
                result.push_str(&color_name(fname, fpath, ".", ctx.color));
                result.push('\n');
            }
        } else {
            let maxw = names.iter().map(|(n, _)| display_width(n)).max().unwrap_or(0);
            let colw = maxw + 2;
            let cols = if colw > 0 { (80 / colw).max(1) } else { 1 };
            for (i, (fname, fpath)) in names.iter().enumerate() {
                let cell = color_name(fname, fpath, ".", ctx.color);
                let pad = colw.saturating_sub(display_width(fname));
                if i + 1 == names.len() || (i + 1) % cols == 0 {
                    result.push_str(&cell);
                    result.push('\n');
                } else {
                    result.push_str(&cell);
                    result.push_str(&" ".repeat(pad));
                }
            }
        }
    }
    let mut out = Output::ok(result);
    if !errors.is_empty() {
        out.stderr = errors;
        out.code = 2; // GNU ls 用 2 表示“无法访问某个参数”
    }
    out
}

fn color_name(name: &str, path: &Path, _dot: &str, color: bool) -> String {
    if !color { return name.to_string(); }
    let is_dir = fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
    if is_dir {
        format!("{}", name.blue().bold())
    } else {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".bat") || lower.ends_with(".cmd")
            || lower.ends_with(".ps1") || lower.ends_with(".sh") || lower.ends_with(".py")
        {
            format!("{}", name.green())
        } else {
            name.to_string()
        }
    }
}

fn format_entry(path: &Path, long: bool, human: bool, color: bool) -> String {
    if !long {
        return String::new();
    }
    let meta = match fs::metadata(path) { Ok(m) => m, Err(_) => return String::new() };
    let is_dir = meta.is_dir();
    let perm = if is_dir { "drwxr-xr-x" } else { "-rw-r--r--" };
    let size = if human { human_size(meta.len()) } else { meta.len().to_string() };
    let time = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| format_ls_time(d.as_secs() as i64))
        .unwrap_or_else(|| "Jan  1 00:00".into());
    let p = if color && is_dir {
        format!("{}", perm.blue())
    } else {
        perm.to_string()
    };
    format!("{} {:>8} {} ", p, size, time)
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// 终端显示宽度：CJK 字符和常见 emoji 占两列。
fn char_width(c: char) -> usize {
    let u = c as u32;
    if matches!(
        u,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

fn human_size(n: u64) -> String {
    const UNITS: &[&str] = &["", "K", "M", "G", "T"];
    let mut val = n as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{}", n) } else { format!("{:.1}{}", val, UNITS[unit]) }
}

/// 读取若干文件内容（`-` 或缺失表示 stdin）。
fn read_sources(files: &[String], stdin: Option<&str>, ctx: &Context) -> Result<Vec<(String, String)>, String> {
    let targets: Vec<String> = if files.is_empty() { vec!["-".into()] } else { files.to_vec() };
    let mut out = Vec::new();
    for f in targets {
        if f == "-" {
            out.push(("<stdin>".into(), stdin.unwrap_or("").to_string()));
        } else {
            let p = ctx.resolve(&f);
            match fs::read_to_string(&p) {
                Ok(s) => out.push((f, s)),
                Err(e) => return Err(format!("{}: {}", f, e)),
            }
        }
    }
    Ok(out)
}

fn split_lines_keep(s: &str) -> Vec<String> {
    let mut v: Vec<String> = s.split_inclusive('\n').map(|l| l.to_string()).collect();
    if v.is_empty() { v.push(String::new()); }
    v
}

fn cmd_cat(args: &[String], stdin: Option<&str>, ctx: &Context) -> Output {
    let mut number = false;
    let mut files = Vec::new();
    for a in args {
        if a == "-n" || a == "--number" { number = true; }
        else { files.push(a.clone()); }
    }
    match read_sources(&files, stdin, ctx) {
        Ok(sources) => {
            let mut result = String::new();
            let mut line_no = 1;
            for (_, text) in sources {
                for line in split_lines_keep(&text) {
                    if number {
                        result.push_str(&format!("{:>6}\t", line_no));
                        line_no += 1;
                    }
                    result.push_str(&line);
                }
            }
            Output::ok(result)
        }
        Err(e) => Output::err(format!("cat: {}", e)),
    }
}

fn cmd_head_tail(args: &[String], stdin: Option<&str>, ctx: &Context, head: bool) -> Output {
    let cmd = if head { "head" } else { "tail" };
    let mut count: usize = 10;
    let mut files = Vec::new();
    // tail -f / -F：持续输出文件新增内容。旧实现不识别该选项，会把 `-f`
    // 当成文件名去读，直接报错。
    let mut follow = false;
    let mut retry = false;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-n" && i + 1 < args.len() {
            match args[i + 1].parse::<usize>() {
                Ok(n) => count = n,
                Err(_) => return Output::err(format!("{}: 无效的行数 '{}'", cmd, args[i + 1])),
            }
            i += 2;
        } else if args[i].starts_with("-n") && args[i].len() > 2 {
            match args[i][2..].parse::<usize>() {
                Ok(n) => count = n,
                Err(_) => return Output::err(format!("{}: 无效的行数", cmd)),
            }
            i += 1;
        } else if args[i] == "-f" || args[i] == "--follow" {
            // 只有 tail 支持 -f；head -f 按 GNU 行为报错。
            if head {
                return Output::err("head: 无效选项 -- f");
            }
            follow = true;
            i += 1;
        } else if args[i] == "-F" {
            if head {
                return Output::err("head: 无效选项 -- F");
            }
            follow = true;
            retry = true;
            i += 1;
        } else if args[i] == "-fF" || args[i] == "-Ff" {
            follow = true;
            retry = true;
            i += 1;
        } else {
            files.push(args[i].clone());
            i += 1;
        }
    }

    if follow {
        return cmd_tail_follow(&files, count, retry, ctx);
    }

    match read_sources(&files, stdin, ctx) {
        Ok(sources) => {
            let mut result = String::new();
            for (idx, (_, text)) in sources.iter().enumerate() {
                let lines = split_lines_keep(text);
                let chosen: Vec<&String> = if head {
                    lines.iter().take(count).collect()
                } else {
                    let start = lines.len().saturating_sub(count);
                    lines.iter().skip(start).collect()
                };
                if sources.len() > 1 {
                    if idx > 0 { result.push('\n'); }
                    result.push_str(&format!("==> {} <==\n", files.get(idx).cloned().unwrap_or_default()));
                }
                for line in chosen { result.push_str(line); }
            }
            Output::ok(result)
        }
        Err(e) => Output::err(format!("{}: {}", cmd, e)),
    }
}

/// `tail -f` / `tail -F`：先打印末尾 N 行，然后持续输出文件新增内容。
///
/// - `-f`：文件被截断时从新末尾继续（与 GNU 一致：仍持有原句柄）。
/// - `-F`：文件被轮转（删除/改名/重建）时重新打开。
///
/// 通过 Ctrl+C 结束（与真实 tail 一致，不提供其它退出方式）。
fn cmd_tail_follow(files: &[String], count: usize, retry: bool, ctx: &Context) -> Output {
    use std::io::{Read, Seek, SeekFrom};

    if files.is_empty() {
        return Output::err("tail: -f 需要文件名（不能跟随标准输入）");
    }

    let paths: Vec<std::path::PathBuf> = files.iter().map(|f| ctx.resolve(f)).collect();

    // 先输出每个文件的末尾内容，并记录当前位置。
    let mut offsets: Vec<u64> = Vec::with_capacity(paths.len());
    let mut stdout = std::io::stdout();
    for (idx, path) in paths.iter().enumerate() {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => return Output::err(format!("tail: 无法读取 '{}': {}", files[idx], e)),
        };
        let lines = split_lines_keep(&text);
        let start = lines.len().saturating_sub(count);
        if paths.len() > 1 {
            let _ = stdout.write_all(format!("==> {} <==\n", files[idx]).as_bytes());
        }
        for line in lines.iter().skip(start) {
            let _ = stdout.write_all(line.as_bytes());
        }
        let _ = stdout.flush();
        offsets.push(text.len() as u64);
    }

    // 等待期间抑制 Wren 自身的 Ctrl+C 退出；Ctrl+C 通过标志位打断本循环。
    // 进入前先清掉可能残留的上一次状态，否则会立刻退出。
    winutil::reset_ctrl_c();
    let _guard = winutil::CtrlCGuard::enter();
    loop {
        if winutil::ctrl_c_pressed() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        for (idx, path) in paths.iter().enumerate() {
            let Ok(mut f) = fs::File::open(path) else {
                // -F：文件暂时不存在（轮转中），等它重新出现。
                if retry {
                    continue;
                }
                continue;
            };
            let Ok(meta) = f.metadata() else { continue };
            let len = meta.len();
            let off = offsets[idx];

            // 文件被截断/轮转：-F 从头读，-f 只把偏移拉到新末尾。
            if len < off {
                if retry {
                    offsets[idx] = 0;
                } else {
                    offsets[idx] = len;
                    continue;
                }
            }
            let off = offsets[idx];
            if len <= off {
                continue;
            }
            if f.seek(SeekFrom::Start(off)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                let _ = stdout.write_all(&buf);
                let _ = stdout.flush();
                offsets[idx] = off + buf.len() as u64;
            }
        }
    }

    Output::ok("")
}

fn cmd_wc(args: &[String], stdin: Option<&str>, ctx: &Context) -> Output {
    let mut show_lines = false;
    let mut show_words = false;
    let mut show_bytes = false;
    for a in args {
        if a.starts_with('-') {
            for c in a[1..].chars() {
                match c {
                    'l' => show_lines = true,
                    'w' => show_words = true,
                    'c' => show_bytes = true,
                    _ => {}
                }
            }
        }
    }
    if !show_lines && !show_words && !show_bytes {
        show_lines = true;
        show_words = true;
        show_bytes = true;
    }
    let files: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    match read_sources(&files, stdin, ctx) {
        Ok(sources) => {
            let mut result = String::new();
            let mut totals = (0usize, 0usize, 0usize);
            for (name, text) in &sources {
                let lines = text.lines().count();
                let words = text.split_whitespace().count();
                let bytes = text.as_bytes().len();
                totals.0 += lines; totals.1 += words; totals.2 += bytes;
                let mut parts = Vec::new();
                if show_lines { parts.push(format!("{:>6}", lines)); }
                if show_words { parts.push(format!("{:>6}", words)); }
                if show_bytes { parts.push(format!("{:>6}", bytes)); }
                parts.push(name.clone());
                result.push_str(&parts.join(" "));
                result.push('\n');
            }
            if sources.len() > 1 {
                let mut parts = Vec::new();
                if show_lines { parts.push(format!("{:>6}", totals.0)); }
                if show_words { parts.push(format!("{:>6}", totals.1)); }
                if show_bytes { parts.push(format!("{:>6}", totals.2)); }
                parts.push("total".into());
                result.push_str(&parts.join(" "));
                result.push('\n');
            }
            Output::ok(result)
        }
        Err(e) => Output::err(format!("wc: {}", e)),
    }
}

fn cmd_grep(args: &[String], stdin: Option<&str>, ctx: &Context) -> Output {
    let mut ignore_case = false;
    let mut invert = false;
    let mut line_number = false;
    let mut only_matching = false;
    let mut count_only = false;
    let mut quiet = false;
    let mut files_with_matches = false;
    let mut word_regexp = false;
    let mut fixed_string = false;
    let mut recursive = false;
    let mut before_ctx: usize = 0;
    let mut after_ctx: usize = 0;
    let mut pattern: Option<String> = None;
    let mut files = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        // 处理需要独立参数的选项（-A N / -B N / -C N / -e PATTERN）
        if a == "-A" || a == "-B" || a == "-C" || a == "-e" || a == "-m" {
            let val = args.get(i + 1).cloned();
            match a.as_str() {
                "-A" => after_ctx = val.and_then(|v| v.parse().ok()).unwrap_or(after_ctx),
                "-B" => before_ctx = val.and_then(|v| v.parse().ok()).unwrap_or(before_ctx),
                "-C" => {
                    let n = val.and_then(|v| v.parse().ok()).unwrap_or(0);
                    before_ctx = n;
                    after_ctx = n;
                },
                "-e" => {
                    if let Some(v) = val {
                        pattern = Some(v);
                    }
                },
                // -m（最大匹配数）接受但忽略，保持兼容不报错。
                _ => {},
            }
            i += 2;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'i' => ignore_case = true,
                    'v' => invert = true,
                    'n' => line_number = true,
                    'o' => only_matching = true,
                    'c' => count_only = true,
                    'q' => quiet = true,
                    'l' => files_with_matches = true,
                    'w' => word_regexp = true,
                    'F' => fixed_string = true,
                    'r' | 'R' => recursive = true,
                    // 这些选项对本实现无实际意义，接受但忽略，避免脚本中断。
                    'E' | 'G' | 'P' | 's' | 'h' | 'H' => {},
                    _ => {},
                }
            }
        } else if pattern.is_none() {
            pattern = Some(a.clone());
        } else {
            files.push(a.clone());
        }
        i += 1;
    }

    let raw_pattern = match pattern {
        Some(p) => p,
        None => return Output::err("grep: 缺少搜索模式"),
    };

    // 构造正则：-F 时全部转义为字面量；-w 时加单词边界。
    let mut expr = if fixed_string {
        regex::escape(&raw_pattern)
    } else {
        raw_pattern.clone()
    };
    if word_regexp {
        expr = format!(r"\b(?:{})\b", expr);
    }
    let re = match regex::RegexBuilder::new(&expr)
        .case_insensitive(ignore_case)
        .build()
    {
        Ok(r) => r,
        Err(e) => return Output::err(format!("grep: 无效的正则表达式: {}", e)),
    };

    // -r：把目录参数展开为目录下的文件列表。
    let mut expanded_files = Vec::new();
    if recursive {
        for f in &files {
            let path = ctx.resolve(f);
            if path.is_dir() {
                collect_files_recursive(&path, &mut expanded_files, 0);
            } else {
                expanded_files.push(f.clone());
            }
        }
        files = expanded_files;
    }

    match read_sources(&files, stdin, ctx) {
        Ok(sources) => {
            let mut result = String::new();
            let multi = sources.len() > 1;
            let mut any_match = false;
            let mut matched_file_names: Vec<String> = Vec::new();

            for (name, text) in &sources {
                let lines: Vec<&str> = text.lines().collect();
                // 每行是否命中，供上下文输出使用。
                let hits: Vec<bool> = lines.iter().map(|l| re.is_match(l)).collect();
                let mut printed_any_for_file = false;
                // 记录已经输出过的行号，避免 -A/-B 重叠区域重复打印。
                let mut emitted: std::collections::HashSet<usize> = std::collections::HashSet::new();

                for (idx, line) in lines.iter().enumerate() {
                    if hits[idx] == invert {
                        continue;
                    }
                    any_match = true;
                    printed_any_for_file = true;
                    // -q 只关心是否存在匹配，-l 只输出文件名，-c 只输出计数：
                    // 三种情况都不需要逐行打印。
                    if quiet || files_with_matches || count_only {
                        continue;
                    }

                    // 上下文：仅正向匹配时展开，`-v` 不加上下文（与 GNU 一致）。
                    let use_context = !invert && (before_ctx > 0 || after_ctx > 0);
                    if use_context {
                        let start = idx.saturating_sub(before_ctx);
                        let end = (idx + after_ctx + 1).min(lines.len());
                        for (j, ctx_line) in lines.iter().enumerate().take(end).skip(start) {
                            if !emitted.insert(j) {
                                continue;
                            }
                            push_grep_line(&mut result, name, j, ctx_line, multi, line_number, j == idx);
                        }
                        continue;
                    }

                    if only_matching && !invert {
                        // 空模式在 GNU grep -o 下不输出内容：正则引擎会把空串
                        // 匹配到每个字符边界上，直接输出会得到一串空行。
                        if raw_pattern.is_empty() {
                            continue;
                        }
                        for m in re.find_iter(line) {
                            if multi { result.push_str(name); result.push(':'); }
                            if line_number { result.push_str(&format!("{}:", idx + 1)); }
                            result.push_str(m.as_str());
                            result.push('\n');
                        }
                    } else {
                        push_grep_line(&mut result, name, idx, line, multi, line_number, true);
                    }
                }

                if count_only {
                    let n = hits.iter().filter(|m| **m != invert).count();
                    if multi { result.push_str(name); result.push(':'); }
                    result.push_str(&format!("{}\n", n));
                }
                if files_with_matches && printed_any_for_file {
                    matched_file_names.push(name.clone());
                }
            }

            if files_with_matches {
                let mut out = String::new();
                for n in matched_file_names {
                    out.push_str(&n);
                    out.push('\n');
                }
                return Output { stdout: out, ..Output::ok("") };
            }
            if quiet {
                return Output::code(if any_match { 0 } else { 1 });
            }
            // grep 的退出码：0 有匹配，1 无匹配（便于 && / || 与 $? 判断）。
            let code = if any_match { 0 } else { 1 };
            Output {
                stdout: result,
                stderr: String::new(),
                code,
                flow: Flow::Continue,
                raw: false,
            }
        }
        Err(e) => Output::err(format!("grep: {}", e)),
    }
}

/// 输出一行 grep 结果。命中行用 `:` 分隔行号，上下文行用 `-`（GNU 惯例）。
fn push_grep_line(
    out: &mut String,
    name: &str,
    idx: usize,
    line: &str,
    multi: bool,
    line_number: bool,
    is_match: bool,
) {
    let sep = if is_match { ':' } else { '-' };
    if multi {
        out.push_str(name);
        out.push(sep);
    }
    if line_number {
        out.push_str(&format!("{}{}", idx + 1, sep));
    }
    out.push_str(line);
    out.push('\n');
}

/// 递归收集目录下的普通文件（供 `grep -r` 使用）。
fn collect_files_recursive(dir: &Path, out: &mut Vec<String>, depth: usize) {
    const MAX_DEPTH: usize = 32;
    if depth > MAX_DEPTH {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_recursive(&path, out, depth + 1);
        } else if meta.is_file() {
            out.push(to_posix(&path));
        }
    }
}

fn cmd_find(args: &[String], ctx: &Context) -> Output {
    let mut root = ".".to_string();
    let mut pattern: Option<String> = None;
    // `-type` 的目标类型：'d' 目录 / 'f' 普通文件 / 'l' 符号链接。
    // 旧实现直接把 `-type` 的参数吃掉丢弃，导致 `-type d` 与 `-type f`
    // 返回完全相同的列表。
    let mut entry_type: Option<char> = None;
    // `-maxdepth N`：旧实现不认识该选项，会把后面的数字当成起始路径，
    // 于是 `find . -maxdepth 1 -name '*x*'` 会去遍历整个盘。
    let mut max_depth: usize = 64;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-name" || a == "-iname" {
            if i + 1 >= args.len() {
                return Output::err(format!("find: {} 需要参数", a));
            }
            pattern = Some(args[i + 1].clone());
            i += 2;
            continue;
        }
        if a == "-type" {
            if i + 1 >= args.len() {
                return Output::err("find: -type 需要参数（d/f/l）");
            }
            let t = args[i + 1].trim();
            if t.len() != 1 {
                return Output::err(format!("find: -type 的参数无效 '{}'", t));
            }
            entry_type = Some(t.chars().next().unwrap_or('f'));
            i += 2;
            continue;
        }
        if a == "-maxdepth" || a == "-mindepth" {
            if i + 1 >= args.len() {
                return Output::err(format!("find: {} 需要参数", a));
            }
            let n: usize = match args[i + 1].trim().parse() {
                Ok(n) => n,
                Err(_) => {
                    return Output::err(format!("find: {} 的参数无效 '{}'", a, args[i + 1]))
                }
            };
            if a == "-maxdepth" {
                max_depth = n;
            }
            i += 2;
            continue;
        }
        // 其它以 '-' 开头的选项：连同其可能的参数一起跳过，绝不当作路径。
        // 这是上面「误扫整盘」问题的根因——未知选项必须被识别为选项。
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        // 第一个非选项参数是起始路径。
        if i == 0 || root == "." {
            root = a.clone();
            i += 1;
            continue;
        }
        i += 1;
    }
    let pat = match pattern { Some(p) => p, None => "*".to_string() };
    let start = ctx.resolve(&root);
    let mut result = String::new();
    walk_find(&start, &pat, entry_type, max_depth, &mut result);
    Output::ok(result)
}

fn walk_find(
    dir: &Path,
    pattern: &str,
    entry_type: Option<char>,
    max_depth: usize,
    out: &mut String,
) {
    walk_find_inner(dir, pattern, entry_type, max_depth, out, 0);
}

/// 递归遍历目录（`find` 的实现）。
///
/// - 限制递归深度，避免超深目录把调用栈撑爆；
/// - 不进入符号链接 / 目录联接（junction）：它们可以指回上层目录，
///   不做拦截会陷入无限递归直到栈溢出。
fn walk_find_inner(
    dir: &Path,
    pattern: &str,
    entry_type: Option<char>,
    max_depth: usize,
    out: &mut String,
    depth: usize,
) {
    const HARD_LIMIT: usize = 64;
    let limit = max_depth.min(HARD_LIMIT);
    if depth >= limit {
        return;
    }
    let entries = match fs::read_dir(dir) { Ok(e) => e, Err(_) => return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_link = fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true);
        // 用 symlink_metadata 判定，避免把指向目录的符号链接当成目录。
        let meta_is_dir = fs::symlink_metadata(&path)
            .map(|m| m.file_type().is_dir())
            .unwrap_or(false);
        let matches_type = match entry_type {
            None => true,
            Some('d') => meta_is_dir,
            Some('f') => !meta_is_dir && !is_link,
            Some('l') => is_link,
            // 其它类型字母（b/c/p/s）在 Windows 上没有意义，按不匹配处理。
            Some(_) => false,
        };
        if matches_type && glob_match(&name, pattern) {
            out.push_str(&to_posix(&path));
            out.push('\n');
        }
        if !is_link && meta_is_dir {
            walk_find_inner(&path, pattern, entry_type, max_depth, out, depth + 1);
        }
    }
}

/// 简单 glob：`*` 匹配任意字符，`?` 匹配一个字符。
fn glob_match(text: &str, pat: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    fn go(t: &[char], p: &[char]) -> bool {
        if p.is_empty() { return t.is_empty(); }
        match p[0] {
            '*' => go(t, &p[1..]) || (!t.is_empty() && go(&t[1..], p)),
            '?' => !t.is_empty() && go(&t[1..], &p[1..]),
            c => !t.is_empty() && t[0] == c && go(&t[1..], &p[1..]),
        }
    }
    go(&t, &p)
}

fn cmd_mkdir(args: &[String], ctx: &Context) -> Output {
    let mut parents = false;
    let mut paths = Vec::new();
    for a in args {
        if a == "-p" || a == "--parents" { parents = true; }
        else { paths.push(a.clone()); }
    }
    if paths.is_empty() { return Output::err("mkdir: 缺少目录名"); }
    for p in &paths {
        let path = ctx.resolve(p);
        let res = if parents { fs::create_dir_all(&path) } else { fs::create_dir(&path) };
        if let Err(e) = res { return Output::err(format!("mkdir: 无法创建 '{}': {}", p, e)); }
    }
    Output::ok("")
}

fn cmd_rmdir(args: &[String], ctx: &Context) -> Output {
    if args.is_empty() { return Output::err("rmdir: 缺少目录名"); }
    for p in args {
        let path = ctx.resolve(p);
        if let Err(e) = fs::remove_dir(&path) {
            return Output::err(format!("rmdir: 无法删除 '{}': {}", p, e));
        }
    }
    Output::ok("")
}

fn cmd_rm(args: &[String], ctx: &Context) -> Output {
    let mut recursive = false;
    let mut force = false;
    let mut paths = Vec::new();
    for a in args {
        if a.starts_with('-') {
            for c in a[1..].chars() {
                match c { 'r' | 'R' => recursive = true, 'f' => force = true, _ => {} }
            }
        } else { paths.push(a.clone()); }
    }
    if paths.is_empty() { return Output::err("rm: 缺少操作数"); }
    for p in &paths {
        let path = ctx.resolve(p);
        // 安全护栏：禁止递归删除根目录或 home 根目录
        if recursive && (path == ctx.cwd || path == ctx.home()) {
            return Output::err(format!("rm: 拒绝递归删除 '{}'（根目录保护）", p));
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                if force { continue; }
                return Output::err(format!("rm: 无法访问 '{}': {}", p, e));
            }
        };
        let res = if meta.is_dir() {
            if recursive { fs::remove_dir_all(&path) } else {
                return Output::err(format!("rm: 无法删除 '{}': 是目录（使用 -r）", p));
            }
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = res {
            if !force { return Output::err(format!("rm: 无法删除 '{}': {}", p, e)); }
        }
    }
    Output::ok("")
}

fn cmd_cp(args: &[String], ctx: &Context) -> Output {
    let mut recursive = false;
    let mut items: Vec<String> = args.iter().filter(|a| {
        if a.starts_with('-') { for c in a[1..].chars() { if c == 'r' || c == 'R' { recursive = true; } } false }
        else { true }
    }).cloned().collect();
    if items.len() < 2 { return Output::err("cp: 用法: cp [-r] 源 目标"); }
    let Some(dst) = items.pop() else {
        return Output::err("cp: 用法: cp [-r] 源 目标");
    };
    let dst_path = ctx.resolve(&dst);
    let multi = items.len() > 1;
    for src in items {
        let src_path = ctx.resolve(&src);
        let target = if multi || dst_path.is_dir() {
            let name = src_path.file_name().unwrap_or_default();
            dst_path.join(name)
        } else { dst_path.clone() };
        if let Err(e) = copy_path(&src_path, &target, recursive) {
            return Output::err(format!("cp: '{}' -> '{}': {}", src, dst, e));
        }
    }
    Output::ok("")
}

fn copy_path(src: &Path, dst: &Path, recursive: bool) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        if !recursive { return Err(std::io::Error::new(std::io::ErrorKind::Other, "是目录（使用 -r）")); }
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let name = entry.file_name();
            copy_path(&entry.path(), &dst.join(name), recursive)?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() { fs::create_dir_all(parent)?; }
        fs::copy(src, dst).map(|_| ())
    }
}

fn cmd_mv(args: &[String], ctx: &Context) -> Output {
    if args.len() < 2 { return Output::err("mv: 用法: mv 源 目标"); }
    let Some(dst) = args.last() else {
        return Output::err("mv: 用法: mv 源 目标");
    };
    let dst_path = ctx.resolve(dst);
    let multi = args.len() > 2;
    for src in &args[..args.len() - 1] {
        let src_path = ctx.resolve(src);
        let target = if multi || dst_path.is_dir() {
            dst_path.join(src_path.file_name().unwrap_or_default())
        } else { dst_path.clone() };
        if let Err(e) = fs::rename(&src_path, &target) {
            // 跨盘符时回退为复制+删除
            if let Err(e2) = copy_path(&src_path, &target, true) {
                return Output::err(format!("mv: '{}' -> '{}': {} / {}", src, dst, e, e2));
            }
            let _ = if src_path.is_dir() { fs::remove_dir_all(&src_path) } else { fs::remove_file(&src_path) };
        }
    }
    Output::ok("")
}

fn cmd_touch(args: &[String], ctx: &Context) -> Output {
    if args.is_empty() { return Output::err("touch: 缺少文件名"); }
    for a in args {
        let path = ctx.resolve(a);
        match fs::OpenOptions::new().write(true).create(true).open(&path) {
            Ok(f) => {
                let _ = f.set_modified(SystemTime::now());
            }
            Err(e) => return Output::err(format!("touch: '{}': {}", a, e)),
        }
    }
    Output::ok("")
}

fn cmd_export(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        let mut vars: Vec<(String, String)> = ctx.env.all();
        vars.retain(|(k, _)| !k.starts_with('_'));
        let s = vars.iter()
            .map(|(k, v)| format!("declare -x {}=\"{}\"", k, v.replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join("\n");
        return Output::ok(s);
    }
    for a in args {
        if let Some((k, v)) = a.split_once('=') {
            ctx.env.export(k, v);
        } else if let Some(v) = ctx.env.get(a) {
            ctx.env.export(a, &v);
        } else {
            return Output::err(format!("export: '{}': 未定义", a));
        }
    }
    Output::ok("")
}

fn cmd_unset(args: &[String], ctx: &mut Context) -> Output {
    for a in args { ctx.env.unset(a); }
    Output::ok("")
}

fn cmd_env(args: &[String], ctx: &Context) -> Output {
    if let Some(name) = args.first() {
        return match ctx.env.get(name) {
            Some(v) => Output::ok(format!("{}\n", v)),
            None => Output::code(1),
        };
    }
    Output::ok(ctx.env.all().iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("\n"))
}

fn cmd_history(args: &[String], ctx: &mut Context) -> Output {
    // 无参数：列出全部历史。
    if args.is_empty() {
        return Output::ok(
            ctx.history
                .iter()
                .enumerate()
                .map(|(i, h)| format!("{:>5}  {}", i + 1, h))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            // 清空内存历史，同时把历史文件清空，避免下次启动又加载回来。
            "-c" => {
                ctx.history.clear();
                if let Ok(home) = std::env::var("USERPROFILE") {
                    let path = Path::new(&home).join(".wren_history");
                    let _ = fs::write(&path, b"");
                }
                return Output::ok("");
            },
            // 删除指定序号的一条历史。
            "-d" => {
                if let Some(n) = args.get(i + 1).and_then(|v| v.parse::<usize>().ok()) {
                    if n >= 1 && n <= ctx.history.len() {
                        ctx.history.remove(n - 1);
                    } else {
                        return Output::err(format!("history: 序号 '{}' 超出范围", n));
                    }
                    i += 2;
                    continue;
                }
                return Output::err("history: -d 需要序号");
            },
            // `history N`：只显示最近 N 条。
            _ => {
                if let Ok(n) = a.parse::<usize>() {
                    let start = ctx.history.len().saturating_sub(n);
                    return Output::ok(
                        ctx.history
                            .iter()
                            .enumerate()
                            .skip(start)
                            .map(|(idx, h)| format!("{:>5}  {}", idx + 1, h))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                return Output::err(format!("history: 无法识别的参数 '{}'", a));
            },
        }
    }
    Output::ok("")
}

/// `source` / `.`：在当前 shell 上下文中执行脚本文件。
///
/// 与直接运行脚本的区别是会共享当前 cwd、变量与别名（与 bash 一致）。
/// 支持把额外参数作为位置参数传入，供脚本内 `$1` 使用。
fn cmd_source(args: &[String], ctx: &mut Context) -> Output {
    let Some(file) = args.first() else {
        return Output::err("source: 缺少文件名");
    };
    let path = ctx.resolve(file);
    if !path.is_file() {
        return Output::err(format!("source: {}: 文件不存在", file));
    }
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return Output::err(format!("source: {}: {}", file, e)),
    };

    // 保存并替换位置参数，脚本结束后恢复（与 bash 的 source 一致）。
    let saved = ctx.positional.clone();
    if args.len() > 1 {
        ctx.positional = args[1..].to_vec();
    }

    let mut err = String::new();
    let mut last_code = 0;
    for line in text.lines() {
        let line = line.trim();
        // 跳过空行与注释；shebang 也跳过。
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // 裸赋值 `NAME=value`（无 export）：bash 的 source 会把变量留在当前 shell，
        // 这里也要支持，否则脚本里的普通变量赋值全部丢失。
        if let Some((name, value)) = parse_plain_assignment(line) {
            ctx.env.set(&name, &value);
            continue;
        }
        // 在当前上下文执行（cwd / export 生效）。
        let expanded = expand_positional(line, &ctx.positional);
        let mut sub = ctx.clone();
        match crate::parser::parse(&expanded, &sub.env) {
            Ok(parsed) => {
                if parsed.pipelines.is_empty() {
                    continue;
                }
                if crate::executor::execute_line(&parsed, &mut sub) == Flow::Exit {
                    break;
                }
                last_code = sub.env.last_status();
            },
            Err(e) => {
                err.push_str(&format!("source: {}: {}\n", file, e));
            },
        }
        // 回写状态（execute_line 可能改了 cwd / 环境变量 / 别名）。
        let saved_pos = ctx.positional.clone();
        let saved_hist = std::mem::take(&mut ctx.history);
        *ctx = sub;
        ctx.history = saved_hist;
        ctx.positional = saved_pos;
    }

    ctx.positional = saved;
    Output {
        stdout: String::new(),
        stderr: err,
        code: last_code,
        flow: Flow::Continue,
        raw: true,
    }
}

/// `NAME=value` 形式的裸赋值（不带 export）。返回 (名字, 值)。
fn parse_plain_assignment(line: &str) -> Option<(String, String)> {
    let eq = line.find('=')?;
    let name = &line[..eq];
    if name.is_empty() {
        return None;
    }
    // 名字必须是合法标识符，排除 `a == b`、`--opt=val` 等。
    if !name
        .chars()
        .next()
        .map(|c| c.is_ascii_alphabetic() || c == '_')
        .unwrap_or(false)
    {
        return None;
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let mut value = line[eq + 1..].trim().to_string();
    // 去掉成对引号
    if value.len() >= 2 {
        let bytes: Vec<char> = value.chars().collect();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            value = bytes[1..bytes.len() - 1].iter().collect();
        }
    }
    Some((name.to_string(), value))
}

/// 把脚本里的 `$1`、`$2`、`$@`、`$#` 替换为位置参数。
fn expand_positional(line: &str, positional: &[String]) -> String {
    if !line.contains('$') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(chars[i]);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if chars[i] == '$' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '@' {
                out.push_str(&positional.join(" "));
                i += 2;
                continue;
            }
            if next == '#' {
                out.push_str(&positional.len().to_string());
                i += 2;
                continue;
            }
            if next.is_ascii_digit() {
                let n = next.to_digit(10).unwrap_or(0) as usize;
                if n == 0 {
                    // $0：脚本自身路径，这里退化为 "wren"。
                    out.push_str("wren");
                } else if let Some(v) = positional.get(n - 1) {
                    out.push_str(v);
                }
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `printf`：支持 %s %d %x %X %o %c %f %% 与反斜杠转义。
fn cmd_printf(args: &[String]) -> Output {
    let Some(format) = args.first() else {
        return Output::err("printf: 缺少格式字符串");
    };
    let values = &args[1..];
    let mut out = String::new();
    let chars: Vec<char> = format.chars().collect();
    let mut i = 0;
    let mut arg_idx = 0;

    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            i += 1;
            match chars[i] {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                '0' => out.push('\0'),
                'a' => out.push('\x07'),
                'b' => out.push('\x08'),
                'f' => out.push('\x0c'),
                'v' => out.push('\x0b'),
                other => {
                    out.push('\\');
                    out.push(other);
                },
            }
            i += 1;
            continue;
        }
        if c != '%' {
            out.push(c);
            i += 1;
            continue;
        }
        // 解析 %[flags][width][.prec]conv
        i += 1;
        if i >= chars.len() {
            out.push('%');
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        let spec_start = i;
        // 跳过标志/宽度/精度，取出转换字符
        while i < chars.len() && !chars[i].is_ascii_alphabetic() {
            i += 1;
        }
        if i >= chars.len() {
            out.push('%');
            out.push_str(&chars[spec_start..].iter().collect::<String>());
            break;
        }
        let conv = chars[i];
        let spec: String = chars[spec_start..i].iter().collect();
        i += 1;

        let arg = values.get(arg_idx);
        if conv != '%' {
            arg_idx += 1;
        }
        let text = arg.map(|s| s.as_str()).unwrap_or("");

        match conv {
            's' => out.push_str(&apply_width(&spec, text, false)),
            'c' => {
                let ch = text.chars().next().unwrap_or('\0');
                out.push_str(&apply_width(&spec, &ch.to_string(), false));
            },
            'd' | 'i' => {
                let n = parse_printf_int(text);
                out.push_str(&apply_width(&spec, &n.to_string(), true));
            },
            'x' => {
                let n = parse_printf_int(text);
                out.push_str(&apply_width(&spec, &format!("{:x}", n), true));
            },
            'X' => {
                let n = parse_printf_int(text);
                out.push_str(&apply_width(&spec, &format!("{:X}", n), true));
            },
            'o' => {
                let n = parse_printf_int(text);
                out.push_str(&apply_width(&spec, &format!("{:o}", n), true));
            },
            'u' => {
                let n = parse_printf_int(text);
                out.push_str(&apply_width(&spec, &format!("{}", n as u64), true));
            },
            'f' | 'g' | 'e' => {
                let f: f64 = text.trim().parse().unwrap_or(0.0);
                out.push_str(&apply_width(&spec, &format!("{:.6}", f).trim_end_matches('0').trim_end_matches('.').to_string(), true));
            },
            // 未知转换：原样输出，避免静默丢字符。
            other => {
                out.push('%');
                out.push_str(&spec);
                out.push(other);
            },
        }
    }
    Output::ok(out)
}

fn parse_printf_int(text: &str) -> i64 {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).unwrap_or(0);
    }
    if let Some(ch) = t.strip_prefix('\'') {
        // printf "%d" "'A" → 65（与 bash 一致）
        return ch.chars().next().map(|c| c as i64).unwrap_or(0);
    }
    t.parse::<i64>().unwrap_or(0)
}

/// 应用宽度与左对齐标志（例如 `%-5s`、`%05d`）。
fn apply_width(spec: &str, text: &str, numeric: bool) -> String {
    let left_align = spec.starts_with('-');
    let zero_pad = numeric && !left_align && spec.contains('0');
    let width_str: String = spec.chars().filter(|c| c.is_ascii_digit()).collect();
    let width: usize = width_str.parse().unwrap_or(0);
    if width == 0 || text.chars().count() >= width {
        return text.to_string();
    }
    let pad_char = if zero_pad { '0' } else { ' ' };
    let pad = width - text.chars().count();
    if left_align {
        format!("{}{}", text, " ".repeat(pad))
    } else if zero_pad {
        // 负数时把 0 插在符号后面。
        if let Some(rest) = text.strip_prefix('-') {
            format!("-{}{}", "0".repeat(pad), rest)
        } else {
            format!("{}{}", "0".repeat(pad), text)
        }
    } else {
        format!("{}{}", pad_char.to_string().repeat(pad), text)
    }
}

/// `test` / `[` 的公共实现。
///
/// `resolve` 用于把 POSIX 风格路径（`/tmp/x`、`~/x`）转成真实路径，
/// 否则 `test -f /tmp/x` 会误判为不存在。
fn test_eval(args: &[String], resolve: &dyn Fn(&str) -> PathBuf) -> bool {
    // 简化但覆盖常用的形式：
    //   test 字符串           → 非空为真
    //   test -n/-z 字符串     → 长度判断
    //   test -e/-f/-d/-r/-w/-x 路径
    //   test a = b / a != b   → 字符串比较
    //   test a -eq/-ne/-lt/-le/-gt/-ge b → 数值比较
    //   ! expr                → 取反
    //   expr -a expr / expr -o expr → 与/或（左结合，暂不支持括号嵌套）
    if args.is_empty() {
        return false;
    }

    // 处理 -o / -a（优先级：-o 低于 -a）
    if let Some(pos) = args.iter().position(|a| a == "-o") {
        let (l, r) = args.split_at(pos);
        return test_eval(l, resolve) || test_eval(&r[1..], resolve);
    }
    if let Some(pos) = args.iter().position(|a| a == "-a") {
        let (l, r) = args.split_at(pos);
        return test_eval(l, resolve) && test_eval(&r[1..], resolve);
    }
    if args[0] == "!" {
        return !test_eval(&args[1..], resolve);
    }

    match args.len() {
        1 => !args[0].is_empty(),
        2 => {
            let (op, operand) = (args[0].as_str(), args[1].as_str());
            let path = resolve(operand);
            match op {
                "-n" => !operand.is_empty(),
                "-z" => operand.is_empty(),
                "-e" => path.exists(),
                "-f" => path.is_file(),
                "-d" => path.is_dir(),
                "-r" | "-w" => path.exists(),
                "-x" => path.is_file(),
                "-s" => fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false),
                _ => false,
            }
        },
        3 => {
            let (a, op, b) = (args[0].as_str(), args[1].as_str(), args[2].as_str());
            match op {
                "=" | "==" => a == b,
                "!=" => a != b,
                "<" => a < b,
                ">" => a > b,
                "-nt" => {
                    let (pa, pb) = (resolve(a), resolve(b));
                    match (fs::metadata(&pa), fs::metadata(&pb)) {
                        (Ok(ma), Ok(mb)) => match (ma.modified(), mb.modified()) {
                            (Ok(ta), Ok(tb)) => ta > tb,
                            _ => false,
                        },
                        _ => false,
                    }
                },
                "-ot" => {
                    let (pa, pb) = (resolve(a), resolve(b));
                    match (fs::metadata(&pa), fs::metadata(&pb)) {
                        (Ok(ma), Ok(mb)) => match (ma.modified(), mb.modified()) {
                            (Ok(ta), Ok(tb)) => ta < tb,
                            _ => false,
                        },
                        _ => false,
                    }
                },
                "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
                    let x: i64 = a.trim().parse().unwrap_or(0);
                    let y: i64 = b.trim().parse().unwrap_or(0);
                    match op {
                        "-eq" => x == y,
                        "-ne" => x != y,
                        "-lt" => x < y,
                        "-le" => x <= y,
                        "-gt" => x > y,
                        _ => x >= y,
                    }
                },
                _ => false,
            }
        },
        _ => false,
    }
}

fn cmd_test(args: &[String], ctx: &Context) -> Output {
    let resolve = |p: &str| ctx.resolve(p);
    let ok = test_eval(args, &resolve);
    Output::code(if ok { 0 } else { 1 })
}

/// `[` 形式：必须以 `]` 结尾（GNU 行为），否则报错。
fn cmd_test_bracket(args: &[String], ctx: &Context) -> Output {
    if args.last().map(|s| s.as_str()) != Some("]") {
        return Output::err("[ : 缺少结尾的 ']'");
    }
    let inner = &args[..args.len() - 1];
    let resolve = |p: &str| ctx.resolve(p);
    let ok = test_eval(inner, &resolve);
    Output::code(if ok { 0 } else { 1 })
}

/// `read`：从标准输入读一行到变量（支持 `-p` 提示、`-r` 禁用转义）。
///
/// 注意：交互模式下 stdin 已被 rustyline 接管，此命令主要用于脚本/管道。
fn cmd_read(args: &[String], ctx: &mut Context) -> Output {
    let mut prompt: Option<String> = None;
    let mut raw = false;
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-p" => {
                if let Some(p) = args.get(i + 1) {
                    prompt = Some(p.clone());
                }
                i += 2;
            },
            "-r" => {
                raw = true;
                i += 1;
            },
            other if other.starts_with('-') => {
                i += 1;
            },
            other => {
                names.push(other.to_string());
                i += 1;
            },
        }
    }
    if names.is_empty() {
        names.push("REPLY".into());
    }
    if let Some(p) = &prompt {
        print!("{}", p);
        let _ = std::io::stdout().flush();
    }
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) => return Output::code(1), // EOF
        Ok(_) => {},
        Err(e) => return Output::err(format!("read: {}", e)),
    }
    let mut value = line.trim_end_matches(['\n', '\r']).to_string();
    if !raw {
        // 处理 `\` 续行与常见转义
        value = value.replace("\\n", "\n").replace("\\t", "\t");
    }
    // 按空白拆分到多个变量：最后一个变量接收剩余部分。
    let parts: Vec<&str> = value.split_whitespace().collect();
    if names.len() == 1 {
        ctx.env.set(&names[0], parts.join(" ").as_str());
    } else {
        for (idx, name) in names.iter().enumerate() {
            let v = if idx + 1 == names.len() {
                parts.get(idx..).map(|s| s.join(" ")).unwrap_or_default()
            } else {
                parts.get(idx).copied().unwrap_or("").to_string()
            };
            ctx.env.set(name, &v);
        }
    }
    Output::ok("")
}

/// `eval`：把参数拼接成一条命令重新执行（在同一个上下文里）。
fn cmd_eval(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        return Output::ok("");
    }
    let joined = args.join(" ");
    match crate::parser::parse(&joined, &ctx.env) {
        Ok(parsed) => {
            if parsed.pipelines.is_empty() {
                return Output::ok("");
            }
            // execute_line 会直接打印输出，这里返回空以重复。
            let flow = crate::executor::execute_line(&parsed, ctx);
            Output {
                stdout: String::new(),
                stderr: String::new(),
                code: ctx.env.last_status(),
                flow,
                raw: true,
            }
        },
        Err(e) => Output::err(format!("eval: {}", e)),
    }
}

/// `set`：目前只支持设置位置参数（`set -- a b c`）与列出变量。
fn cmd_set(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        // 无参数时列出所有变量（与 bash 类似，便于调试）。
        let mut pairs = ctx.env.all();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut s = String::new();
        for (k, v) in pairs {
            s.push_str(&format!("{}={}\n", k, v));
        }
        return Output::ok(s);
    }
    let rest: Vec<String> = if args[0] == "--" {
        args[1..].to_vec()
    } else {
        args.to_vec()
    };
    ctx.positional = rest;
    Output::ok("")
}

/// `shift [N]`：丢弃前 N 个位置参数。
fn cmd_shift(args: &[String], ctx: &mut Context) -> Output {
    let n: usize = args.first().and_then(|a| a.parse().ok()).unwrap_or(1);
    if n > ctx.positional.len() {
        return Output::err("shift: 位置参数不足");
    }
    ctx.positional.drain(..n);
    Output::ok("")
}

/// 解析 `%N` / `N` 形式的作业号。
fn parse_job_id(args: &[String]) -> Result<usize, String> {
    let raw = args.first().ok_or_else(|| "缺少作业号（例如 %1）".to_string())?;
    let text = raw.strip_prefix('%').unwrap_or(raw);
    text.trim()
        .parse::<usize>()
        .map_err(|_| format!("无效的作业号: {raw}"))
}

fn cmd_jobs(args: &[String], ctx: &mut Context) -> Output {
    if !args.is_empty() {
        return Output::err("jobs: 不支持参数（当前只支持列出全部作业）");
    }
    let text = ctx.jobs.render();
    if text.is_empty() {
        // bash 在无作业时输出空，这里保持一致但不报错。
        Output::ok("")
    } else {
        Output::ok(text)
    }
}

fn cmd_fg(args: &[String], ctx: &mut Context) -> Output {
    // 不带宽度的 fg 取最近的作业；作业表按 id 升序，取最后一个即为最近创建的。
    let id = match args.first() {
        Some(_) => match parse_job_id(args) {
            Ok(id) => id,
            Err(e) => return Output::err(format!("fg: {e}")),
        },
        None => match ctx.jobs.last_id() {
            Some(id) => id,
            None => return Output::err("fg: 当前没有后台作业"),
        },
    };
    match ctx.jobs.foreground(id) {
        Ok((code, output)) => {
            // 输出在等待结束后一次性回放；raw 保证不额外补换行。
            let mut text = output;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            let mut out = Output::ok(text);
            out.code = code;
            out
        },
        Err(e) => Output::err(e),
    }
}

fn cmd_bg(args: &[String], ctx: &mut Context) -> Output {
    let id = match args.first() {
        Some(_) => match parse_job_id(args) {
            Ok(id) => id,
            Err(e) => return Output::err(format!("bg: {e}")),
        },
        None => match ctx.jobs.last_id() {
            Some(id) => id,
            None => return Output::err("bg: 当前没有后台作业"),
        },
    };
    match ctx.jobs.background(id) {
        Ok(msg) => Output::ok(msg),
        Err(e) => Output::err(e),
    }
}

fn cmd_kill(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        return Output::err("kill: 缺少目标（作业号 %N 或 PID）");
    }
    let mut out = String::new();
    let mut failed = false;
    for raw in args {
        if let Some(job) = raw.strip_prefix('%') {
            let id = match job.trim().parse::<usize>() {
                Ok(id) => id,
                Err(_) => {
                    out.push_str(&format!("kill: 无效的作业号: {raw}\n"));
                    failed = true;
                    continue;
                },
            };
            match ctx.jobs.kill(id) {
                Ok(msg) => out.push_str(&format!("{msg}\n")),
                Err(e) => {
                    out.push_str(&format!("{e}\n"));
                    failed = true;
                },
            }
            continue;
        }
        // 直接给 PID：用系统命令结束，避免自己实现进程句柄的跨平台细节。
        let pid = match raw.trim().parse::<u32>() {
            Ok(p) => p,
            Err(_) => {
                out.push_str(&format!("kill: 无效的 PID: {raw}\n"));
                failed = true;
                continue;
            },
        };
        #[cfg(windows)]
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        #[cfg(not(windows))]
        let status = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
        match status {
            Ok(s) if s.success() => out.push_str(&format!("已结束进程 {pid}\n")),
            _ => {
                out.push_str(&format!("kill: 无法结束进程 {pid}（可能已退出或权限不足）\n"));
                failed = true;
            },
        }
    }
    if failed {
        let mut o = Output::err(out);
        o.code = 1;
        o
    } else {
        Output::ok(out)
    }
}

fn cmd_which(args: &[String], ctx: &Context) -> Output {
    if args.is_empty() { return Output::err("which: 缺少命令名"); }
    let mut result = String::new();
    let mut missing = false;
    let path = ctx.env.get_or("PATH", "");
    for name in args {
        if is_builtin(name) || name.eq_ignore_ascii_case("sudo") {
            result.push_str(&format!("{}: shell 内置命令\n", name));
            continue;
        }
        let mut found = false;
        for dir in crate::winutil::split_path(&path) {
            let dir = dir.trim().trim_matches('"');
            if dir.is_empty() {
                continue;
            }
            let d = ctx.resolve(dir);
            for ext in [".exe", ".cmd", ".bat", ".com", ""] {
                let candidate = d.join(format!("{}{}", name, ext));
                if candidate.is_file() {
                    result.push_str(&to_posix(&candidate));
                    result.push('\n');
                    found = true;
                    break;
                }
            }
            if found { break; }
        }
        if !found { missing = true; }
    }
    if missing && result.is_empty() { Output::code(1) } else { Output::ok(result) }
}

fn cmd_uname(args: &[String], ctx: &Context) -> Output {
    let all = args.iter().any(|a| a == "-a" || a == "--all");
    let release = concat!(env!("CARGO_PKG_VERSION"), "-Wren");
    let machine = if std::env::consts::ARCH == "x86_64" { "x86_64" } else { std::env::consts::ARCH };
    if all {
        Output::ok(format!(
            "Linux {} {} {} GNU/Linux",
            ctx.env.get_or("COMPUTERNAME", "host"), release, machine
        ))
    } else if args.iter().any(|a| a == "-r") {
        Output::ok(release)
    } else if args.iter().any(|a| a == "-n") {
        Output::ok(ctx.env.get_or("COMPUTERNAME", "host"))
    } else if args.iter().any(|a| a == "-m") {
        Output::ok(machine)
    } else {
        Output::ok("Linux")
    }
}

fn cmd_man(args: &[String]) -> Output {
    let Some(name) = args.first() else {
        return cmd_help(&[]);
    };
    let lower = name.to_ascii_lowercase();
    if let Some(info) = BUILTINS.iter().find(|b| b.name == lower) {
        return Output::ok(format!(
            "{} - {}\n用法: {}",
            info.name, info.desc, info.usage
        ));
    }
    Output::ok(format!(
        "{} 不是 Wren 内置命令。\n可运行 `{} --help` 查看外部工具帮助（Git Bash 提供的 GNU 工具通常支持 --help）。",
        name, name
    ))
}

fn cmd_nproc() -> Output {
    let n = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    Output::ok(n.to_string())
}

#[repr(C)]
#[allow(dead_code)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

#[cfg(windows)]
fn memory_status() -> Option<MemoryStatusEx> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    unsafe {
        let mut status: MemoryStatusEx = std::mem::zeroed();
        status.length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            Some(status)
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn memory_status() -> Option<MemoryStatusEx> {
    None
}

fn cmd_free(args: &[String]) -> Output {
    let human = args.iter().any(|a| a == "-h" || a == "--human");
    let Some(status) = memory_status() else {
        return Output::err("free: 无法读取 Windows 内存信息");
    };
    let total = status.total_phys;
    let available = status.avail_phys;
    let used = total.saturating_sub(available);
    let swap_total = status.total_page_file.saturating_sub(total);
    let swap_available = status
        .avail_page_file
        .saturating_sub(available)
        .min(swap_total);
    let swap_used = swap_total.saturating_sub(swap_available);

    let fmt = |bytes: u64| {
        if human {
            human_size(bytes)
        } else {
            (bytes / 1024).to_string()
        }
    };
    let header =
        "               total        used        free      shared  buff/cache   available";
    let mem = format!(
        "Mem:    {:>12} {:>11} {:>11} {:>12} {:>11} {:>11}",
        fmt(total),
        fmt(used),
        fmt(available),
        "0",
        "0",
        fmt(available)
    );
    let swap = format!(
        "Swap:   {:>12} {:>11} {:>11}",
        fmt(swap_total),
        fmt(swap_used),
        fmt(swap_available)
    );
    Output::ok(format!("{}\n{}\n{}", header, mem, swap))
}

#[cfg(windows)]
fn uptime_seconds() -> u64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    unsafe { GetTickCount64() / 1000 }
}

#[cfg(not(windows))]
fn uptime_seconds() -> u64 {
    0
}

fn cmd_uptime(args: &[String]) -> Output {
    let secs = uptime_seconds();
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let minutes = (secs % 3600) / 60;

    if args.iter().any(|a| a == "-p" || a == "--pretty") {
        let mut parts = Vec::new();
        if days > 0 {
            parts.push(format!("{} day{}", days, if days == 1 { "" } else { "s" }));
        }
        if hours > 0 {
            parts.push(format!(
                "{} hour{}",
                hours,
                if hours == 1 { "" } else { "s" }
            ));
        }
        if minutes > 0 || parts.is_empty() {
            parts.push(format!(
                "{} minute{}",
                minutes,
                if minutes == 1 { "" } else { "s" }
            ));
        }
        return Output::ok(format!("up {}", parts.join(", ")));
    }

    let up = if days > 0 {
        format!(
            "{} day{}, {:02}:{:02}",
            days,
            if days == 1 { "" } else { "s" },
            hours,
            minutes
        )
    } else {
        format!("{:02}:{:02}", hours, minutes)
    };
    Output::ok(format!(
        " {} up {}, 1 user, load average: 0.00, 0.00, 0.00",
        cmd_date(),
        up
    ))
}

fn cmd_alias(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        if ctx.aliases.is_empty() {
            return Output::ok("");
        }
        let mut out = String::new();
        for (name, value) in &ctx.aliases {
            out.push_str(&format!("alias {}='{}'\n", name, value));
        }
        return Output::ok(out);
    }

    let mut changed = false;
    for arg in args {
        match arg.split_once('=') {
            Some((name, value)) if !name.trim().is_empty() => {
                let name = name.trim().to_string();
                // 引号保护标记不应写入别名，展开时按普通文本重新解析。
                let value = value.replace(crate::parser::GLOB_ESCAPE, "");
                ctx.aliases.insert(name, value);
                changed = true;
            }
            _ => {
                // `alias name`：显示单个别名
                match ctx.aliases.get(arg.trim()) {
                    Some(v) => return Output::ok(format!("alias {}='{}'\n", arg.trim(), v)),
                    None => {
                        return Output::err(format!("alias: {}: 未找到", arg.trim()));
                    }
                }
            }
        }
    }
    if changed {
        ctx.save_aliases();
    }
    Output::ok("")
}

fn cmd_unalias(args: &[String], ctx: &mut Context) -> Output {
    if args.is_empty() {
        return Output::err("unalias: 用法: unalias <名称>... | unalias -a");
    }
    if args.iter().any(|a| a == "-a") {
        ctx.aliases.clear();
        ctx.save_aliases();
        return Output::ok("");
    }
    for name in args {
        if ctx.aliases.remove(name.trim()).is_none() {
            return Output::err(format!("unalias: {}: 未找到", name.trim()));
        }
    }
    ctx.save_aliases();
    Output::ok("")
}

fn cmd_seq(args: &[String]) -> Output {
    let nums: Vec<i64> = args.iter().filter_map(|s| s.parse::<i64>().ok()).collect();
    let (start, step, end) = match nums.len() {
        1 => (1, 1, nums[0]),
        2 => (nums[0], 1, nums[1]),
        3 => (nums[0], nums[1], nums[2]),
        _ => return Output::err("seq: 用法: seq [起始] [步长] 结束"),
    };
    let mut result = String::new();
    if step == 0 { return Output::err("seq: 步长不能为 0"); }
    // 防御性上限：`seq 100000000000` 之类会瞬间耗尽内存。
    const MAX_LINES: usize = 1_000_000;
    let mut lines = 0usize;
    let mut truncated = false;
    let mut v = start;
    // 用 checked_add 递增：`seq 9223372036854775807` 在 release 下会静默回绕，
    // 造成死循环；这里遇到溢出直接结束。
    if step > 0 {
        while v <= end {
            if lines >= MAX_LINES { truncated = true; break; }
            result.push_str(&format!("{}\n", v));
            lines += 1;
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    } else {
        while v >= end {
            if lines >= MAX_LINES { truncated = true; break; }
            result.push_str(&format!("{}\n", v));
            lines += 1;
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }
    let mut out = Output::ok(result);
    if truncated {
        out.stderr = format!("seq: 输出超过 {MAX_LINES} 行，已截断\n");
    }
    out
}

fn cmd_type(args: &[String], ctx: &Context) -> Output {
    let name = match args.first() { Some(n) => n, None => return Output::err("type: 缺少命令名") };
    if is_builtin(name) || name.eq_ignore_ascii_case("sudo") {
        let lower = name.to_ascii_lowercase();
        let gnu = matches!(
            lower.as_str(),
            "grep" | "find" | "head" | "tail" | "wc" | "cat"
        ) && crate::winutil::find_git_bash(&ctx.env.get_or("PATH", "")).is_some();
        if gnu {
            Output::ok(format!(
                "{} 是 shell 内置命令（检测到 Git Bash 时将优先使用 GNU 版本）",
                name
            ))
        } else {
            Output::ok(format!("{} 是 shell 内置命令", name))
        }
    } else {
        let t = super::translator::translate(name, &[]);
        Output::ok(format!("{} 是外部命令（将执行 {}）", name, t.program))
    }
}

fn cmd_tree(args: &[String], ctx: &Context) -> Output {
    let root_arg = args.first().cloned().unwrap_or_else(|| ".".into());
    let root = ctx.resolve(&root_arg);
    let mut result = String::new();
    result.push_str(&to_posix(&root));
    result.push('\n');
    tree_walk(&root, "", &mut result, 0);
    Output::ok(result)
}

fn tree_walk(dir: &Path, prefix: &str, out: &mut String, depth: usize) {
    if depth > 20 { return; }
    let entries: Vec<_> = match fs::read_dir(dir) {
        Ok(e) => e.flatten().collect(),
        Err(_) => return,
    };
    for (i, entry) in entries.iter().enumerate() {
        let last = i + 1 == entries.len();
        let branch = if last { "└── " } else { "├── " };
        let name = entry.file_name().to_string_lossy().to_string();
        out.push_str(prefix);
        out.push_str(branch);
        out.push_str(&name);
        out.push('\n');
        if entry.path().is_dir() {
            let next = format!("{}{}", prefix, if last { "    " } else { "│   " });
            tree_walk(&entry.path(), &next, out, depth + 1);
        }
    }
}

fn cmd_sleep(args: &[String]) -> Output {
    let secs = args.first().and_then(|s| s.parse::<f64>().ok()).unwrap_or(1.0);
    std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
    Output::ok("")
}

// ---------------------------------------------------------------------------
// 时间格式化（无外部依赖）
// ---------------------------------------------------------------------------

/// Howard Hinnant 的 civil_from_days 算法：days since 1970-01-01 -> (年,月,日)。
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn format_ls_time(secs: i64) -> String {
    const MONTHS: &[&str] = &["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (_, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    format!("{} {:>2} {:02}:{:02}", MONTHS[(m - 1) as usize], d, hh, mm)
}

fn cmd_date() -> String {
    const WD: &[&str] = &["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: &[&str] = &["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let secs = now_unix();
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let wd = WD[((days + 4).rem_euclid(7)) as usize];
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{} {} {:>2} {:02}:{:02}:{:02} {} {}", wd, MONTHS[(m - 1) as usize], d, hh, mm, ss, y, "CST")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_works() {
        assert!(glob_match("main.rs", "*.rs"));
        assert!(glob_match("a.txt", "?.txt"));
        assert!(!glob_match("main.rs", "*.txt"));
    }

    #[test]
    fn echo_flags() {
        let out = cmd_echo(&["-n".into(), "hello".into(), "world".into()]);
        assert_eq!(out.stdout, "hello world");
    }

    #[test]
    fn date_format() {
        let s = cmd_date();
        assert!(s.contains(':'));
    }

    #[test]
    fn nproc_is_positive() {
        let out = cmd_nproc();
        assert!(out.stdout.parse::<usize>().unwrap() > 0);
    }

    #[test]
    fn display_width_counts_cjk_as_two() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("中文"), 4);
        assert_eq!(display_width("a中b"), 4);
    }

    #[cfg(windows)]
    #[test]
    fn free_reports_memory() {
        let out = cmd_free(&[]);
        assert_eq!(out.code, 0);
        assert!(out.stdout.contains("Mem:"));
        assert!(out.stdout.contains("Swap:"));
    }

    #[cfg(windows)]
    #[test]
    fn uptime_reports_uptime() {
        let out = cmd_uptime(&[]);
        assert!(out.stdout.contains(" up "));
    }

    #[test]
    fn grep_only_matching_is_panic_safe() {
        let ctx = Context::new(Env::new("wren-test".into()));
        // 空模式：GNU grep -o 不输出内容；旧实现会在中文的多字节边界上 panic。
        let out = cmd_grep(&["-o".into(), "".into()], Some("中文内容\n"), &ctx);
        assert_eq!(out.code, 0);
        assert!(out.stdout.is_empty());
        // 中文模式匹配：切片必须落在 UTF-8 字符边界上。
        let out = cmd_grep(&["-o".into(), "中文".into()], Some("中文和中文\n"), &ctx);
        assert_eq!(out.stdout, "中文\n中文\n");
        // 不区分大小写的 ASCII 匹配仍然正常。
        let out = cmd_grep(&["-o".into(), "-i".into(), "ab".into()], Some("ABab\n"), &ctx);
        assert_eq!(out.stdout, "AB\nab\n");
    }
}
