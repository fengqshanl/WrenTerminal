//! 执行引擎：串联内置命令与外部进程，支持管道、输入输出重定向与连接符。

use crate::builtins::{self, Context, Flow, Output};
use crate::parser::{Conn, ParsedLine, Pipeline, Stage};
use crate::pathutil;
use crate::translator;
use crate::winutil;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const NOT_FOUND_HINT: &str =
    "（可尝试 `help`；安装 Git for Windows 后可获得 sed/awk/sort/tar 等 GNU 工具）";

/// 去掉 parser 给引号内通配符加的保护标记。
fn unescape(s: &str) -> String {
    s.replace(crate::parser::GLOB_ESCAPE, "")
}

/// 执行一整行（可能包含多条用 ; && || 连接的命令）。
pub fn execute_line(line: &ParsedLine, ctx: &mut Context) -> Flow {
    for (conn, pipeline) in &line.pipelines {
        match conn {
            Conn::Always => {}
            Conn::And if ctx.env.last_status() != 0 => continue,
            Conn::Or if ctx.env.last_status() == 0 => continue,
            _ => {}
        }
        // `cmd &`：整条管道交给后台作业表，立即返回提示符。
        if pipeline.background {
            let code = spawn_background(pipeline, ctx);
            ctx.env.set_last_status(code);
            continue;
        }
        let out = run_pipeline(pipeline, ctx);
        let code = out.code;
        let flow = out.flow;
        emit(&out);
        ctx.env.set_last_status(code);
        if flow == Flow::Exit {
            return Flow::Exit;
        }
    }
    Flow::Continue
}

/// 把输出写到终端（调用方负责在写文件场景跳过）。
fn emit(out: &Output) {
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    if !out.stdout.is_empty() {
        let _ = stdout.write_all(out.stdout.as_bytes());
        // 命令未按原样输出且缺少末尾换行时补一个，避免与提示符粘连。
        if !out.raw && !out.stdout.ends_with('\n') {
            let _ = stdout.write_all(b"\n");
        }
        let _ = stdout.flush();
    }
    if !out.stderr.is_empty() {
        let _ = stderr.write_all(out.stderr.as_bytes());
        if !out.stderr.ends_with('\n') {
            let _ = stderr.write_all(b"\n");
        }
        let _ = stderr.flush();
    }
}

