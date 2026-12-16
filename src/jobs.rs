//! 作业控制：后台任务（`cmd &`）与 `jobs` / `fg` / `bg` / `kill %N`。
//!
//! Windows 没有 POSIX 作业控制（没有 SIGTSTP、没有进程组暂停），
//! 因此这里的「暂停」是 Wren 自己维护的语义：
//!
//! - `bg` 对已在后台运行的任务是空操作；
//! - `fg` 把作业的输出回放到当前终端并等待它结束；
//! - `Ctrl+Z` 不支持，`Ctrl+C` 结束当前前台进程。
//!
//! 作业的输出流在后台由独立线程持续读出并缓存，前台化时一次性回放，
//! 这样既不会让子进程因管道写满而阻塞，也不会丢日志。
//!
//! 作业表本身是共享的（`Arc`）：`source` 与 `$( )` 会克隆 `Context`，
//! 克隆后必须看到同一批作业，否则 `jobs` 在子上下文里就成了空列表。

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 一个后台作业的当前状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// 子进程已退出，但输出还没有被回放。
    Done(i32),
    /// 已被 kill 或 fg 结束并回放。
    Reaped,
}

/// 后台作业共享的可变状态。
struct JobInner {
    /// 已产生但尚未回放的输出（stdout + stderr 按到达顺序合并）。
    pending: Vec<u8>,
    /// 最近一次检查到的退出码；None 表示仍在运行。
    exit: Option<i32>,
}

struct Job {
    id: usize,
    command: String,
    started: Instant,
    inner: Arc<Mutex<JobInner>>,
    child: Option<Child>,
    state: JobState,
}

impl Job {
    /// 轮询子进程状态（非阻塞）。
    fn poll(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        if let Ok(Some(status)) = child.try_wait() {
            let code = status
                .code()
                .unwrap_or(if status.success() { 0 } else { 1 });
            if let Ok(mut guard) = self.inner.lock() {
                guard.exit = Some(code);
            }
            self.state = JobState::Done(code);
            self.child = None;
        }
    }

    /// 取出并清空尚未回放的输出。
    fn take_output(&self) -> String {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let bytes = std::mem::take(&mut guard.pending);
        // 后台输出是原始字节，必须按控制台代码页解码，否则中文全是乱码。
        crate::winutil::decode_console_bytes(&bytes)
    }
}

/// 作业表。挂在 `Context` 上，克隆后共享同一份数据。
#[derive(Clone, Default)]
pub struct JobTable {
    inner: Arc<Mutex<BTreeMap<usize, Job>>>,
    next_id: Arc<AtomicUsize>,
}

