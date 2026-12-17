# TermPier（栈港）

按服务器组织终端、文件和数据库的桌面工作台。本仓库当前交付 **B01 · 桌面与工作区**：可运行的 Rust 原生桌面应用框架（eframe / egui 0.31）、分组与连接配置、显式演示工作区、布局与设置持久化，以及状态隔离测试。

> **范围说明**　B01 不包含真实 SSH、SFTP、进程/监控采集或数据库驱动。正常启动不包含任何预设主机、分组或数据库连接，也不会发起网络请求。演示模式只使用虚构主机与本地模拟数据。

## 环境与构建

- Rust 1.81 及以上（本批次在 Windows 11 x64、Rust 1.91.1 上开发与自测；依赖锁定在 `Cargo.lock`）。
- Windows 需要可用的 C 链接环境：推荐 Visual Studio Build Tools（MSVC）和 Windows SDK；也可使用 `x86_64-pc-windows-gnu` 目标与 MinGW-w64 GCC。macOS 与 Linux 使用常规系统构建工具。
- Linux 需能提供 X11 或 Wayland 图形环境；字体来自系统（见下文）。

```sh
cargo build --locked
cargo test --locked --workspace
cargo run --locked                 # 正常模式：SSH 空状态，无任何预设数据
cargo run --locked -- --demo       # 显式演示模式：虚构主机 A/B 与三栏演示工作区
```

首次构建需要联网获取 crates.io 依赖；运行时不需要浏览器、WebView、Node.js 或在线账号。

## 隔离配置与首次启动

配置保存在操作系统应用数据目录下的 `TermPier`（Windows 为 `%APPDATA%\TermPier`，macOS 为 `~/Library/Application Support/TermPier`，Linux 为 `$XDG_DATA_HOME/termpier` 或 `~/.local/share/termpier`）。两种启动方式使用彼此独立的子目录与 SQLite 文件：

| 启动方式 | 配置目录 | 数据库文件 | 首次启动内容 |
| --- | --- | --- | --- |
| `cargo run --locked` | `<根>/normal/` | `termpier.sqlite3` | 空：无分组、无主机、无数据库连接 |
| `cargo run --locked -- --demo` | `<根>/demo/` | `termpier.sqlite3` | 演示专用：两台虚构 SSH 主机与两个 SSH 分组；数据库仍为空 |

验收或自测时建议使用独立的配置根目录，避免触碰个人数据：

```sh
cargo run --locked -- --data-dir E:\Temp\termpier-accept
cargo run --locked -- --demo --data-dir E:\Temp\termpier-accept
# 分别写入 E:\Temp\termpier-accept\normal 与 E:\Temp\termpier-accept\demo
```

`--help` 与 `--version` 可直接查看命令行说明。启动时只在标准错误输出当前配置目录，不输出任何凭据（B01 也不收集凭据）。

## B01 已实现

- **启动与范围**：`termpier` 原生窗口（eframe 0.31 / egui，glow 渲染后端，开启 accesskit）。正常启动为 SSH 空状态，可保存主机配置与分组；真实“连接”动作明确提示将在 B02 接入，不联网。
- **演示模式**：只有传入 `--demo` 才加载演示配置：两台虚构主机 `api-01`（dev，测试环境）与 `db-01`（ops，生产环境），各自拥有可切换的本地模拟终端。所有身份、地址（`10.0.0.x`）、文件、系统指标和命令输出都明确标为演示/模拟，不执行真实程序。
- **SSH 三栏工作区**：左侧远程文件（演示虚拟文件系统）、中间终端、右侧系统信息。默认 1440 宽时约 256 / 904 / 280。
  - 终端页签：`+` 或右键/`⋯` 的“复制终端”在同主机工作区内新建独立页签；支持重命名、关闭当前页、关闭其他页签；关闭全部页签后主机与侧栏仍保留。
  - 演示终端内置本地模拟命令：`help`、`pwd`、`ls [-a]`、`cd`、`whoami`、`hostname`、`uname`、`echo`、`date`、`ping`（只排队演示延迟事件，不发包）、`reconnect`（模拟重连并提升连接代际）、`clear`、`exit`。未知命令只给出演示提示，绝不执行系统命令。
  - 每个主机工作区拥有独立的页签列表、当前页签、终端输入与滚动位置、文件目录/选中项/滚动位置和系统面板滚动位置；切换主机返回时恢复，不会重新初始化。
  - 每个工作区有连接代际（generation）。延迟结果带有工作区 ID、代际、请求编号和终端 ID；旧代际或已关闭目标的结果被丢弃并计数。