fn run_pipeline(pipeline: &Pipeline, ctx: &mut Context) -> Output {
    if pipeline.stages.is_empty() {
        return Output::ok("");
    }

    // 先展开 sudo 前缀：`sudo <命令>` 在当前 shell 内以当前权限执行，
    // 不再像旧实现那样启动一个空的 cmd.exe。
    // 然后展开通配符（`*.rs`、`src/*` 等），与 bash 一致。
    let mut effective_stages: Vec<Stage> = Vec::with_capacity(pipeline.stages.len());
    let status = ctx.env.last_status().to_string();
    for stage in &pipeline.stages {
        match rewrite_sudo(stage, ctx) {
            SudoRewrite::Stage(mut s) => {
                // 填入 `$?` 的真实退出码（解析时只放了占位符）。
                for arg in s.argv.iter_mut() {
                    if arg.contains(crate::env::STATUS_PLACEHOLDER) {
                        *arg = arg.replace(crate::env::STATUS_PLACEHOLDER, &status);
                    }
                }
                s.argv = crate::globber::expand_args(&s.argv, &ctx.cwd);
                s.redirect.input = s.redirect.input.take().map(|f| unescape(&f));
                s.redirect.output = s.redirect.output.take().map(|f| unescape(&f));
                s.redirect.stderr = s.redirect.stderr.take().map(|f| unescape(&f));
                effective_stages.push(s);
            }
            SudoRewrite::Done(out) => return out,
        }
    }
    let stages = &effective_stages;

    // ------------------------------------------------------------------
    // 流式执行判定
    //
    // 旧实现把所有「非单条命令」的路径都交给 run_captured，而它用
    // `child.wait_with_output()`，必须等到子进程结束才返回。于是长任务
    // （例如 `npm run build 2>&1`、`longtask | filter`）运行期间屏幕一个
    // 字都没有，按 Ctrl+C 杀掉子进程的那一刻，累积的缓冲才被一次性刷出来。
    //
    // 修法：只要最终输出去向是终端、且没有任何文件重定向，就直接把控制台
    // 句柄继承给子进程，由子进程自己边写边显示——这既是最快的，也天然
    // 解决了缓冲问题（子进程看到的是 tty，会按行刷新）。
    // ------------------------------------------------------------------
    let stdout_is_terminal = std::io::stdout().is_terminal();
    let _ = stdout_is_terminal;
    let no_file_redirect = |s: &Stage| {
        s.redirect.input.is_none()
            && s.redirect.output.is_none()
            && s.redirect.stderr.is_none()
    };

    // 单条外部命令 + 无文件重定向（允许 `2>&1`）→ 继承 stdio。
    // `2>&1` 在这里自然成立：stdout 与 stderr 都继承同一个控制台句柄，
    // 顺序也保持真实交错，比旧实现「先攒 stderr、最后统一追加」更准确。
    if stages.len() == 1
        && !builtin_active(&stages[0].argv[0], ctx)
        && no_file_redirect(&stages[0])
    {
        return run_interactive(&stages[0], ctx);
    }

    // 多阶段纯外部管道 + 无任何文件重定向 → 用真正的 OS 管道并发执行，
    // 每个阶段边产出边消费，最后一级直接写继承的 stdout。
    // 这里不再要求“stdout 是终端”：wren 自己的 stdout 被上层重定向时同样能流式，
    // 继承句柄后子进程写的就是同一个目标，行为与 bash 一致。
    if stages.len() > 1
        && stages.iter().all(|s| no_file_redirect(s) && !s.redirect.merge_stderr)
        && stages
            .iter()
            .all(|s| !builtin_active(&s.argv[0], ctx))
    {
        return run_concurrent_pipeline(stages, ctx);
    }

    let mut stdin_data: Option<String> = None;
    let mut accumulated_err = String::new();
    let mut last = Output::ok("");

    for (i, stage) in stages.iter().enumerate() {
        // 输入重定向（仅对第一阶段生效）
        if i == 0 {
            if let Some(infile) = &stage.redirect.input {
                let path = ctx.resolve(infile);
                match fs::read_to_string(&path) {
                    Ok(s) => stdin_data = Some(s),
                    Err(e) => {
                        return Output::err(format!("{}: {}", infile, e));
                    }
                }
            }
        }

        // 管道中间阶段关闭颜色，避免 ANSI 进入下游
        ctx.color = i + 1 == stages.len() && stage.redirect.output.is_none();
        // 只有“单条内置命令 + 无重定向 + 真正的终端”才允许交互式输出/进度条。
        ctx.interactive = stages.len() == 1
            && stage.redirect.input.is_none()
            && stage.redirect.output.is_none()
            && stage.redirect.stderr.is_none()
            && !stage.redirect.merge_stderr
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal();

        let mut out = if builtin_active(&stage.argv[0], ctx) {
            builtins::run(&stage.argv[0], &stage.argv[1..], ctx, stdin_data.as_deref())
                .unwrap_or_else(|| Output::err(format!("未知内置命令: {}", stage.argv[0])))
        } else {
            run_captured(stage, ctx, stdin_data.as_deref())
        };

        // `2>&1`：把标准错误并入标准输出，随后统一走 stdout 的重定向/管道。
        if stage.redirect.merge_stderr && !out.stderr.is_empty() {
            if !out.stdout.is_empty() && !out.stdout.ends_with('\n') {
                out.stdout.push('\n');
            }
            let err = std::mem::take(&mut out.stderr);
            out.stdout.push_str(&err);
        }

        // `2>` / `2>>`：标准错误单独写文件。
        if let Some(errfile) = &stage.redirect.stderr {
            let path = ctx.resolve(errfile);
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let result = if stage.redirect.stderr_append {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .and_then(|mut f| f.write_all(out.stderr.as_bytes()))
            } else {
                fs::write(&path, out.stderr.as_bytes())
            };
            if let Err(e) = result {
                return Output::err(format!("{}: {}", errfile, e));
            }
            out.stderr.clear();
        }

        if !out.stderr.is_empty() {
            accumulated_err.push_str(&out.stderr);
        }
        if out.flow == Flow::Exit {
            return out;
        }
        last = out;

        // 输出重定向
        if let Some(outfile) = &stage.redirect.output {
            let path = ctx.resolve(outfile);
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let result = if stage.redirect.append {
                fs::OpenOptions::new().create(true).append(true).open(&path)
                    .and_then(|mut f| f.write_all(last.stdout.as_bytes()))
            } else {
                fs::write(&path, last.stdout.as_bytes())
            };
            if let Err(e) = result {
                return Output::err(format!("{}: {}", outfile, e));
            }
            last.stdout.clear();
            stdin_data = None;
        } else if i + 1 < stages.len() {
            // 仅当还有后续管道阶段时才把当前输出传给下一级；
            // 最后一级保留 stdout 供最终显示。
            stdin_data = Some(std::mem::take(&mut last.stdout));
        }
    }

    last.stderr = accumulated_err;
    last
}

// ---------------------------------------------------------------------------
// sudo 前缀处理
// ---------------------------------------------------------------------------

enum SudoRewrite {
    Stage(Stage),
    Done(Output),
}

enum SudoAction {
    Run(Vec<String>),
    Info(String),
    Silent,
    Error(String),
}

/// 把 `sudo <命令>` 改写为 `<命令>`，在当前 shell/进程里执行。
fn rewrite_sudo(stage: &Stage, ctx: &mut Context) -> SudoRewrite {
    let is_sudo = stage
        .argv
        .first()
        .map(|a| a.eq_ignore_ascii_case("sudo"))
        .unwrap_or(false);
    if !is_sudo {
        return SudoRewrite::Stage(stage.clone());
    }

    match parse_sudo_args(&stage.argv[1..]) {
        SudoAction::Run(argv) => {
            if !winutil::is_elevated() && !ctx.sudo_hint_shown {
                ctx.sudo_hint_shown = true;
                eprintln!(
                    "提示：Windows 没有真正的 sudo，命令将以当前权限执行；\
                     需要管理员权限的安装程序通常会弹出 UAC，失败时请以管理员身份运行 Wren。"
                );
            }
            SudoRewrite::Stage(Stage {
                argv,
                redirect: stage.redirect.clone(),
            })
        }
        SudoAction::Info(text) => SudoRewrite::Done(Output::ok(text)),
        SudoAction::Silent => SudoRewrite::Done(Output::code(0)),
        SudoAction::Error(text) => SudoRewrite::Done(Output::err(text)),
    }
}

