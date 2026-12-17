# Wren

> **Wren**（鹪鹩）—— 一只小巧、敏捷、轻快的鸟。以此命名这个**轻量、无负担**的 Windows Linux 风格命令行兼容层。

一个用 **Rust** 从零实现的、运行在 **Windows** 上的 Linux 风格终端与命令行兼容层。

从 **v0.3.0** 起，Wren 提供一个**独立的 Windows 桌面应用**（`wren-app.exe`）：顶部常驻系统状态栏，多标签终端可连接本地 Wren Shell、任意 WSL 发行版以及任意标准 SSH 服务器；登录后状态栏会自动切换并实时显示对应系统的 CPU、内存、磁盘、网络、负载与运行时长。桌面应用不依赖 Windows Terminal，也不需要 WSL 才能运行本地命令。

命令行部分**不依赖 WSL、Cygwin 或 MSYS2**。它提供一个 bash 风格的交互式提示符，把常见 Linux 命令用 Rust 原生实现，并把其它命令自动翻译为 Windows 等价命令执行，同时维护一套 Linux 风格的环境变量（PATH 用 `:` 分隔、HOME/USER 等）并同步给子进程。

像鹪鹩一样：**体积小、启动快、不挑环境**——单个可执行文件，即下即用。

---

## 0.4.6 更新

**顶部只留计算机运行状态。**

原先状态栏有两行：第一行是会话标识（`[WSL]` 徽标 + 状态点 + 主机名 + 系统名）加右侧「＋ 连接 / ◫ 详情 / ○ 置顶 / 时钟」，第二行才是 CPU、内存、磁盘、网络等指标。第一行整行移除，状态栏现在只有指标一行。

### 入口去向

| 原按钮 | 现在的入口 |
|---|---|
| ＋ 连接 | `Ctrl+Shift+N`、标签栏 `＋` 菜单、终端右键菜单、欢迎页 |
| ◫ 详情 | `F12` |
| ○ 置顶 | 按需求移除，不再提供 |
| 时钟 | 按需求移除，不再提供 |

会话类型与主机名在标签栏已经能看到，详情面板里也有完整信息，因此第一行的标识属于重复展示。

### 实现说明

- `status_bar()` 只渲染指标行，删掉 `badge_text` / `host` / `os` / `dot` / `state_text` 等仅服务第一行的变量。
- 一并清理由此产生的死代码：`icon_button()`、`set_always_on_top()`、`top_applied` 字段、启动时应用置顶的逻辑、`format::clock()`。
- `config.always_on_top` 字段**保留**：老配置文件里有这个键，删字段会让反序列化丢配置；保留但不读取，向后兼容。
- 异常提示不丢：第二行原有的「状态：离线 / 未启用远端轮询 / 正在连接…」仍在，并带 tooltip 说明原因。

测试 157 passed。

---

## 0.4.5 更新

**修一个让标签栏整体失效的 bug。**

0.4.4 及之前，标签的右键菜单挂在外层 `Frame` 的 response 上：

```rust
frame_resp.response.context_menu(|ui| { ... });
```

egui 的 `context_menu()` 内部会对传入的 response 执行 `interact(Sense::click())`，把覆盖**整块标签（含文字与 × 按钮）**的外框也注册成一个可点击控件。它和内部按钮的矩形完全重叠、又更晚注册，命中测试会优先取它，于是：

- 点击标签文字 → 无反应，切不了标签
- 点击 × → 无反应，关不掉标签

修复是把菜单改挂到文字按钮的 response 上，让点击与右键由同一个控件处理，不再有竞争。

> 0.4.1 曾声称修过「标签点不动」，但那次动的是重命名输入框抢焦点的问题，与这个 bug 无关。本版是真正的修复。

新增 2 个回归测试把这个机制钉住：`context_menu_on_frame_swallows_tab_click`（挂外框时点击必须被吞，钉住 egui 行为）与 `context_menu_on_label_keeps_tab_clickable`（挂文字按钮时标签与 × 都能点）。

测试 155 → 157 passed。

---

## 0.4.4 更新

本版不新增功能，只把 WSL 探测失败时的报错改到能用来排查问题。此前无论什么原因失败，界面都只显示一句「无法读取 WSL 发行版 / 无法启动命令：拒绝访问。(os error 5)」——用户既不知道是哪个程序被拦，也不知道该去查什么。

### 报错会点名是哪个程序

- 所有子进程调用的启动错误现在都带上程序名：`无法启动 wsl.exe：拒绝访问`，而不再是笼统的「无法启动命令」。
- 按错误类型给出不同措辞：`NotFound` → 「找不到 xxx（未安装或不在 PATH 中）」；`PermissionDenied` → 「无法启动 xxx：拒绝访问（可能被安全软件或策略拦截）」。

