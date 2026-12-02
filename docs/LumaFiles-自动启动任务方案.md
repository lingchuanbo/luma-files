
---

> 面向使用者的操作说明——怎么打开、字段含义、可直接抄的示例、常见问题排查——见 [`LumaFiles-自动启动任务-使用指南.md`](./LumaFiles-自动启动任务-使用指南.md)。本文是设计与实现方案。

## 7. M4：从 TC `autorun.cfg` 导入（`autorun::import_tc_cfg`）

**这是一个按已知能力做的最佳努力实现,不是对照官方语法规范做的 1:1 翻译。** Autorun 插件自己的主页（<https://totalcmd.net/plugins/autorun>）只用一句话描述了能力——"能运行文件、执行 TC 的命令（cm_ 和 em_ 都支持）、设置环境变量、设置命令间延时、写 ini 值、加载库或插件"——并没有公开配置文件的精确关键字语法。下面的命令格式是按这句描述、参照同类插件配置文件常见的 `关键字=值` / `关键字 值` 写法设计出来的；真实存在的 `autorun.cfg` 如果用了不同的关键字,这个转换器会按行读取,认不出来的行一律产生警告、原样保留在报告里,绝不静默丢弃或瞎猜语义。

### 7.1 识别的命令（大小写不敏感,每行一条,`关键字=值` 或 `关键字 值` 两种写法都支持）

| TC 命令 | 生成的任务 |
|---|---|
| `RunFile=<路径>[,<参数>]` | `run` |
| `Command=<cm_… 或 em_…>` | `action`（§6：能解析，暂不能执行） |
| `SetEnv=<变量名>,<值>` | `set_env` |
| `Delay=<毫秒>` | `delay` |
| `LoadLibrary=<路径>` / `LoadPlugin=<路径>` | `load_plugin`（§6：能解析，暂不能执行） |

**故意不转换**：`WriteIni=<文件>,<分区>,<键>,<值>` 指向任意一个 ini 文件，而 LumaFiles 自己的 `config_set` 只写自己的配置文件。把两者等同起来，一旦文件/分区/键凑巧同名，就可能悄悄写坏完全不相关的设置——所以 `WriteIni` 行一律报警告，交给作者自己决定怎么转换，不做自动映射。

注释行（`;` 或 `#` 开头）、空行、`[分区]` 式的小节头都原样跳过，不产生警告——这些行本来就没有要转换的内容。

### 7.2 三个范例（均已落在 `crates/nohrs-core/src/config/autorun.rs` 的单元测试里）

**范例一：格式规整的文件**
```ini
; 作者写的注释，会被忽略
[autorun]
RunFile=%COMMANDER_PATH%\tools\warmup.exe,--quiet
SetEnv=LUMA_STARTED_FROM,autorun
Delay=300
Command=cm_RefreshView
```
转换结果：4 个任务（run / set_env / delay / action），零警告。

**范例二：空格写法 + `LoadLibrary` + `WriteIni`**
```ini
# 另一种风格，用空格代替 =
RunFile C:\Tools\sync.exe --once
LoadLibrary C:\TC\plugins\mytool.dll
WriteIni wincmd.ini,Configuration,ShowHiddenSystem,1
```
转换结果：2 个任务（run / load_plugin），1 条警告（`WriteIni` 那一行，提示需要手动转换）。

**范例三：手改过程中留下的问题行**
```ini
RunFile=notepad.exe

Delay=soon
Deley=100
SetEnv=OK,yes
```
转换结果：2 个任务（run / set_env），2 条警告——`Delay=soon` 不是数字，`Deley=100` 是拼错的关键字——但不影响前后两行正常转换。

### 7.3 界面入口