fn parse_sudo_args(args: &[String]) -> SudoAction {
    let mut i = 0;
    let mut login_shell = false;
    let mut control_only = false;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            i += 1;
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        match arg.as_str() {
            "-V" | "--version" => {
                return SudoAction::Info(format!(
                    "sudo (Wren) {} — Windows 上没有真正的 sudo。\n\
                     使用 `sudo <命令>` 会以当前权限直接执行该命令。",
                    env!("CARGO_PKG_VERSION")
                ));
            }
            "-l" | "--list" => return SudoAction::Info(admin_status()),
            "--help" | "-?" => return SudoAction::Info(sudo_help()),
            // 单独 `sudo -h` 按帮助处理；带参数时沿用 sudo 的 -h <host> 语义。
            "-h" if args.len() == 1 => return SudoAction::Info(sudo_help()),
            "-h" | "--host" => {
                i += 2;
                continue;
            }
            "-k" | "-K" | "-v" => {
                control_only = true;
                i += 1;
            }
            "-i" | "-s" | "--login" | "--shell" => {
                login_shell = true;
                i += 1;
            }
            "-u" | "--user" | "-g" | "--group" | "-p" | "--prompt" | "-C"
            | "--close-from" | "-D" | "--chdir" | "-r" | "--role" | "-t"
            | "--type" | "-U" | "--other-user" | "-T" | "--command-timeout" => {
                // 这些选项带一个参数，直接跳过。
                i += 2;
            }
            _ => i += 1,
        }
    }

    if i < args.len() {
        return SudoAction::Run(args[i..].to_vec());
    }
    if control_only {
        return SudoAction::Silent;
    }
    if login_shell {
        return SudoAction::Error(
            "sudo: Wren 不支持 sudo -i/-s 打开管理员子 shell。\n\
             请右键 Wren 选择“以管理员身份运行”，或直接运行 sudo <命令>。"
                .into(),
        );
    }
    SudoAction::Error("sudo: 缺少命令\n用法: sudo <命令> [参数]".into())
}

fn admin_status() -> String {
    let level = if winutil::is_elevated() {
        "管理员"
    } else {
        "普通用户"
    };
    format!(
        "sudo (Wren)：当前进程以{}权限运行。\n\
         Windows 没有 sudo 的用户切换机制；`sudo <命令>` 会以当前权限直接执行。",
        level
    )
}

fn sudo_help() -> String {
    "用法: sudo <命令> [参数]\n\
     \n\
     Wren 在 Windows 上模拟 sudo：去掉 sudo 前缀后直接执行命令。\n\
     如果命令需要管理员权限，安装程序通常会弹出 UAC；若失败，请右键\n\
     以管理员身份运行 Wren。\n\
     \n\
     可用选项:\n\
     \x20 -l, --list      显示当前权限\n\
     \x20 -V, --version   显示版本\n\
     \x20 -k, -v          兼容 sudo 的空操作\n\
     \x20 -u <用户>       接受但忽略（Windows 无用户切换）"
        .into()
}

/// 启动交互式外部程序（继承 stdin/stdout/stderr）。
fn run_interactive(stage: &Stage, ctx: &mut Context) -> Output {
    let (program, args, note) = prepare_command(stage, ctx);
    if let Some(n) = note {
        let _ = std::io::stderr().write_all(format!("{}\n", n).as_bytes());
    }
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&ctx.cwd)
        .envs(ctx.env.spawn_env())
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    // 等待期间抑制 Wren 自身的 Ctrl+C 退出：Ctrl+C 只结束前台子进程，
    // Wren 存活并回到提示符（idle 时的 ^C 仍由 rustyline 正常处理）。
    let _ctrl_guard = winutil::CtrlCGuard::enter();
    match cmd.status() {
        Ok(status) => Output::code(status.code().unwrap_or_else(|| if status.success() { 0 } else { 1 })),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                Output::err(format!("{}: 未找到命令{}", program, NOT_FOUND_HINT))
            } else {
                Output::err(format!("{}: {}", program, e))
            }
        }
    }
}