### 区分三种 WSL 失败状态

新增 `WslProbeError` 三态分类，标题和正文都随类型变化：

| 分类 | 标题 | 用户该做什么 |
|---|---|---|
| `NotInstalled` | 系统未安装 WSL | 去「启用或关闭 Windows 功能」勾选 WSL |
| `Blocked` | 无法启动 wsl.exe | 查安全软件、组策略，或是否在受限环境中 |
| `Failed` | 读取 WSL 发行版失败 | 按正文里的具体错误处理 |

「没装 WSL」和「wsl.exe 被拦截」需要用户做的事完全不同，此前都走同一个错误分支，这是本版主要修的问题。

### 其它

- WSL 发行版列表的解析抽成独立纯函数 `parse_wsl_listing()`，可单独测试；表头识别由 `contains("NAME")` 改为大小写不敏感的 `lower.contains("name")`，避免发行版名里带 `name` 字样时被误判成表头。
- 错误文本改为自动换行，长报错不再被截断。
- 新增 4 个测试，覆盖 `*` 默认标记、中英双语表头、短行忽略、三种提示措辞。

---

## 0.4.3 更新

复制粘贴此前有一组互相独立的问题，叠加起来就是「很难用」：

### 粘贴

- **多行粘贴错位**：PTY 里的 `\n`（LF）只下移一行、不回行首，直接把剪贴板文本写进去会让每行相对上一行右偏一格。现在统一转成 `\r\n`，并把已经带 CRLF 的文本去重（不会变成 CRCRLF）。
- **全屏程序里粘贴乱套**：vim / less / htop 这类程序启用 bracketed paste 后，粘贴内容必须用 `\x1b[200~` … `\x1b[201~` 包起来，否则会被当成逐字按键，触发自动缩进和自动补全。现在按 `TermMode::BRACKETED_PASTE` 自动包裹。
- **打开查找/设置后粘贴失效**：原先 `has_focus` 为假时整个输入处理直接短路，粘贴也被一并丢掉。现在粘贴事件单独放行。

### 复制

- **跨屏复制丢内容**：`selectable_content()` 原先用 `grid.display_iter()`，只遍历当前视口的那 `screen_lines` 行。选区延伸到回滚历史区或跨屏拖选时，视口之外的部分被整段丢弃。现在改为 `iter_from(选区起点)` 并按选区终点提前收尾。
- **单击清掉选区**：此前每次鼠标按下都无条件重建选区，单击产生空选区，刚拖好的内容还没复制就没了。现在只有位移超过 4px 才算拖选，双击/三击/Alt 块选择仍在按下时立即建选区。
- **复制无反馈**：`Ctrl+Shift+C` 与右键「复制」成功后都会弹一次「已复制到剪贴板」。

### 新增右键菜单

终端区域右键提供**复制 / 粘贴 / 全选 / 清屏**四项，不必再记快捷键。无选区时「复制」置灰。「粘贴」直接读系统剪贴板（`arboard`），走与快捷键完全相同的换行归一化与 bracketed paste 处理。

### 其它

- **`Ctrl+X` 恢复**：egui-winit 会把 `Ctrl+X` 截获成 `Event::Cut`，此前终端没有对应分支，事件被静默吞掉，本该发出的 `^X` 丢失。
- **`Ctrl+C` 行为不变**：有选区时复制，无选区时仍发送 `^C` 中断程序。

---

## 0.4.2 更新

- **全新应用图标**：旧图标是紫→青跨色相渐变加白色粗 chevron，另有状态圆点与薄荷横杠，四个元素互相争重心，缩到任务栏的 16px 后糊成一团白块。新图标改为墨黑圆角底 + 单一薄荷色 chevron，线宽从 0.085 收到 0.062，只保留一个视觉元素——任务栏图标的真实尺寸约 16px，单元素是唯一不糊的选择。配色同时对齐了界面主体色。
- 图标仍由 `examples/make_icon.rs` 从同一份矢量描述超采样渲染全部 10 个尺寸（16 / 20 / 24 / 32 / 40 / 48 / 64 / 96 / 128 / 256），不引入位图资源。

---

## 0.4.1 更新

本版只修 0.4.0 引入的回归与体验问题，无新增功能，配置文件字段未变。