设置页「高级设置 → 自动启动任务」的任务列表区，紧挨着「+ 新建任务」按钮，新增「导入 TC 的 autorun.cfg」按钮：点击后弹出文件选择框，选中文件后在后台线程读取并转换，结果合并进当前任务列表（新任务的 id 若与已有任务冲突，自动改名为 `<id>-2`、`<id>-3`……，不会覆盖已有任务），并在状态栏提示导入了多少个任务、有多少行没能转换（连同原因写进日志）。

> 目标：在 LumaFiles（prime-files）里加一套“程序启动时自动执行一串预设动作”的原生能力，参考 Total Commander 的 Autorun 插件（`autorun.cfg`）的思路，但不依赖它、不绑定它。配置跟 LumaFiles 走：同一套配置目录（含便携模式 `userdata/`）、同一套热重载机制，在同一个设置页里编辑。
> 依据：[`docs/config.md`](./config.md)（`config.toml` 分拆文件机制、便携模式）、[`docs/LumaFiles-快速启动工具方案.md`](./LumaFiles-快速启动工具方案.md)（`quicklaunch.toml` 的写入/校验/变量展开约定）、[`crates/nohrs-core/src/config`](../crates/nohrs-core/src/config)、[ADR 0010](./adr/0010-tc-plugin-kinds-and-native-bridge.md)（TC 插件兼容路线，与本方案的边界见第 6 节）。

---

## 1. 定位：和 TC 插件兼容层的关系

ADR 0010 规划的是**进程外**的 TC 原生插件兼容路线（`luma-tcbridge.exe`），其中内容插件（WDX）这一类，正是 Total Commander 的 Autorun 插件所属的类别——一种在 TC 启动时按文本配置文件执行一串动作的伪内容插件。

本方案不是那条路线的一部分，而是 **LumaFiles 自己的原生启动任务系统**：不加载任何第三方 DLL，不解析 TC 的 `autorun.cfg` 语法，只是借鉴它"启动时按列表顺序执行动作"的思路，用 LumaFiles 自己的配置风格重新实现一遍。

两者将来可以汇合：等 ADR 0010 的内容插件桥接阶段（P1）做完，真正的 TC `autorun.cfg` 可以作为一种"导入源"，转换成本方案的任务列表，复用同一个执行引擎——而不需要让执行引擎本身依赖 TC 插件加载。

---

## 2. 配置：跟随 LumaFiles

### 2.1 位置

沿用 `docs/config.md` §1 的多文件机制，新增独立文件 **`autorun.toml`**，和 `config.toml`、`quicklaunch.toml` 放在同一个有效配置目录：

- 普通安装：LumaFiles 的配置目录（`$XDG_CONFIG_HOME/nohrs/` 或 Windows 等价路径）。
- 便携模式：`userdata/autorun.toml`。
- 切换配置档（便携 ↔ 普通）时，按现有迁移规则复制缺失文件，不覆盖已有文件。

### 2.2 示例 `autorun.toml`

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id       = "set-env-example"
kind     = "set_env"
name     = "设置临时环境变量"
key      = "LUMA_STARTED_FROM"
value    = "autorun"
enabled  = true

[[task]]
id      = "warmup-delay"
kind    = "delay"
ms      = 300

[[task]]
id      = "run-sidecar"
kind    = "run"
path    = "%LumaFiles%\\tools\\warmup.exe"
args    = ""
cwd     = ""
admin   = false
hidden  = true
wait    = false
timeout_ms = 5000
continue_on_error = true

[[task]]
id      = "apply-setting"
kind    = "config_set"
path    = "ui.show_hidden"
value   = "true"