/// 用真正的 OS 管道并发执行多级外部命令，全程流式输出。
///
/// 与旧的「逐级 run_captured、上一级结束后才喂给下一级」不同，这里一次启动
/// 全部阶段并用 `Stdio::piped()` 串联，操作系统负责流转数据。这样：
/// - 每一级的输出立即可见，不需要等整条管道结束；
/// - 上游长时间运行也不会让下游饿死；
/// - 内存占用与输出总量无关（旧实现会把整段输出全部读进 String）。
///
/// 仅在没有文件重定向、且最后一级直接写终端时使用（见 run_pipeline 的判定）。
fn run_concurrent_pipeline(stages: &[Stage], ctx: &Context) -> Output {
    let mut children: Vec<std::process::Child> = Vec::with_capacity(stages.len());
    // 每一级的 stderr 需要转成可读文本，但不要阻塞主线程，故用线程收集。
    let mut err_handles: Vec<std::thread::JoinHandle<String>> = Vec::new();
    let mut prev_stdout: Option<std::process::ChildStdout> = None;
    let mut notes: Vec<String> = Vec::new();

    for (i, stage) in stages.iter().enumerate() {
        let is_last = i + 1 == stages.len();
        let (program, args, note) = prepare_command(stage, ctx);
        if let Some(n) = note {
            notes.push(n);
        }

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .current_dir(&ctx.cwd)
            .envs(ctx.env.spawn_env())
            // 第一级继承终端 stdin，后续阶段从上一级的管道读取。
            .stdin(match prev_stdout.take() {
                Some(out) => Stdio::from(out),
                None => Stdio::inherit(),
            })
            // 最后一级直接写继承的终端句柄：真正流式、无缓冲。
            .stdout(if is_last {
                Stdio::inherit()
            } else {
                Stdio::piped()
            })
            .stderr(Stdio::piped());

        match cmd.spawn() {
            Ok(mut child) => {
                if !is_last {
                    prev_stdout = child.stdout.take();
                }
                // stderr 在后台线程读，避免管道缓冲区写满导致子进程阻塞。
                if let Some(mut err) = child.stderr.take() {
                    err_handles.push(std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = std::io::Read::read_to_end(&mut err, &mut buf);
                        String::from_utf8_lossy(&buf).to_string()
                    }));
                }
                children.push(child);
            }
            Err(e) => {
                // 启动失败：先回收已启动的进程，避免留下孤儿。
                for mut c in children {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                let msg = if e.kind() == std::io::ErrorKind::NotFound {
                    format!("{}: 未找到命令{}", program, NOT_FOUND_HINT)
                } else {
                    format!("{}: {}", program, e)
                };
                return Output::err(msg);
            }
        }
    }

    // 等待全部阶段结束；退出码取最后一级（与 bash 一致）。
    let _ctrl_guard = winutil::CtrlCGuard::enter();
    let mut last_code = 0;
    for (i, mut child) in children.into_iter().enumerate() {
        match child.wait() {
            Ok(status) => {
                if i + 1 == stages.len() {
                    last_code = status
                        .code()
                        .unwrap_or_else(|| if status.success() { 0 } else { 1 });
                }
            }
            Err(e) => {
                if i + 1 == stages.len() {
                    return Output::err(format!("等待子进程失败: {}", e));
                }
            }
        }
    }
    drop(_ctrl_guard);

    let mut stderr = String::new();
    for n in notes {
        stderr.push_str(&n);
        stderr.push('\n');
    }
    for h in err_handles {
        if let Ok(text) = h.join() {
            stderr.push_str(&text);
        }
    }

    // stdout 已经由子进程直接写到终端，这里返回空 stdout 避免重复输出。
    Output {
        stdout: String::new(),
        stderr,
        code: last_code,
        flow: Flow::Continue,
        raw: true,
    }
}

/// 启动外部程序并捕获输出，用于管道或重定向场景。
fn run_captured(stage: &Stage, ctx: &Context, stdin_data: Option<&str>) -> Output {
    let (program, args, note) = prepare_command(stage, ctx);
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&ctx.cwd)
        .envs(ctx.env.spawn_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                format!("{}: 未找到命令{}", program, NOT_FOUND_HINT)
            } else {
                format!("{}: {}", program, e)
            };
            return Output::err(msg);
        }
    };

    if let Some(data) = stdin_data {
        if let Some(mut sin) = child.stdin.take() {
            let _ = sin.write_all(data.as_bytes());
        }
    } else {
        drop(child.stdin.take());
    }

    // 捕获模式下同样保护（例如管道末端是一个长时间运行的程序）。
    let _ctrl_guard = winutil::CtrlCGuard::enter();
    match child.wait_with_output() {
        Ok(o) => {
            let mut stderr = String::new();
            if let Some(n) = note { stderr.push_str(&n); stderr.push('\n'); }
            stderr.push_str(&String::from_utf8_lossy(&o.stderr));
            Output {
                stdout: String::from_utf8_lossy(&o.stdout).to_string(),
                stderr,
                code: o.status.code().unwrap_or(1),
                flow: Flow::Continue,
                raw: false,
            }
        }
        Err(e) => Output::err(format!("{}: {}", program, e)),
    }
}

/// 判断命令名是否看起来是一个 shell 脚本（供测试与 fallback 共用）。
fn is_shell_script_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if [".sh", ".bash", ".zsh", ".ksh"].iter().any(|e| lower.ends_with(e)) {
        return true;
    }
    // ./、../ 或绝对路径也可能是无扩展名脚本，需结合文件是否存在判断。
    name.starts_with("./")
        || name.starts_with("../")
        || name.starts_with(".\\")
        || name.starts_with("..\\")
        || name.starts_with('/')
}

/// Windows 无法原生运行 .sh 脚本：`Command::new("./x.sh")` 会报“未找到命令”。
/// 若检测到脚本，交给 Git Bash 执行，且参数保持原始形式（不经 POSIX→Windows
/// 转换，避免脚本内部的 GNU 工具参数被破坏）。没有 Git Bash 时返回 None，
/// 由调用方给出常规“未找到命令”提示。
fn shell_script_fallback(
    requested: &str,
    args: &[String],
    ctx: &Context,
) -> Option<(String, Vec<String>, Option<String>)> {
    if !cfg!(windows) || git_bash_disabled() || !is_shell_script_name(requested) {
        return None;
    }
    let script = ctx.resolve(requested);
    if !script.is_file() {
        return None;
    }
    // 显式可执行文件交给常规流程。
    let ext = script
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "exe" | "com" | "bat" | "cmd") {
        return None;
    }
    let bash = winutil::find_git_bash(&ctx.env.get_or("PATH", ""))?;
    // MSYS bash 接受 POSIX 路径， lexical_normalize 消掉路径中的 `.`/`..`。
    let posix = pathutil::to_posix(&pathutil::lexical_normalize(&script));
    let mut bash_args = Vec::with_capacity(args.len() + 1);
    bash_args.push(posix);
    bash_args.extend(args.iter().cloned());
    Some((bash.to_string_lossy().to_string(), bash_args, None))
}