- **布局**：文件/系统两侧独立开关；“专注”模式临时收起两侧，退出恢复进入前的组合；专注中点侧栏会先退出专注再打开该侧。侧栏宽度可拖动并优先保留约 80 列终端；双击分隔线恢复默认。窗口变窄时先将右栏转为抽屉，再收左栏，继续缩窄后两侧都以抽屉打开；放大后按手动偏好恢复，窄窗自适应不会改写偏好。`Esc` 收起菜单/抽屉/退出专注。
- **分组与配置**：SSH 与数据库各自独立的分组树，可新建、新建子组、重命名、移动、删除（成员与子组移至上级或未分组，不删除连接）。折叠只影响列表。同一父级内分组不允许重名。环境标记保存在连接本身，移组不变。数据库连接手动添加，支持七种引擎类型，只保存非敏感元数据，状态始终为“未连接”，不测试、不连接、不启动驱动；取消无副作用。
- **右键与“更多”**：分组、主机/数据库配置行、文件行、文件空白区、终端页签、终端正文和系统面板标题都有同一个动作定义生成的原生菜单（右键与“⋯”等价）。菜单打开时只捕获目标与当前作用域/代际，不执行动作；切换主机/模式、目标消失或终端代际变化会让旧菜单失效。删除分组展示目标与去向；文件删除等未接入能力以禁用项显示原因，不会伪装可用。
- **设置**：主题（跟随系统/浅色/深色）、终端字号（10–24 pt）、布局说明与“恢复默认布局”、显示隐藏文件（点文件）、当前平台快捷键提示与平台标签。更改即时生效并保存；恢复布局只清布局偏好，不删除连接、分组或设置。
- **本地持久化**：SQLite（`rusqlite` bundled）版本化迁移（当前 schema 版本 1）。表：`groups`、`ssh_hosts`、`db_configs`、`layouts`、`settings`。重启恢复分组、连接配置、布局与设置；不会恢复或创建任何认证或连接会话。
- **快捷键路由**：按平台区分——Windows/Linux：`Ctrl+Shift+T` 同主机新终端、`Ctrl+C` 终端中断、`Ctrl+Shift+C/V` 终端文本复制/粘贴、`Ctrl+Shift+W` 关闭终端页、`Ctrl+Shift+F` 查找、`Ctrl+,` 设置、`Shift+F10` 打开对象菜单；macOS：`⌘T`、`⌘W`、`⌘C/V`、`⌃C` 中断、`⌘F`、`⌘,`，辅助点按/Control 点按打开菜单。IME 组词期间一律不触发应用快捷键。B01 的“中断”作用于演示输入；真实程序中断、文本复制/粘贴、查找随 B02 接入。
- **系统字体**：优先使用系统字体，不向仓库提交字体文件。Windows：Segoe UI / Segoe UI Bold / Microsoft YaHei / Consolas；macOS 候选：系统 UI / PingFang / Menlo；Linux 候选：DejaVu Sans / Noto Sans CJK / DejaVu Sans Mono。缺失时退回 egui 内置拉丁字体并跳过缺失的候选。

## 明确未实现（后续批次）

- 真实 SSH 认证、主机指纹、PTY、真实多通道复用、断线与重连（B02/B03）；任何真实网络访问或凭据收集。
- 真实 SFTP 文件读写、上传下载、编辑冲突保护（B04）；当前文件面板是明确标注的只读演示数据。
- 真实 Linux 系统采集、进程结束、Docker、systemd（B05）；演示模式的“概览”是静态虚构数值，其余标签是占位说明。
- 一切数据库驱动、连接测试、SQL 执行、数据浏览（B06–B08）；B01 仅保存配置并显示“未连接”。
- 比较/合并、Git/SVN、云同步、AI、插件市场等首版排除项，本批次无入口。
- 系统级安装包、代码签名、macOS/Linux 实机运行与真实输入法测试（待后续批次或对应环境验证）。

## 模块结构