[[task]]
id        = "preload-plugin"
kind      = "load_plugin"
plugin_id = "core/git"
```

- 顺序即执行顺序；`id` 用于日志定位和设置页编辑，不可重复。
- `enabled = false` 的任务保留在文件里但跳过，方便临时禁用而不删除。
- 路径沿用现有变量展开规则：`%ENV%`、`%LumaFiles%`（程序所在目录）、`{portable}`（便携根目录）。
- 原子写入：先写临时文件，`fsync`，备份为 `.bak`，再 rename；外部编辑会触发热重载重新解析。

### 2.3 任务类型与 TC Autorun 能力的对照

| TC Autorun 插件能力 | 本方案任务类型 |
|---|---|
| 运行文件 | `kind = "run"` |
| 执行 TC 内部命令（`cm_` / `em_`） | `kind = "action"`，调用 LumaFiles 自己的 action 注册表（`nohrs` 里已有的 `actions!` 宏体系），不是编号兼容 |
| 设置环境变量 | `kind = "set_env"` |
| 命令间延时 | `kind = "delay"` |
| 写 ini 值 | `kind = "config_set"`，直接复用 `nohrs_core::config::loader` 已导出的 `set_value` / `set_value_sparse` |
| 加载库/插件 | `kind = "load_plugin"`，对接 `config.toml` 现有的 `[plugins]` 字段，做"eager 激活" |

---

## 3. 执行时机与安全边界

LumaFiles 是单实例应用：`crates/nohrs/src/main.rs` 已有逻辑——已有实例在跑时，新进程只是把路径转发给它然后退出。

**自动启动任务只能在真正创建窗口的那个进程里跑一次**，放在 `crates/nohrs/src/app.rs` 的 `NohrsApp::run()` 内、配置和日志初始化完成之后、`ExplorerWindow::open` 之前。绝不能放进 `main.rs` 顶部，否则每次「已有实例+转发路径」的调用（比如从 Explorer 右键打开文件夹）都会误触发一轮任务。

安全边界：

- 全部任务在后台线程执行（`cx.background_spawn`），不阻塞首帧，保持现有「窗口要快」的原则。
- 单个任务失败默认不影响其余任务和主程序启动（`continue_on_error` 默认 `true`），呼应 ADR 0010「第三方的问题不能拖垮主程序」的一贯取向。
- `run` 类型默认不等待子进程结束（`wait = false`），避免一个写错的任务卡住启动；需要等待时显式 `wait = true` 并给 `timeout_ms`。
- `config_set` 只允许写已知 schema 字段（复用现有 `set_value` 的校验路径），不能绕过去写任意路径或任意结构。
- 每个任务的成功/失败/耗时写日志，不静默吞错——配置是手写的，一个被默默忽略的任务就是作者以为生效、实际没生效的任务。

---

## 4. 实现结构

```
crates/nohrs-core/src/config/
└── autorun.rs              # AutorunConfig / Task / TaskKind 模型，parse + validate，仿 quick_launch.rs 风格

crates/nohrs-core/src/config/paths.rs
└── + pub fn autorun_file() -> PathBuf   # 仿 quick_launch_file()

crates/nohrs-services/src/
└── startup/
    ├── mod.rs               # StartupRunner：按顺序执行 Task 列表，汇总结果
    ├── actions.rs           # run / set_env / delay / config_set / load_plugin / action 各自的执行逻辑
    └── report.rs            # 每个任务的成功/失败/耗时记录

crates/nohrs/src/app.rs
└── NohrsApp::run() 中，config 加载完成之后、开窗口之前，插入一次
    StartupRunner::execute(...)（后台线程，不阻塞首帧）

crates/nohrs-pages/src/settings/
└── + advanced.rs            # 设置页「高级」分区:QuickMain 菜单入口 + 「自动启动任务」面板
                              #   (任务列表可视化编辑、启停开关、"打开 autorun.toml" 按钮)