/// 翻译命令并把 POSIX 风格路径参数转换为 Windows 路径。
fn prepare_command(stage: &Stage, ctx: &Context) -> (String, Vec<String>, Option<String>) {
    let name = &stage.argv[0];
    // Shell 脚本优先处理：必须在 translate / 参数路径转换之前，使用原始参数。
    if let Some(r) = shell_script_fallback(name, &stage.argv[1..], ctx) {
        return r;
    }
    let t = translator::translate(name, &stage.argv[1..]);
    let home = ctx.env.home_string();
    let mut args = Vec::new();
    for a in t.args {
        let converted = if pathutil::looks_like_posix_path(&a) {
            pathutil::to_windows(&a, &ctx.cwd, Path::new(&home))
                .to_string_lossy()
                .to_string()
        } else if a == "~" || a.starts_with("~/") {
            pathutil::to_windows(&a, &ctx.cwd, Path::new(&home))
                .to_string_lossy()
                .to_string()
        } else {
            a
        };
        args.push(converted);
    }
    let requested = stage.argv[0].clone();
    let translated = t.program.clone();
    let (program, args, found) = resolve_executable(t.program, args, ctx);
    // 交给 Git Bash 时必须使用用户原始参数，否则 grep 等被翻译过的参数
    // （例如 -E → /R）会被 GNU 工具误读。
    if let Some((program, args)) =
        git_bash_fallback(&requested, &translated, &stage.argv[1..], found, ctx)
    {
        return (program, args, t.note);
    }
    (program, args, t.note)
}

/// 把一条管道放到后台执行（`cmd &`）。
///
/// 只支持「单条外部命令」与「纯外部命令管道」，与 bash 的常见用法一致；
/// 涉及内置命令、文件重定向的管道会明确报错，而不是悄悄用错误语义执行。
fn spawn_background(pipeline: &Pipeline, ctx: &mut Context) -> i32 {
    if pipeline.stages.is_empty() {
        return 0;
    }
    if pipeline.stages.len() > 1 {
        let _ = std::io::stderr()
            .write_all("wren: 暂不支持把多级管道放到后台（`a | b &`），请拆成单条命令\n".as_bytes());
        return 2;
    }
    let stage = &pipeline.stages[0];
    if builtin_active(&stage.argv[0], ctx) {
        let _ = std::io::stderr().write_all(
            format!(
                "wren: {} 是内置命令，不能放到后台执行\n",
                stage.argv[0]
            )
            .as_bytes(),
        );
        return 2;
    }
    if stage.redirect.input.is_some()
        || stage.redirect.output.is_some()
        || stage.redirect.stderr.is_some()
    {
        let _ = std::io::stderr()
            .write_all("wren: 暂不支持带文件重定向的后台任务\n".as_bytes());
        return 2;
    }

    // 与前台执行保持一致：先展开 sudo、$?、通配符与路径。
    let status = ctx.env.last_status().to_string();
    let mut effective = match rewrite_sudo(stage, ctx) {
        SudoRewrite::Stage(s) => s,
        SudoRewrite::Done(out) => {
            emit(&out);
            return out.code;
        }
    };
    for arg in effective.argv.iter_mut() {
        if arg.contains(crate::env::STATUS_PLACEHOLDER) {
            *arg = arg.replace(crate::env::STATUS_PLACEHOLDER, &status);
        }
    }
    effective.argv = crate::globber::expand_args(&effective.argv, &ctx.cwd);
    effective.redirect.input = effective.redirect.input.take().map(|f| unescape(&f));
    effective.redirect.output = effective.redirect.output.take().map(|f| unescape(&f));
    effective.redirect.stderr = effective.redirect.stderr.take().map(|f| unescape(&f));

    let (program, args, note) = prepare_command(&effective, ctx);
    let command = if args.is_empty() {
        program.clone()
    } else {
        format!("{} {}", program, args.join(" "))
    };
    let cwd = ctx.cwd.clone();
    let envs = ctx.env.spawn_env();
    match ctx.jobs.spawn(command, &program, &args, &cwd, envs) {
        Ok(id) => {
            if let Some(n) = note {
                let _ = std::io::stderr().write_all(format!("{n}\n").as_bytes());
            }
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(format!("[{id}]\n").as_bytes());
            let _ = stdout.flush();
            0
        }
        Err(e) => {
            let _ = std::io::stderr().write_all(format!("{e}\n").as_bytes());
            1
        }
    }
}

/// 执行一整行并捕获标准输出，用于 `$(命令)` 命令替换。
pub fn capture_line(input: &str, ctx: &mut Context) -> Result<String, String> {
    let parsed = crate::parser::parse(input, &ctx.env)?;
    let mut output = String::new();
    for (conn, pipeline) in &parsed.pipelines {
        match conn {
            Conn::And if ctx.env.last_status() != 0 => continue,
            Conn::Or if ctx.env.last_status() == 0 => continue,
            _ => {}
        }
        let out = run_pipeline(pipeline, ctx);
        ctx.env.set_last_status(out.code);
        output.push_str(&out.stdout);
        if !out.stderr.is_empty() {
            let mut err = out.stderr.clone();
            if !err.ends_with('\n') {
                err.push('\n');
            }
            let _ = std::io::stderr().write_all(err.as_bytes());
        }
        if out.flow == Flow::Exit {
            break;
        }
    }
    Ok(output)
}