- **标签点击无反应**：重命名输入框此前每帧抢焦点，而 egui 的按钮要先拿到焦点才响应点击，导致整条标签栏点不动。现在只在进入编辑的首帧抢一次焦点，焦点被拿走就自动退出编辑。同时右键「重命名」也改走点击标签的同一路径，避免切走当前标签。
- **顶部状态栏占版面**：删掉品牌标签，「＋连接 / 详情 / 置顶」三个文字按钮换成单字符图标，常态下整行只剩主机名与图标；只有出错或取不到系统数据时才显示状态文字。
- **WSL 不再需要手动弹窗**：启动即在后台探测发行版，`＋` 菜单直接列出可连的发行版（默认发行版带标注），另附「重新检测」。检测是异步的，不影响首帧。
- **深色主题适配补全**：界面表面色此前写死一套深蓝，切到 solarized / gruvbox 后标签栏与对话框仍与终端割裂。现在整套层次色从终端背景/前景/强调色派生，切换主题即时重算；并补齐了此前遗漏而回落到 egui 亮色默认值的样式项（代码块底色、窗口描边、弹窗阴影、滑块进度、文本光标等）。

---

## 0.4.0 更新

### Shell 内核

- **后台任务**：支持 `cmd &`，新增内置命令 `jobs` / `fg` / `bg` / `kill`（`kill %N` 走作业表，`kill PID` 走 `taskkill`）。后台进程不弹控制台窗口，`fg` 可回放全部输出并正确传递退出码。
- **算术展开**：`$((...))` 现在真正求值，支持 `+ - * / % **`、比较与位运算。
- **正则 grep**：`grep` 改用正则匹配，补齐 `-E -i -v -n -c -l -q -w -F -r` 与 `-A/-B/-C` 上下文。装了 Git Bash 时仍优先用 GNU 版本。
- **`find -type`**：真正按 `-type d/f/l` 过滤，不再静默忽略该参数。
- **新增内置命令**：`source`（`.`）、`printf`、`test`（`[`）、`read`、`eval`。
- **`history`**：支持 `-c`、`history N`、`!!` 与 `!N`。
- **`tail -f`**：实现跟随模式，`-f` 不再被当成文件名。
- **长任务输出**：交互式管道改为流式转发，不再等到进程结束才一次性刷出（此前必须按 Ctrl+C 才能看到输出）。
- **中文输入**：命令行与桌面终端均可正常输入中文（仅设输出代码页为 UTF-8，不改输入代码页）。
- **中文输出乱码**：系统命令（`ping`/`ipconfig`/`tasklist` 等）按 OEM 代码页解码，不再出现 `Ping ...` 之类乱码。
- **修复于 Git Bash 后备通道**：带通配符的参数（`-name '*.rs'`、`--include='*.rs'`）此前会被 Git for Windows 的 MSYS2 runtime 在 bash 启动前提前展开，导致 `find` 报 `paths must precede expression`。现在含通配符时改以单条 `-c` 字符串传递（参数经严格 POSIX 引号转义）。

### 桌面应用（wren-app）

- **左右分屏**：`Ctrl+Shift+E` 开关右栏，`Ctrl+Shift+O` 切换左右焦点，分隔条可拖动、双击恢复 1:1。标签右键菜单可「在右侧分屏 / 取消分屏」，正在分屏的标签带 `◫` 标记。分屏状态按会话 id 跟踪，拖动或关闭标签不会错位。
- **终端内查找**：`Ctrl+F` 打开查找栏，支持区分大小写、上一个/下一个环形跳转与命中高亮。查找作用于当前获得焦点的那一栏。
- **设置面板**：`Ctrl+,` 打开，可调配色方案（4 套）、字号范围、回滚缓冲（1 000–200 000 行）、本地/WSL/SSH 刷新间隔、恢复标签开关、分屏比例，并内置快捷键一览。
- **标签增强**：右键菜单（重命名 `F2`、复制为新标签、左移/右移、关闭、关闭其它）；双击标签进入内联重命名，回车提交、Esc 取消。
- **会话恢复**：`restore_tabs` 开启后下次启动按上次的标签列表重建（默认关闭，避免自动触发 SSH 登录）。
- **文本选择增强**：双击选词、三击选整行、`Alt+` 块选择；复制时去除行尾填充空格，中文不再重复复制。
- **SSH**：`SshProfile` 新增跳板机（`-J`）、`ServerAliveInterval` 保活与 `ConnectTimeout`。
- **滚动缓冲可配**：`term::Config::scrolling_history` 由配置驱动。
- **新快捷键**：`Ctrl+W` 关闭标签、`F2` 重命名、`Ctrl+F` 查找、`Ctrl+,` 设置。

### 兼容性

配置文件新增字段全部带 `#[serde(default)]`，旧的 `app.json` 可直接使用，读取时会自动补齐并夹紧越界值。