| 模块 | 作用 |
| --- | --- |
| `src/model.rs` | 共享数据模型：模式、分组、环境标记、连接配置、设置、布局偏好、ID |
| `src/config.rs` | 不依赖 UI/存储的分组与配置规则（重名校验、防环、移组、删除保留成员等） |
| `src/store.rs` | SQLite 持久化、版本化迁移、演示种子（仅 demo 配置目录首次启动） |
| `src/workspace.rs` | 运行工作区、终端页签、连接代际、事件路由、演示终端内置命令 |
| `src/layout.rs` | 侧栏宽度/可见性、专注往返、自适应抽屉、拖动与双击复位规则 |
| `src/shortcuts.rs` | 平台快捷键路由与提示表、IME 屏蔽 |
| `src/menu.rs` | 右键/“更多”的目标、作用域/代际失效、菜单动作明细 |
| `src/demo.rs` | 明确标注的虚构演示主机、虚拟文件系统、只读预览文本与系统样例 |
| `src/cli.rs` | 参数解析、`normal`/`demo` 配置目录隔离 |
| `src/theme.rs`、`src/app/` | eframe/egui 桌面外壳、主题与系统字体、三栏/数据库/设置/对话框等界面 |
| `tests/b01_acceptance.rs` | A01–A08 对应逻辑的集成测试 |

### B02 接入真实 SSH 时的替换边界

会被替换或接入真实实现的模拟部分集中在：`workspace::Runtime::run_demo_command`（本地模拟 Shell 与 `ping` 延迟事件）、`Runtime::copy_terminal`/`new_terminal_in_dir`（改用真实已认证连接的新通道，对应 B02 会话适配器）、`demo.rs` 的虚拟文件系统（改为 SFTP 适配器，B04）与虚拟系统指标（改为远端只读采样，B05）。

保持不变的核心接口与模型：`ConfigState` 分组/连接归属、`GroupKind`/`Mode`、workspace 宿主 ID 与连接代际、`WorkspaceEvent`（工作区/代际/请求/终端）路由规则、`LayoutPrefs`（按主机保存）、`MenuTarget`/`MenuAction` 对象动作定义、`Shortcuts` 路由与 `Store` 设置/布局持久化。真实连接管理器应实现并替换演示会话提供者，而不是让 UI 直接持有连接或按“当前标签”反推目标。

## 自动化测试与自测

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

测试覆盖：干净配置为空与迁移版本；演示/正式配置隔离；A/B 工作区页签复制、关闭与目录/滚动/焦点隔离；有效与旧代际延迟事件路由；四种侧栏组合的专注往返与窄窗不污染偏好；分栏拖动/双击复位与按主机宽度持久化；SSH 与数据库同名分组独立、删除非空组保留成员；七个数据库引擎配置保存与“未连接”语义、重启不自动连接；右键菜单目标、禁用项无动作、作用域/代际失效；设置持久化与恢复布局不删除连接；Windows/Linux 与 macOS 快捷键路由、Ctrl+C 中断语义与 IME 屏蔽；干净数据与演示数据无凭据字段。

手工自测的 A01–A08 记录（含截图位置、平台、实际结果与未测项）随提测交接资料提供，本地 `docs/` 交接资料不入库。

自测截图辅助：设置环境变量 `TERMPIER_SCREENSHOT_DIR=<目录>` 后运行，按 `F12` 会把当前视图通过 eframe/egui 视口截图保存为 `shot-000.png`、`shot-001.png`…。调试构建还支持 `TERMPIER_SELFTEST=<scenario>` 进入用于截图的状态（如 `demo_tabs`、`demo_focus`、`demo_settings`、`normal_db_dialog` 等；发布构建不编译该模块）。未设置这些变量时没有任何作用；此辅助不改变正常功能，也不访问网络。

## 数据与隐私

- B01 不收集也不存储密码、私钥、口令、Token 或连接串；模型与表单没有这些字段。
- 应用配置 SQLite 与任何用户数据库文件完全分开；B01 不打开用户数据库文件。
- 演示数据和正式数据分属不同目录与数据库；演示模式启动后只从本地静态数据渲染，不访问网络。
- 唯一写入系统剪贴板的动作是显式点击“复制路径”；不会在右键打开菜单时自动复制、粘贴、运行或删除。