/// 展开 `$(命令)` 与反引号命令替换。
///
/// 单引号内不展开（与 bash 一致）；算术展开 `$((...))` 原样保留。
pub fn substitute_commands(input: &str, ctx: &mut Context) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let c = chars[i];

        if c == '\\' && i + 1 < chars.len() && !in_single {
            out.push(c);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            out.push(c);
            i += 1;
            continue;
        }
        if in_single {
            out.push(c);
            i += 1;
            continue;
        }

        if c == '$' && i + 1 < chars.len() && chars[i + 1] == '(' {
            if let Some(end) = find_closing_paren(&chars, i + 2) {
                let inner: String = chars[i + 2..end].iter().collect();
                let raw: String = chars[i..=end].iter().collect();
                if inner.trim_start().starts_with('(') {
                    // 算术展开 `$((expr))`：去掉多出来的一层括号后求值。
                    let trimmed = inner.trim_start();
                    let expr = &trimmed[1..];
                    // 去掉与最外层 `((` 配对的末尾 `)`（若存在）。
                    let expr = expr.trim_end();
                    let expr = if expr.ends_with(')') {
                        &expr[..expr.len() - 1]
                    } else {
                        expr
                    };
                    out.push_str(&eval_arith(expr, ctx, &raw));
                } else {
                    out.push_str(&run_substitution(&inner, ctx, &raw));
                }
                i = end + 1;
                continue;
            }
        }

        if c == '`' {
            if let Some(offset) = chars[i + 1..].iter().position(|&ch| ch == '`') {
                let end = i + 1 + offset;
                let inner: String = chars[i + 1..end].iter().collect();
                let raw: String = chars[i..=end].iter().collect();
                out.push_str(&run_substitution(&inner, ctx, &raw));
                i = end + 1;
                continue;
            }
        }

        out.push(c);
        i += 1;
    }
    out
}

fn find_closing_paren(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 1;
    let mut i = start;
    let mut single = false;
    let mut double = false;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if !single => {
                i += 2;
                continue;
            }
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '(' if !single => depth += 1,
            ')' if !single => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 求值 `$((expr))`。变量从环境读取（`$?` 取上一条命令的退出码）；
/// 求值失败时原样保留字面量，与旧行为一致，不打断整行执行。
fn eval_arith(expr: &str, ctx: &Context, fallback: &str) -> String {
    if expr.trim().is_empty() {
        return fallback.to_string();
    }
    let status = ctx.env.last_status();
    let lookup = |name: &str| -> Option<i64> {
        if name == "?" {
            return Some(status as i64);
        }
        let raw = ctx.env.get(name)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Some(0);
        }
        trimmed.parse::<i64>().ok()
    };
    match crate::arith::eval(expr, &lookup) {
        Ok(v) => v.to_string(),
        Err(e) => {
            // 求值失败不吞掉输入，保留原文并在 stderr 说明原因。
            eprintln!("shell: 算术展开失败: {}", e);
            fallback.to_string()
        },
    }
}

fn run_substitution(command: &str, ctx: &mut Context, fallback: &str) -> String {
    // 先递归处理嵌套的 $(...) / 反引号，再在“子 shell”里执行：
    // 克隆上下文，避免 cd / export 影响主 shell（与 bash 的子 shell 行为一致）。
    let expanded = substitute_commands(command, ctx);
    let mut sub = ctx.clone();
    match capture_line(&expanded, &mut sub) {
        Ok(text) => text
            .trim_end_matches(['\n', '\r'])
            .replace(['\n', '\r'], " "),
        Err(e) => {
            eprintln!("shell: {}", e);
            fallback.to_string()
        }
    }
}

/// 有 Git Bash 时，少数内置命令改用 GNU 版本以获得完整参数/正则支持。
fn builtin_active(name: &str, ctx: &Context) -> bool {
    if !builtins::is_builtin(name) {
        return false;
    }
    !builtin_bypassed(name, ctx)
}

fn builtin_bypassed(name: &str, ctx: &Context) -> bool {
    let lower = name.to_ascii_lowercase();
    if !matches!(
        lower.as_str(),
        "grep" | "find" | "head" | "tail" | "wc" | "cat"
    ) {
        return false;
    }
    if git_bash_disabled() {
        return false;
    }
    winutil::find_git_bash(&ctx.env.get_or("PATH", "")).is_some()
}

/// 把命令名解析为 PATH 中的真实程序。
///
/// Windows 的 `CreateProcess` 不能直接执行 `.cmd` / `.bat`（npm、pnpm、yarn、
/// npx 等都是这种 shim），必须经 `cmd.exe /C` 启动；同时显式解析 PATH，
/// 避免只装了 `.cmd` 的命令被误报“未找到”。
fn resolve_executable(
    program: String,
    args: Vec<String>,
    ctx: &Context,
) -> (String, Vec<String>, bool) {
    if !cfg!(windows) {
        return (program, args, true);
    }
    let lower = program.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        let (p, a) = wrap_batch(program, args);
        return (p, a, true);
    }
    // 显式路径（含目录）交给 cmd/系统处理，避免基于错误的工作目录做判断。
    if program.contains('/') || program.contains('\\') {
        return (program, args, true);
    }

    let path_var = ctx.env.get_or("PATH", "");
    let Some(found) = winutil::find_program(&path_var, &program) else {
        return (program, args, false);
    };
    let ext = found
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "cmd" | "bat" => {
            let (p, a) = wrap_batch(found.to_string_lossy().to_string(), args);
            (p, a, true)
        }
        "exe" | "com" => (found.to_string_lossy().to_string(), args, true),
        // 无扩展名的裸文件无法由 CreateProcess 可靠启动，交给 Git Bash 后备。
        _ => (program, args, false),
    }
}