---

## 快速开始

```bash
# 编译（需要 Rust 工具链）
cargo build --release

# 启动桌面应用（推荐）
.\target\release\wren-app.exe
# 或双击 run.bat（优先启动桌面应用）

# 只使用命令行 Shell
.\target\release\wren.exe

# 批处理方式运行脚本（需显式加 --batch）
.\target\release\wren.exe --batch < script.sh
echo "ls -la" | .\target\release\wren.exe --batch
```

> 说明：命令行 Shell 默认始终进入交互式 shell（确保双击/独立窗口启动都能看到提示符）。
> 只有显式传入 `--batch`（或 `-b`）才走批处理模式。若崩溃，错误信息会写入
> `%TEMP%\wren_panic.log`，便于排查。
>
> 桌面应用是纯 GUI 程序（Windows 子系统），不会附带控制台窗口；崩溃与运行日志写入
> `%APPDATA%\Wren\wren-app.log`。

### 安装（MSI）

从 [Releases](https://github.com/fengqshanl/WrenTerminal/releases) 下载 `Wren-*-x64.msi` 双击安装即可。安装程序会：

- 把 `wren-app.exe`（桌面应用）和 `wren.exe`（命令行 Shell）安装到 `C:\Program Files\Wren`
- 创建桌面 / 开始菜单的 **Wren** 快捷方式（启动桌面应用）以及 **Wren 命令行** 快捷方式
- 把安装目录加入系统 PATH
- **自动把 "Wren Terminal" 注册为 Windows Terminal 的一个 profile**（正式版与预览版都支持，所有用户账户）——安装完后新开一个 Terminal 标签页，下拉菜单里就能直接选到 Wren，无需手动执行任何脚本
- 卸载时自动清理该 profile

> 这个自动集成由 MSI 内置的自定义操作完成（安装时以 SYSTEM 权限遍历各用户的 Terminal 配置），对应的脚本是 `installer/staging/wren-terminal-profile.ps1`；日志写在 `%TEMP%\wren-terminal-profile.log`。
> 如果你用的是免安装的绿色版（直接拷可执行文件），可以手动运行该脚本：`powershell -ExecutionPolicy Bypass -File wren-terminal-profile.ps1 -Mode Install`。

命令行版本启动后你会看到熟悉的提示符：

```
   _   _   ____    _____   _   _
 | | | | |  _ \  | ____| | \ | |
 | | | | | |_) | |  _|   |  \| |
 | | | | |  _ <  | |___  | |\  |
 \ \_/ / | |_) | |_____| | | \ |
  \___/  |____/          |_|  \_

 Wren v0.4.6  — A lightweight Linux-style shell for Windows
 欢迎, zhangzhe ! 输入 help 查看可用命令，exit 退出。
 提示: 支持管道 | · 重定向 > >> < · 变量 $VAR · 历史 ↑/↓ · 补全 Tab

zhangzhe@ZHE:~$ echo hello
hello
zhangzhe@ZHE:~$
```

---

## 桌面应用（Wren App）

`wren-app.exe` 是一个独立的 Windows 桌面终端，不依赖 Windows Terminal，也不需要 WSL 即可运行本地 Wren 命令。

### 固定状态栏
- 顶部常驻，不随终端滚动；始终显示当前会话的目标系统
- 指标：CPU 使用率（含每核详情）、内存 / 交换分区、系统盘 / 根分区、网络实时速率、负载、运行时长、进程数、SSH 时延、本地时间
- **登录 WSL 或 SSH 后自动切换**：状态栏会显示远端 `/proc` 中的真实数据，而不是本机数据
- 点击 **详情**（或按 F12）展开右侧面板：CPU 型号与每核心占用、完整磁盘分区、网卡地址与速率、Top 进程、远端时间与时钟偏差、数据更新时间
- 数据刷新：本地 1.5 秒、WSL 4 秒、SSH 8 秒

### 多标签终端
- 本地 Wren Shell、WSL 发行版、任意标准 SSH 服务器可以同时开在多个标签页
- 标签页显示连接状态点；会话退出后保留最后的屏幕内容，可直接“重新连接”
- 终端支持 ANSI 16/256 色、中文宽字符、鼠标选择复制、Ctrl+C / Ctrl+V、滚轮与右侧可拖动的历史滚动条
- 窗口右下角状态与快捷键：
  - `Ctrl+Shift+T` 新建本地终端
  - `Ctrl+Shift+N` 打开连接管理器
  - `Ctrl+Shift+W` 关闭当前标签
  - `Ctrl+Tab` / `Ctrl+Shift+Tab` 切换标签
  - `Alt+1…9` 跳到指定标签
  - `Ctrl+=` / `Ctrl+-` / `Ctrl+0` 调整终端字号
  - `F12` 展开/收起系统详情
  - 状态栏 **置顶** 按钮可手动切换窗口置顶（默认关闭，不会自动置顶）

### 连接 WSL
1. 点击右上角 **＋ 连接** 或按 `Ctrl+Shift+N`
2. 选择 **WSL 发行版**，应用会自动运行 `wsl.exe -l -v` 检测已安装的发行版
3. 点击发行版右侧的 **连接**，或使用“默认发行版”

WSL 会话以 `wsl.exe -d <distro> --cd ~` 启动；状态栏通过 `wsl.exe ... sh -c` 读取远端 `/proc`，无需额外配置。

### 连接 SSH 服务器
1. 打开连接管理器，切换到 **SSH 服务器**
2. 点击 **＋ 新建 SSH 连接**，填写名称、主机、用户名、端口（默认 22），可选私钥路径
3. 保存后即可一键连接；配置保存在 `%APPDATA%\Wren\app.json`

SSH 使用系统自带的 `ssh.exe`，支持密码、密钥、ssh-agent 与首次连接的主机指纹确认。若希望顶部状态栏显示远端系统数据，需要**免密登录**（SSH 密钥或 ssh-agent）：状态采集会为每次轮询建立一个独立的 `ssh` 连接，无法在非交互模式下输入密码。状态栏会显示“状态离线”并在详情面板给出提示；终端本身不受影响。

> 远端状态采集依赖 Linux 的 `/proc`，适用于绝大多数 Linux 服务器。非 Linux 目标仍可正常打开终端，只是状态栏可能显示为离线。

### 配置与日志
- 配置：`%APPDATA%\Wren\app.json`（SSH 服务器、窗口大小、字号、置顶、详情面板状态）
- 日志：`%APPDATA%\Wren\wren-app.log`
- 终端组件基于 [alacritty_terminal](https://github.com/alacritty/alacritty) 与 [egui_term](https://github.com/Harzu/egui-term)（MIT），已按本项目需要做了 Windows 线程与输入修复，许可证见 `src/bin/wren-app/LICENSE-egui_term`。

---

## 为什么叫 Wren

鹪鹩（Wren）是地球上最小巧的鸟类之一，却以**活泼、机敏、鸣声嘹亮**著称。这个名字寄托了这个项目的设计取向：

- **轻**：单个可执行文件（约 1MB），无需安装运行时或依赖链
- **快**：Rust 原生实现常用命令，启动与响应迅速
- **灵活**：不挑环境，直接在 Windows 原生控制台安家，不依赖 WSL/虚拟机

---

## 功能特性

### 1. Linux 风格交互界面
- 彩色提示符 `user@host:~/path$`（root 显示 `#`）
- 上下方向键翻阅历史、Tab 命令/文件/变量补全（命令补全包含 PATH 中的可执行文件）
- 启动横幅、Ctrl-C/Ctrl-D 处理
- 历史持久化到 `~/.wren_history`
- 提示符传**纯文本**给行编辑器、颜色由高亮回调添加；用户名显示为 ASCII 拼音（真实中文用户名仍保留给 `whoami`），彻底避免 Windows 控制台宽字符导致的光标定位偏移

### 2. 命令解析
- 管道 `|`、输入重定向 `<`
- 输出重定向 `>` `>>`，错误重定向 `2>` `2>>` `2>&1`，合并重定向 `&>` `&>>`
- 连接符 `&&`、`||`、`;`
- 通配符展开 `*` `?` `[a-z]`（未加引号时，与 bash 一致；引号内的通配符按字面量处理）
- 命令替换 `$(命令)` 与反引号 `` `命令` ``，在子 shell 中执行，`cd` 不会影响主 shell
- 单引号 / 双引号、反斜杠转义，支持引号拼接（`a"b c"d` → `ab cd`）
- 变量展开 `$VAR`、`${VAR}`、`$?`（上一条命令的退出码）、`$$`（PID）、`~`
- `/tmp` 映射到 Windows 临时目录，`/dev/null` 映射到 `NUL`

### 3. 内置命令（Rust 原生实现）
`help` `exit` `clear` `pwd` `cd` `ls` `echo` `cat` `head` `tail` `wc` `grep` `find`
`mkdir` `rmdir` `rm` `cp` `mv` `touch` `export` `unset` `env` `which` `history`
`uname` `whoami` `hostname` `date` `seq` `true` `false` `type` `tree` `sleep`
`apt` `apt-get` `update` `man` `nproc` `free` `uptime` `alias` `unalias`

别名：`ll` → `ls -l`，`la` → `ls -a`，`..` → `cd ..`，`...` → `cd ../..`，`cls` → `clear`

自定义别名会保存到 `~/.wren_aliases`，下次启动自动加载：

```bash
alias gs='git status'
alias ll='ls -l'
unalias gs
alias                # 列出所有别名
```

`cd` 会像 bash 一样做词法归一化，`cd ../..` 后提示符显示 `/d/code` 而不是 `/d/code/app/../..`。

### 4. apt 风格软件包管理

内置 `apt` / `apt-get`，把 Ubuntu 的命令习惯带到 Windows。后端优先使用
Windows 自带的 **winget**（找不到时自动回退到 Chocolatey / Scoop）：

| 命令 | 作用 |
|---|---|
| `apt update` | 刷新软件包索引（`winget source update`） |
| `apt search <关键词>` | 搜索软件包 |
| `apt install <包...>` | 安装软件（自动把 `git`、`python3`、`7zip` 等名称解析为包 ID） |
| `apt show <包>` | 查看软件包信息 |
| `apt list --installed` | 列出已安装软件 |
| `apt list --upgradable` | 列出可升级软件 |
| `apt upgrade [包...]` | 升级全部或指定软件 |
| `apt remove <包...>` | 卸载软件（`purge` / `uninstall` 同义） |
| `apt download <包...> [-d 目录]` | 只下载安装程序，不安装 |

```bash
apt update
apt search git
apt install git
apt install python3          # 自动解析到 Python.Python.3.x
apt download 7zip -d ~/Downloads
sudo apt install 7zip        # sudo 是透明前缀，实际直接执行 apt
```

- 支持 `apt install 包名=版本`、`-y` / `--yes`、`--source winget|msstore`
- `apt upgrade`（不带包名）在交互模式下会先确认；批处理模式需要加 `-y`
- 包名与 Ubuntu 并不完全等价：Wren 会先搜索，再按
  “精确 ID → 精确名称 → 精确 moniker → 唯一搜索结果” 的顺序选择，
  有歧义时会列出候选包 ID
- 交互式终端里会显示 winget 的实时下载/安装进度；在管道或批处理中自动捕获输出
- `sudo` 在 Windows 上没有真正的用户切换：`sudo <命令>` 会以当前权限直接执行，
  需要管理员权限的安装程序通常会自动弹出 UAC，失败时请右键“以管理员身份运行” Wren

### 5. 可选的 Git Bash 后备（大幅扩展 GNU 工具覆盖）

Wren 本身不依赖 WSL / Cygwin / MSYS2，但如果你安装了 **Git for Windows**
（很多开发机都有），Wren 会自动发现它的 `bash.exe`，并在以下场景把命令交给
Git Bash 执行：

- Windows PATH 中找不到的命令
- Windows 有同名工具、但语义不同的 GNU 命令，例如：
  `sed` `awk` `sort` `uniq` `cut` `tr` `tee` `xargs` `stat` `du` `df`
  `chmod` `chown` `readlink` `realpath` `basename` `dirname`
  `md5sum` `sha1sum` `sha256sum` `base64` `gzip` `gunzip` `bzip2` `xz`
  `tar` `diff` `patch` `file` `xxd` `od` `split` `paste` `join`
  `comm` `cmp` `nl` `fold` `fmt` `expand` `unexpand` `tac` `shuf`
  `mktemp` `timeout` `less` `vim` `nano` `unzip` `id` `groups` `iconv` …

```bash
sed -i 's/foo/bar/g' file.txt
awk '{print $2}' data.txt
sort -k2 -n data.txt | uniq -c
tar -czf backup.tar.gz src/
md5sum README.md
df -h
```

- `npm` / `pnpm` / `yarn` / `npx` 等 `.cmd` shim 会自动经 `cmd /C` 启动，可直接使用
- `git` 自动带上 `-c core.quotepath=false`，中文文件名以 UTF-8 显示，而不是 `\345...` 转义
- `ls` 按 CJK 显示宽度对齐中英文混合文件名
- 关闭后备：`export WREN_NO_GITBASH=1`
- 指定自定义 bash：`export WREN_GIT_BASH='D:\Tools\Git\bin\bash.exe'`

> 说明：这能把常见 GNU 工具覆盖得比较完整，但 Windows 不是 Linux。
> systemd、iptables、内核模块、`/proc`、APT/dpkg 等 Linux 专有机制没有等价物，
> 这类场景仍建议使用 WSL。所谓“95% 命令”取决于日常命令集合：常规文件、文本、
> 网络和开发工具基本可用，系统管理类命令需要逐个确认。

### 6. Wren 自身更新

- 交互式启动时读取 `~/.wren_update_check` 缓存；如果 GitHub Releases 上有更新，
  会在启动横幅后提示（例如）：
  ```
  发现 Wren 新版本 v0.2.2（当前 v0.2.1）
  运行 `update` 下载并安装，或访问 https://github.com/fengqshanl/WrenTerminal/releases
  ```
- 缓存 24 小时；过期后在后台检查，不阻塞提示符。网络失败缓存 6 小时。
- 相关命令：
  ```bash
  update --check    # 只检查最新版本
  update            # 下载并安装（会先确认）
  update -y         # 自动确认（批处理模式必需）
  ```
- 更新流程：下载 MSI 到 `%TEMP%` → 校验文件头 → 请求 UAC → 等待当前 Wren 退出 →
  `msiexec /passive` 安装。安装完成后重新打开 Wren。
- 关闭启动检查：`export WREN_NO_UPDATE_CHECK=1`
- 更新源：[GitHub Releases](https://github.com/fengqshanl/WrenTerminal/releases)

### 7. Linux → Windows 命令翻译
非内置命令在启动子进程前自动翻译，映射表见 `src/translator.rs`：

| Linux 命令 | Windows 等价 |
|---|---|
| `ip address` / `ip addr` | `ipconfig` |
| `ip link` | `ipconfig /all` |
| `ip route` | `route print` |
| `ip neigh` | `arp -a` |
| `ifconfig` / `ifconfig -a` | `ipconfig` / `ipconfig /all` |
| `ps` / `ps aux` / `ps -ef` | `tasklist` |
| `ps -p PID` | `tasklist /FI "PID eq PID"` |
| `kill -9 PID` | `taskkill /F /PID PID` |
| `killall` / `pkill` | `taskkill /F /IM` |
| `netstat -tulpn` / `ss -tulpn` | `netstat -ano` |
| `ping -c N` | `ping -n N` |
| `top` / `htop` | `taskmgr` |
| `open` / `xdg-open` | `cmd /c start ""` |
| `ln -s` | `cmd /c mklink` |
| `python3` | `python` |
| `wget` | `curl -L`（含参数转换） |
| `grep`（内置兜底） | `findstr`（含参数转换） |
| `yum` / `dnf` / `brew` | 提示改用 `apt` |

未命中的命令原样透传；如果安装了 Git for Windows，还会自动交给 Git Bash。
因此 `git`、`curl`、`npm`、`pnpm`、`dir`、`ipconfig` 等可直接调用，
`sed` / `awk` / `tar` / `sort` 等 GNU 工具也可用。

### 8. 路径与环境
- `/c/Users/foo` ↔ `C:\Users\foo` 自动互转；`~` 展开为主目录
- PATH 在内部以 `:` 展示，启动子进程时转回 `;`
- `export` 的变量立即同步到进程环境，子进程可见

---

## 项目结构

```
src/
├── main.rs          # 命令行 Shell 入口 + panic 日志钩子
├── lib.rs           # 命令行模块声明
├── bin/wren-app/    # 独立桌面应用
│   ├── main.rs      # GUI 入口、字体、panic/日志
│   ├── app.rs       # 应用状态、标签页、会话生命周期、快捷键
│   ├── ui.rs        # 顶部状态栏、详情面板、标签栏、终端区域、主题
│   ├── connect.rs   # 本地 / WSL / SSH 连接窗口与 SSH 配置表单
│   ├── session.rs   # 会话创建（wren.exe / wsl.exe / ssh.exe）
│   ├── stats.rs     # 本地 sysinfo 与远端 /proc 状态采集
│   ├── config.rs    # %APPDATA%\Wren\app.json 持久化
│   ├── view.rs 等   # 基于 egui_term / alacritty_terminal 的终端部件
├── shell.rs         # REPL 主循环、提示符、启动界面、批处理模式、Windows 控制台初始化
├── parser.rs        # 分词、引号、变量展开、管道/重定向/连接符解析
├── globber.rs       # shell 风格通配符展开（* ? [a-z]，含隐藏文件规则）
├── builtins.rs      # 内置命令实现 + 上下文(Env/cwd/history) + 输出类型
├── pkg.rs           # apt 风格包管理前端（winget / choco / scoop）
├── update.rs        # 启动更新检查、update 命令、MSI 下载与安装
├── winutil.rs       # 程序查找、Git Bash 检测、权限判断、控制台输出清理
├── translator.rs    # Linux → Windows 命令映射表（可扩展）
├── executor.rs      # 管道/重定向串联、外部进程启动、.cmd shim 与 Git Bash 后备
├── env.rs           # Linux 风格环境变量与 Windows 进程环境同步
├── pathutil.rs      # POSIX ↔ Windows 路径互转、~ 展开
└── completer.rs     # Tab 补全（命令/文件/变量）
```

---

## 设计说明与边界

这是一个**兼容层 / 便利工具**，不是一个完整的 Linux 用户态。需要如实说明几点：

1. **命令覆盖**：内置命令覆盖日常高频操作；Linux 有成千上万个独立程序，无法全部内置。未内置的命令走“翻译 + 透传 + 可选 Git Bash 后备”策略——能映射的映射，不能映射的交给 Windows；装了 Git for Windows 时再交给 Git Bash。**“95% 命令”不是可保证的硬指标**：常规文件、文本、网络、开发工具覆盖较好，systemd / iptables / 内核 / `/proc` / APT 等 Linux 专有机制仍需 WSL。
2. **语义差异**：部分内置命令是简化实现（如 `grep` 是子串匹配而非完整正则，`find` 仅支持 `-name`）。需要完整 GNU 行为时，安装 Git for Windows 后 Wren 会优先使用 `sed` / `awk` / `sort` / `tar` 等 GNU 工具；更完整的 Linux 用户态请用 WSL。
3. **外部程序输出编码**：Windows 原生命令输出的中文在部分场景下可能受代码页影响；交互模式已尝试启用 UTF-8 与虚拟终端。
4. **包管理**：`apt` 是 winget / Chocolatey / Scoop 的前端，不维护 Ubuntu 的 `.deb` 仓库与依赖树；软件包名称、版本和可用性由 Windows 包源决定，和 Ubuntu 并不一一对应。
5. **权限**：Windows 没有真正的 `sudo`；`sudo <命令>` 会以当前权限直接执行。需要管理员权限的安装程序通常会弹出 UAC，失败时请右键“以管理员身份运行” Wren。
6. **自更新**：`update` 依赖 GitHub Releases 上有比当前版本更新的正式 Release；启动检查每 24 小时最多访问一次 GitHub API，可用 `WREN_NO_UPDATE_CHECK=1` 关闭。
7. **路径**：POSIX 绝对路径需写成 `/c/...`、`/d/...` 形式；`/usr/bin` 这类映射到当前盘根目录（仅为便利，不代表真实存在）。

---

## 如何扩展

**添加命令翻译**：在 `src/translator.rs` 的 `COMMAND_MAP` 增加条目，或在 `translate()` 的 `match` 中加专门分支处理参数改写。

```rust
// 例：新增映射
("mytool", "mytool.exe"),
```

**添加内置命令**：
1. 在 `src/builtins.rs` 的 `BUILTINS` 列表登记（用于 help/补全）
2. 在 `is_builtin()` 的匹配中加入命令名
3. 在 `run()` 的分发 `match` 中加入分支并实现 `cmd_xxx()` 函数

**更换应用图标**：图标由 `examples/make_icon.rs` 以矢量方式生成（圆角渐变底 + 终端提示符 `>_`），可直接调整其中的配色与几何常量后重新生成：

```bash
cargo run --release --example make_icon -- installer/staging/wren.ico .workbuddy/icon-preview
```

生成后会输出 16～256 共 10 个尺寸并自动校验 ICO 可被解析；`wren-app.exe` 在编译时嵌入该文件，MSI 快捷方式也引用它。

---

## 测试

```bash
cargo test
```

当前包含 151 个单元测试：解析器、路径转换、拼音用户名映射、winget 表格解析、`sudo` 参数解析、
`ip` / `ps` / `kill` / `ping` 参数翻译、更新缓存与版本比较、Git Bash 后备与 shell 引号转义、
算术展开、作业表、分屏几何与分屏状态映射、终端配色与统计解析、粘贴换行归一化与
bracketed paste、跨屏选区拼接与宽字符占位处理等，全部通过。

---

## 名称变更说明

本项目原名 **linuxTerminal**，v0.1.0 起正式更名为 **Wren**。更名涉及：

- 包名与可执行文件：`linux_terminal` → `wren`（`wren.exe`）
- 历史文件：`~/.linux_terminal_history` → `~/.wren_history`
- 崩溃日志：`%TEMP%\linux_terminal_panic.log` → `%TEMP%\wren_panic.log`
- 启动脚本：`run.bat` 现指向 `wren.exe`

> 注：物理项目目录仍为 `D:\code\linuxTerminal`（这是工作区路径，改名会影响启动脚本与预览，故保留）。