```

> **界面语言**：这一分区的文字全部走 `t!` / `tf!` 翻译表，跟随主程序设置里的语言（`config.ui.language`，见 `docs/config.md`）；切换语言后随配置热重载立即生效，不额外维护自己的语言设置。QuickMain 菜单编辑器目前是独立窗口、文案为中文，尚未接入同一张翻译表。
>
> **和 QuickMain、快速启动的关系**：`set_env` 任务声明的变量同时会被 QuickMain 与快速启动读取，用来解析条目里填写的程序与变量（例如 `set_env python = …` 之后，QuickMain 里填 `python` 或 `%PYTHON%`、快速启动的 `command` 条目用 `python` 都能解析到），不要求启动任务先跑过一遍；两处共用 `nohrs_core::config::environment` 的同一份缓存，细节见 `docs/QuickMain-设计文档.md` §20。

核心模型草案：

```rust
pub struct AutorunConfig {
    pub enabled: bool,
    pub tasks: Vec<Task>,
}

pub struct Task {
    pub id: String,
    pub name: Option<String>,
    pub enabled: bool,
    pub continue_on_error: bool,
    pub kind: TaskKind,
}

pub enum TaskKind {
    Run { path: String, args: String, cwd: String, admin: bool, hidden: bool, wait: bool, timeout_ms: u64 },
    SetEnv { key: String, value: String },
    Delay { ms: u64 },
    ConfigSet { path: String, value: String },
    LoadPlugin { plugin_id: String },
    Action { id: String },   // 调用 LumaFiles 内部已注册的 action
}
```

---

## 5. 分阶段交付

| 阶段 | 内容 |
|---|---|
| M1 | `autorun.rs` 模型 + 空跑的 `StartupRunner`（先支持 `delay` / `set_env`，打通「解析配置 → 后台执行 → 写日志」整条链路） |
| M2 | `run`、`config_set` 两种任务类型，失败提示进设置页 |
| M3 | `load_plugin`、`action`（内部命令）两种类型按 schema 占位接入——能被解析、保留在文件里、随列表启停/排序/删除，但执行时明确报「暂不支持」而不是假装生效（原因见下）；设置页加「自动启动任务」可视化编辑面板，覆盖已真正实现的 `delay`/`set_env`/`run`/`config_set` 四种类型（新建任务的类型选择只提供这四种，后两种只能通过手改文件产生） |
| M4（可选，已实现） | 一个「从 TC `autorun.cfg` 导入」的转换器：按行解析，生成等价的 `autorun.toml` 任务列表；设置页任务列表区加「导入 TC 的 autorun.cfg」按钮，文件选择后在后台读取转换，合并进当前任务列表（id 冲突自动改名，不覆盖已有任务） |

验收标准：禁用/启用整套 autorun 不影响正常启动耗时；单个任务路径失效、超时或抛错时不崩溃、不卡窗口首帧，并在日志和设置页里有迹可查；配置文件被外部手改后无需重启即可按下次启动生效。

**M3 为什么 `load_plugin`/`action` 只占位，不真正实现**：`load_plugin` 依赖的 `nohrs-plugin-host` crate 目前还不存在（docs/plugin-overview.md 标注 P4；`config.toml` 里的 `[plugins]` 字段本身也只是解析但不生效的预留草案）；`action` 对应的 LumaFiles 内部命令（`nohrs_core::shortcuts::Action`、GPUI 的 `actions!` 体系）全部绑定在某个具体窗口的当前选中项上，而 autorun 任务跑在没有窗口的后台线程里，技术上拿不到"当前焦点视图"这个概念。两者都等各自的前提条件成熟后再接上真正的执行逻辑，而不是现在就伪造一个看似生效、实际没有意义的实现。

---

## 6. 与 ADR 0010（TC 插件兼容层）的边界

- 本方案**不**加载、不解析任何 TC 原生 DLL；所有任务类型都是 LumaFiles 自己的原生实现。
- 本方案**不**实现 TC 的 `autorun.cfg` 检测字符串语法（`EXT=` / `SIZE` / `[n]` / `FIND` / `FORCE` / `MULTIMEDIA` 等）；那套语法只在 ADR 0010 规划的 TC 兼容层内按需支持。
- M4 的「导入转换器」是唯一的交叉点，且只是单向的一次性迁移工具，不建立运行期依赖：导入之后两套系统互不感知。