fn wrap_batch(program: String, args: Vec<String>) -> (String, Vec<String>) {
    let mut new_args = Vec::with_capacity(args.len() + 2);
    new_args.push("/C".to_string());
    new_args.push(program);
    new_args.extend(args);
    ("cmd.exe".to_string(), new_args)
}

/// 命令找不到（或需要 GNU 语义）时，尝试经 Git Bash 执行。
///
/// 这是可选后备：没装 Git for Windows 时保持原行为，不影响 Wren 独立运行。
fn git_bash_fallback(
    requested: &str,
    translated: &str,
    args: &[String],
    found: bool,
    ctx: &Context,
) -> Option<(String, Vec<String>)> {
    if !cfg!(windows) || git_bash_disabled() {
        return None;
    }
    if requested.contains('/') || requested.contains('\\') {
        return None;
    }
    let identity = requested.eq_ignore_ascii_case(translated);
    let use_git_bash = if identity {
        !found || prefer_git_bash(requested)
    } else {
        prefer_git_bash(requested)
    };
    if !use_git_bash {
        return None;
    }

    let bash = winutil::find_git_bash(&ctx.env.get_or("PATH", ""))?;

    // Git for Windows 的 MSYS2 runtime 会在 bash.exe 启动之前，就对 argv 里
    // 含通配符的项做一次 glob 展开。因此 `-name '*.rs'` 传进去会变成一串文件名：
    //
    //     bash -c 'printf "[%s]\n" "$@"' -- x '*.rs'
    //     [x] [arith.rs] [builtins.rs] [completer.rs] ...
    //
    // 结果是 `find . -name '*.rs'` 报 "paths must precede expression"，
    // 而 `-name '*.norc'`（当前目录无匹配）却正常 —— 只有匹配到东西时才会炸。
    // MSYS=noglob / CYGWIN=noglob / MSYS2_ARG_CONV_EXCL 都拦不住这一步。
    //
    // 对策：参数里出现通配符时，改成把整条命令拼进一个 `-c` 字符串。
    // MSYS 不会去展开带空格和 exec 前缀的字符串，通配符能原样交到 GNU 工具手里。
    // 没有通配符时仍走逐参数传递，保持 MSYS 的路径转换行为完全不变。
    if args.iter().any(|a| a.chars().any(|c| matches!(c, '*' | '?' | '['))) {
        let mut cmd = String::with_capacity(64 + args.iter().map(|a| a.len() + 3).sum::<usize>());
        cmd.push_str("exec ");
        cmd.push_str(&shell_quote(requested));
        for a in args {
            cmd.push(' ');
            cmd.push_str(&shell_quote(a));
        }
        return Some((bash.to_string_lossy().to_string(), vec!["-c".into(), cmd]));
    }

    let mut bash_args = Vec::with_capacity(args.len() + 4);
    bash_args.push("-c".into());
    bash_args.push("exec \"$@\"".into());
    bash_args.push("--".into());
    bash_args.push(requested.to_string());
    bash_args.extend(args.iter().cloned());
    Some((bash.to_string_lossy().to_string(), bash_args))
}