impl JobTable {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(BTreeMap::new())),
            next_id: Arc::new(AtomicUsize::new(1)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<usize, Job>> {
        match self.inner.lock() {
            Ok(g) => g,
            // 锁中毒时不能 panic：作业表只是辅助功能，宁可跳过也不能带崩 shell。
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 启动一条后台命令。
    pub fn spawn(
        &mut self,
        command: String,
        program: &str,
        args: &[String],
        cwd: &std::path::Path,
        envs: std::collections::HashMap<String, String>,
    ) -> Result<usize, String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            // 后台任务不读终端输入：否则多个任务会抢同一个控制台。
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            // 后台任务不弹独立控制台窗口。
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{program}: 未找到命令")
            } else {
                format!("{program}: {e}")
            }
        })?;

        let inner = Arc::new(Mutex::new(JobInner {
            pending: Vec::new(),
            exit: None,
        }));

        // stdout / stderr 各起一个读线程，都写进同一份 pending，
        // 前台化时看到的先后顺序与真实执行基本一致。
        let mut readers: Vec<Box<dyn Read + Send>> = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(Box::new(out));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(Box::new(err));
        }
        for mut pipe in readers {
            let sink = inner.clone();
            std::thread::Builder::new()
                .name("wren-job-io".into())
                .spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match pipe.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                let mut guard = match sink.lock() {
                                    Ok(g) => g,
                                    Err(p) => p.into_inner(),
                                };
                                guard.pending.extend_from_slice(&buf[..n]);
                            },
                            Err(_) => break,
                        }
                    }
                })
                .ok();
        }

        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.lock().insert(
            id,
            Job {
                id,
                command,
                started: Instant::now(),
                inner,
                child: Some(child),
                state: JobState::Running,
            },
        );
        Ok(id)
    }

    /// 当前是否没有任何作业。
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// 最近创建的作业 id（`fg` / `bg` 不带参数时使用）。
    pub fn last_id(&self) -> Option<usize> {
        self.lock().keys().next_back().copied()
    }

    /// `jobs` 命令的输出文本。
    pub fn render(&mut self) -> String {
        let mut table = self.lock();
        if table.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for job in table.values_mut() {
            job.poll();
            let status = match job.state {
                JobState::Running => "运行中".to_string(),
                JobState::Done(code) => format!("已完成（退出码 {code}）"),
                JobState::Reaped => "已结束".to_string(),
            };
            out.push_str(&format!(
                "[{}]  {}  {}  {}\n",
                job.id,
                format_elapsed(job.started.elapsed()),
                status,
                job.command
            ));
        }
        // 已回收的作业不再占位。
        table.retain(|_, j| j.state != JobState::Reaped);
        out
    }

    /// `fg %N`：等待作业结束并回放输出。返回 (退出码, 输出)。
    pub fn foreground(&mut self, id: usize) -> Result<(i32, String), String> {
        loop {
            {
                let mut table = self.lock();
                let Some(job) = table.get_mut(&id) else {
                    return Err(format!("fg: {id}: 没有这个作业"));
                };
                job.poll();
                if job.child.is_none() {
                    break;
                }
            }
            // 轮询期间让出 CPU；30ms 对交互体验足够，也避免忙等。
            std::thread::sleep(Duration::from_millis(30));
        }

        let mut table = self.lock();
        let Some(job) = table.remove(&id) else {
            return Err(format!("fg: {id}: 没有这个作业"));
        };
        let output = job.take_output();
        let code = match job.inner.lock() {
            Ok(g) => g.exit.unwrap_or(0),
            Err(p) => p.into_inner().exit.unwrap_or(0),
        };
        Ok((code, output))
    }

    /// `bg %N`：Windows 上无法真正「继续」被暂停的进程，
    /// 对仍在运行的作业是空操作；对已结束的作业给出明确提示。
    pub fn background(&mut self, id: usize) -> Result<String, String> {
        let mut table = self.lock();
        let Some(job) = table.get_mut(&id) else {
            return Err(format!("bg: {id}: 没有这个作业"));
        };
        job.poll();
        match job.state {
            JobState::Running => Ok(format!("作业 [{id}] 本来就在后台运行")),
            JobState::Done(code) => Ok(format!("作业 [{id}] 已结束（退出码 {code}）")),
            JobState::Reaped => Err(format!("bg: {id}: 作业已回收")),
        }
    }

    /// 结束一个作业（`kill %N`）。
    pub fn kill(&mut self, id: usize) -> Result<String, String> {
        let mut table = self.lock();
        let Some(mut job) = table.remove(&id) else {
            return Err(format!("kill: {id}: 没有这个作业"));
        };
        if let Some(child) = job.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        job.child = None;
        Ok(format!("作业 [{id}] 已结束"))
    }

    /// 会话退出时清理：尽力结束仍在运行的后台进程，避免留下孤儿。
    pub fn shutdown(&mut self) {
        let ids: Vec<usize> = {
            let table = self.lock();
            table.keys().copied().collect()
        };
        for id in ids {
            let _ = self.kill(id);
        }
    }
}

fn format_elapsed(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_probe(table: &mut JobTable, mark: &str) -> Option<usize> {
        let dir = std::env::temp_dir();
        // 优先用 cmd（Windows），失败再试 sh（其它平台或携带 Git Bash）。
        table
            .spawn(
                format!("echo {mark}"),
                "cmd",
                &["/C".into(), format!("echo {mark}")],
                &dir,
                std::collections::HashMap::new(),
            )
            .or_else(|_| {
                table.spawn(
                    format!("echo {mark}"),
                    "sh",
                    &["-c".into(), format!("echo {mark}")],
                    &dir,
                    std::collections::HashMap::new(),
                )
            })
            .ok()
    }

    #[test]
    fn elapsed_formatting() {
        assert_eq!(format_elapsed(Duration::from_secs(5)), "5s");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1m05s");
        assert_eq!(format_elapsed(Duration::from_secs(3700)), "1h01m");
    }

    #[test]
    fn job_ids_are_unique_and_shared_on_clone() {
        let mut table = JobTable::new();
        let Some(first) = spawn_probe(&mut table, "a") else {
            // 运行环境没有可用的 shell，跳过（不视为失败）。
            return;
        };
        let second = spawn_probe(&mut table, "b").unwrap();
        assert_ne!(first, second);
        assert_eq!(table.last_id(), Some(second));

        // 克隆后看到的是同一份作业表（source / 子 shell 依赖这点）。
        let cloned = table.clone();
        assert_eq!(cloned.last_id(), Some(second));

        table.shutdown();
        assert!(table.is_empty(), "shutdown 后作业表应为空");
    }

    #[test]
    fn missing_job_reports_error() {
        let mut table = JobTable::new();
        assert!(table.foreground(42).is_err());
        assert!(table.background(42).is_err());
        assert!(table.kill(42).is_err());
    }
}