/// 按 POSIX shell 规则给单个参数加引号。
///
/// 结果会被拼进 `bash -c` 的命令串，因此必须保证里面的 `*`、`$`、空格、引号
/// 都不会被 bash 二次解释。单引号内除了 `'` 本身全部是字面量，
/// 所以内部单引号用 `'\''`（收尾、转义、重开）处理。
pub fn shell_quote(arg: &str) -> String {
    // 纯安全字符直接原样返回，让命令串更容易读（也便于日志排查）。
    let safe = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '@' | ',' | '+')
        });
    if safe {
        return arg.to_string();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for c in arg.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn git_bash_disabled() -> bool {
    match std::env::var("WREN_NO_GITBASH") {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

/// Windows 自带同名工具但语义不同、应优先使用 GNU 版本的命令。
fn prefer_git_bash(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sed"
            | "awk"
            | "grep"
            | "egrep"
            | "fgrep"
            | "find"
            | "cat"
            | "head"
            | "tail"
            | "wc"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "tee"
            | "xargs"
            | "stat"
            | "du"
            | "df"
            | "chmod"
            | "chown"
            | "readlink"
            | "realpath"
            | "basename"
            | "dirname"
            | "md5sum"
            | "sha1sum"
            | "sha256sum"
            | "sha512sum"
            | "base64"
            | "gzip"
            | "gunzip"
            | "bzip2"
            | "xz"
            | "tar"
            | "diff"
            | "patch"
            | "file"
            | "xxd"
            | "od"
            | "split"
            | "paste"
            | "join"
            | "comm"
            | "cmp"
            | "nl"
            | "fold"
            | "fmt"
            | "expand"
            | "unexpand"
            | "tac"
            | "shuf"
            | "mktemp"
            | "timeout"
            | "less"
            | "id"
            | "groups"
            | "nproc"
            | "locale"
            | "iconv"
            | "dos2unix"
            | "unix2dos"
            | "unzip"
            | "vim"
            | "nano"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn shell_quote_leaves_safe_args_bare() {
        for a in ["find", ".", "-maxdepth", "1", "-type", "f", "a/b.txt", "x=y"] {
            assert_eq!(shell_quote(a), a, "{a} 不需要加引号");
        }
    }

    #[test]
    fn shell_quote_wraps_wildcards() {
        // 通配符必须被单引号包住，否则到不了 GNU 工具就被展开了。
        assert_eq!(shell_quote("*.rs"), "'*.rs'");
        assert_eq!(shell_quote("?.txt"), "'?.txt'");
        assert_eq!(shell_quote("[abc]"), "'[abc]'");
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        // 内部单引号必须走 ''' 三段式，否则命令串会被提前截断（命令注入的入口）。
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        // 空参数也要保留成一个空字符串，不能被拼成零个参数。
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn shell_quote_neutralizes_command_substitution() {
        // $ 与反引号在单引号内是字面量，不会被执行。
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(shell_quote("`whoami`"), "'`whoami`'");
        // 分号同理。
        assert_eq!(shell_quote("a;b"), "'a;b'");
    }

    #[test]
    fn wildcard_args_route_through_single_c_string() {
        // 与 git_bash_fallback 里的判定保持一致：只要有一个参数含通配符就走 -c 字符串。
        let has_wild = |a: &[String]| {
            a.iter()
                .any(|x| x.chars().any(|c| matches!(c, '*' | '?' | '[')))
        };
        assert!(has_wild(&args(&[".", "-name", "*.rs"])));
        assert!(has_wild(&args(&["--include=*.rs", "fn main", "."])));
        assert!(!has_wild(&args(&[".", "-name", "fixed.txt"])));
        assert!(!has_wild(&args(&["-n", "b2", "f.txt"])));
    }

    #[test]
    fn detects_shell_script_names() {
        for name in ["./build.sh", "../x.bash", "/tmp/a.sh", "script.zsh", "a.ksh"] {
            assert!(is_shell_script_name(name), "{}", name);
        }
        for name in ["echo", "git", "npm", "-sh", "build.sh.exe"] {
            assert!(!is_shell_script_name(name), "{}", name);
        }
    }

    #[test]
    fn sudo_strips_prefix() {
        match parse_sudo_args(&args(&["apt", "update"])) {
            SudoAction::Run(cmd) => assert_eq!(cmd, args(&["apt", "update"])),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn sudo_skips_value_options() {
        match parse_sudo_args(&args(&["-u", "root", "-E", "apt", "install", "git"])) {
            SudoAction::Run(cmd) => assert_eq!(cmd, args(&["apt", "install", "git"])),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn sudo_without_command_is_an_error() {
        assert!(matches!(
            parse_sudo_args(&args(&[])),
            SudoAction::Error(_)
        ));
    }

    #[test]
    fn sudo_k_is_silent() {
        assert!(matches!(
            parse_sudo_args(&args(&["-k"])),
            SudoAction::Silent
        ));
    }

    #[test]
    fn sudo_list_reports_permission() {
        assert!(matches!(
            parse_sudo_args(&args(&["-l"])),
            SudoAction::Info(_)
        ));
    }

    #[test]
    fn sudo_login_shell_is_rejected() {
        assert!(matches!(
            parse_sudo_args(&args(&["-i"])),
            SudoAction::Error(_)
        ));
    }

    #[test]
    fn sudo_echo_executes_inside_shell() {
        use crate::env::Env;
        use crate::parser;
        let mut ctx = Context::new(Env::new("test".into()));
        let parsed = parser::parse("sudo echo hi", &ctx.env).unwrap();
        let out = run_pipeline(&parsed.pipelines[0].1, &mut ctx);
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.code, 0);
    }

    #[test]
    fn sudo_alone_is_not_a_cmd_shell() {
        use crate::env::Env;
        use crate::parser;
        let mut ctx = Context::new(Env::new("test".into()));
        let parsed = parser::parse("sudo", &ctx.env).unwrap();
        let out = run_pipeline(&parsed.pipelines[0].1, &mut ctx);
        assert_ne!(out.code, 0);
        assert!(out.stderr.contains("缺少命令"));
    }

    #[cfg(windows)]
    #[test]
    fn cmd_shim_is_launched_through_cmd() {
        use crate::env::Env;
        let dir = std::env::temp_dir().join(format!("wren_cmd_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let shim = dir.join("hello.cmd");
        std::fs::write(&shim, "@echo hello\r\n").unwrap();

        let mut ctx = Context::new(Env::new("test".into()));
        ctx.env.set("PATH", &dir.to_string_lossy());
        let (program, args, found) =
            resolve_executable("hello".into(), vec!["-v".into()], &ctx);
        assert!(found);
        assert_eq!(program, "cmd.exe");
        assert_eq!(args[0], "/C");
        assert!(args[1].ends_with("hello.cmd"));
        assert_eq!(args[2], "-v");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_substitution_runs_in_subshell() {
        use crate::env::Env;
        let mut ctx = Context::new(Env::new("test".into()));
        let before = ctx.cwd.clone();

        let expanded = substitute_commands("echo $(echo hi)", &mut ctx);
        assert_eq!(expanded, "echo hi");

        // 子 shell 里的 cd 不应改变主 shell 的 cwd。
        let _ = substitute_commands("$(cd /c)", &mut ctx);
        assert_eq!(ctx.cwd, before);
    }

    #[test]
    fn single_quotes_block_substitution() {
        use crate::env::Env;
        let mut ctx = Context::new(Env::new("test".into()));
        let expanded = substitute_commands("echo '$(echo hi)'", &mut ctx);
        assert_eq!(expanded, "echo '$(echo hi)'");
    }

    #[test]
    fn backticks_are_substituted() {
        use crate::env::Env;
        let mut ctx = Context::new(Env::new("test".into()));
        let expanded = substitute_commands("echo `echo hi`", &mut ctx);
        assert_eq!(expanded, "echo hi");
    }
}
