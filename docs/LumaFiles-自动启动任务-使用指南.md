# 启动任务（autorun）使用指南

> 面向使用者的操作说明：怎么打开、怎么写配置文件、每个字段什么意思、常用场景怎么配。
> 想了解实现原理和分阶段计划，看设计文档 [`LumaFiles-自动启动任务方案.md`](./LumaFiles-自动启动任务方案.md)。
> 涉及到的配置机制（分拆文件、便携模式、热重载）见 [`config.md`](./config.md)。

---

## 1. 它是做什么的

`autorun.toml` 是一份**启动任务清单**。LumaFiles 每次真正打开主窗口时，会在后台线程里按顺序把它里面的任务跑一遍：

- 等待一段时间（`delay`）
- 设置本次运行的环境变量（`set_env`）
- 启动一个程序（`run`）
- 改一个 LumaFiles 自己的配置项（`config_set`）

任务在后台执行，**不会拖慢窗口首帧**；单个任务写错也不会让整个程序起不来。

和它无关的：它不是 Windows 的"开机自启"。要开机自启，用快捷方式/任务计划程序放到启动项；`autorun.toml` 管的是"LumaFiles 自己打开时顺手做哪些事"。

---

## 2. 三分钟上手

### 2.1 打开功能开关

1. 打开 **设置 → 高级**。
2. 找到 **启动时执行任务**，打开开关。
   说明文字是：*打开时在后台执行 autorun.toml 中的任务列表(延迟、设置环境变量、打开程序等)。关闭时不会读取该文件。*
3. 开关关着时，程序**连文件都不读**，所以这是必须的第一步。

### 2.2 找到或生成 autorun.toml

同一页往下是 **autorun.toml 文件** 一行，右边显示文件的完整路径，下面有 **打开 autorun.toml** 按钮：

- 文件不存在时，点这个按钮会先写一份带注释范例的起始文件，再用系统默认程序打开它。
- 文件已经存在时，直接打开。

### 2.3 写一条任务，然后重启 LumaFiles

配置文件**只在程序启动时读一次**（设置页里的列表会在你打开页面时重新读取）。所以：

> 改完 `autorun.toml` → 完全退出 LumaFiles（托盘图标也要退）→ 重新打开 → 任务才会执行。

最小的可用例子：

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id   = "hello"
kind = "run"
path = '%WINDIR%\System32\notepad.exe'
```

重启后记事本会被打开。就这么简单。

> 关于路径：Windows 路径建议用**单引号**写（`'C:\Tools\x.exe'`），这样反斜杠不用写成 `\\`，也不会有转义问题；需要变量展开时照样能用引号里的 `%NAME%`。
> 另外 `path` 必须是**真实存在的文件**：直接写 `notepad.exe` 这样的裸程序名**不会**去 `PATH` 里找，而是被当成"LumaFiles 所在目录下的 notepad.exe"，通常直接失败。

---

## 3. 也可以用界面编辑，不必手写

**设置 → 高级 → 任务列表** 里可以可视化编辑，不需要背 TOML：

| 控件 | 作用 |
|---|---|
| 每行左侧的开关 | 等同于该任务的 `enabled` |
| `↑` `↓` | 调整执行顺序（顺序就是从上到下） |
| **编辑** | 打开表单改字段（占位类型 `load_plugin`/`action` 没有编辑按钮） |
| **删除** | 第一次点变成 **确认?**，第二次才真删 |
| **+ 新任务** | 新建，类型可选：延迟 / 环境变量 / 运行程序 / 设置配置项 |
| **从 TC 的 autorun.cfg 导入** | 见 §8 |

两条需要注意的：

- **界面保存会整份重写文件**，你手写的注释和空行**会丢**。想保留注释，就只手改文件，别在界面里点保存。
- 界面里只能新建上面列的四种类型；`load_plugin` / `action` 只能手写文件产生（它们本来就还不能执行，见 §6.5）。

---

## 4. 文件在哪

| 模式 | 路径 |
|---|---|
| 普通安装 | `%XDG_CONFIG_HOME%\nohrs\autorun.toml`；没设 `XDG_CONFIG_HOME` 时是 `%USERPROFILE%\.config\nohrs\autorun.toml` |
| 便携模式 | `<LumaFiles.exe 所在目录>\userdata\autorun.toml` |

不知道自己在哪个模式、文件到底在哪，最稳的办法是看设置页那一行显示的路径——它就是程序当前真正会读的路径。

切换模式：**设置 → 关于 → 存储 → 绿色配置模式**，重启生效。切换时会把另一边**缺失的**配置文件复制过来，**不覆盖**已经存在的——所以两个位置都有 `autorun.toml` 时，生效的是当前模式那一份，不会互相覆盖。

同目录下还有 `config.toml`（`[advanced] autorun_enabled` 存在这里）、`quicklaunch.toml`、`quickmain.toml`。

---

## 5. 文件结构

```toml
schema_version = 1          # 本版本只认 1；写比 1 大的数字会被整份拒绝（不执行）

[autorun]
enabled = true              # 文件自己的暂停开关，默认 true

[[task]]                    # 一个任务一张表，可以有很多张
id   = "..."                # 必填
kind = "..."                # 必填
```

### 5.1 两个开关的关系

只有**两个开关都开**，任务才会执行：

| 开关 | 位置 | 默认 | 作用 |
|---|---|---|---|
| `[advanced] autorun_enabled` | `config.toml`（设置页的「启动时执行任务」） | `false` | 关着时**根本不读** `autorun.toml` |
| `[autorun] enabled` | `autorun.toml` | `true` | 关着时读文件、但不执行里面任何任务 |

用途不同：总开关是"这个功能我要不要"，文件内开关是"这份清单先放一放，但别删"。

### 5.2 任务的通用字段

| 字段 | 必填 | 默认 | 说明 |
|---|---|---|---|
| `id` | 是 | — | 任务的唯一标识，用于日志和界面。只能是字母、数字、`_`、`-`，最长 64 个字符 |
| `name` | 否 | 用 `id` | 界面上显示的名字，随便写中文 |
| `enabled` | 否 | `true` | `false` 时保留在文件里但跳过，方便临时关掉 |
| `continue_on_error` | 否 | `true` | `false` 时：这个任务失败会**中止后面所有任务** |
| `kind` | 是 | — | 任务类型，见 §6 |

顺序就是执行顺序。`id` 重复时**后面那个会被丢掉**（前面那个保留）。

`schema_version` 写 `0` 或者干脆不写，会被当成 `1` 继续执行，同时在设置页给一条警告——不是错误，但建议写上，免得以后版本变化时不好迁移。

---

## 6. 六种任务类型

| `kind` | 作用 | 必须字段 | 可选字段 | 现状 |
|---|---|---|---|---|
| `delay` | 等待若干毫秒 | `ms` | — | 可用 |
| `set_env` | 设置环境变量 | `key`、`value` | — | 可用 |
| `run` | 启动一个程序 | `path` | `args`、`cwd`、`admin`、`hidden`、`wait`、`timeout_ms` | 可用（`hidden`/`wait` 未生效） |
| `config_set` | 改一个设置项 | `path`、`value` | — | 可用（不做键名校验） |
| `load_plugin` | 加载插件 | `plugin_id` | — | **占位：执行时报"暂不支持"** |
| `action` | 执行内部命令 | `command` | — | **占位：执行时报"暂不支持"** |

### 6.1 `delay` — 等一会儿

```toml
[[task]]
id   = "wait-for-network"
name = "等网络就绪"
kind = "delay"
ms   = 3000
```

在后台线程里真等 3 秒。等的期间界面照常响应，但**后面的任务会一起推迟**——所以别把它放在第一条去等十秒。

### 6.2 `set_env` — 设置环境变量

```toml
[[task]]
id    = "python-home"
kind  = "set_env"
key   = "PYTHON"
value = "C:\\Tools\\Python312"
```

- 只影响**本次运行**，不写系统环境变量，重启就没了。
- 之后由 LumaFiles 启动的程序会继承它。
- 展开 `%NAME%` 时，声明的值**优先于**系统里已有的同名变量。
- `value` 是**字面量**：写 `{portable}`、`%LumaFiles%` 不会变成路径，请写真实目录。
- 额外好处：**QuickMain 和快速启动也读这份声明**，所以 `%PYTHON%\python.exe` 这类路径不用等任务真的跑过就能解析（详见 [`QuickMain-设计文档.md`](./QuickMain-设计文档.md) §20）。注意任务本身、或者整个 `[autorun]` 被关掉时，这条声明也不算数。

### 6.3 `run` — 启动一个程序

```toml
[[task]]
id      = "sidecar"
name    = "后台小工具"
kind    = "run"
path    = "%LumaFiles%\\tools\\sync.exe"
args    = "--quiet --once"
cwd     = ""
admin   = false
```

| 字段 | 说明 |
|---|---|
| `path` | 必填。必须是**已经存在的文件**；`.lnk` 快捷方式也算文件，交给 Windows 自己解析。裸程序名（`notepad.exe`）不会去 `PATH` 里找，会被当作程序目录下的文件。相对路径相对 LumaFiles 所在目录 |
| `args` | 命令行参数，一整串原样传给程序（不展开变量） |
| `cwd` | 工作目录；留空 = 程序自己所在的文件夹 |
| `admin` | `true` 时向 Windows 请求提权，**会弹 UAC 确认框** |
| `hidden` | **目前接受但不生效**（会记一条警告） |
| `wait` / `timeout_ms` | **目前接受但不生效**（会记一条警告） |

行为要点：

- 启动后**不等待**程序结束，"失败"只包括"找不到文件/变量没定义/系统拒绝启动"。
- 程序已经在跑时，**会再开一个新实例**，不会切到已有的窗口。
- 走的是 Windows Shell 的"打开"动作，所以也能用它打开文档——但 `path` 必须是文件，不能是文件夹。

### 6.4 `config_set` — 改一个设置项

```toml
[[task]]
id    = "show-hidden"
name  = "启动后显示隐藏文件"
kind  = "config_set"
path  = "ui.show_hidden"
value = "true"
```

- `path` 是 `分区.键`，例如 `ui.show_hidden`、`ui.language`、`theme.mode`。
- `value` 必须是 **TOML 写法**：布尔写 `"true"`，字符串要带引号并转义，例如把语言设成中文：

```toml
[[task]]
id    = "set-language"
kind  = "config_set"
path  = "ui.language"
value = "\"zh-CN\""
```

- 写的是设置页会写的那份文件（`theme.*` 写 `appearance.toml`，`search.*`/`indexing.*` 写 `search.toml`，其余写 `config.toml`）；写完后配置热重载会读到新值。
- ⚠ **不做键名校验**。键名拼错不会报错，只是写进去一行没人读的配置。
- ⚠ **`value` 不是合法 TOML 时，整份 `config.toml` 会解析失败**，程序会退回全部默认设置（你的其他设置相当于暂时"消失"）。拿不准就先在设置页改一次，再去文件里看它写成了什么样。

### 6.5 `load_plugin` / `action` — 占位，暂时不能用

```toml
[[task]]
id        = "preload"
kind      = "load_plugin"
plugin_id = "core/git"

[[task]]
id      = "copy"
kind    = "action"
command = "cm_CopyToClipboard"
```

这两种可以写、可以保存、可以排序和启停，但**执行时明确报"暂不支持"**：

- `load_plugin`：插件宿主还没实现（`docs/ROADMAP.md` P4），没有东西可加载。
- `action`：LumaFiles 的内部命令都绑定在"某个窗口当前选中了什么"上，而 autorun 跑在没有窗口的后台线程里，拿不到这个上下文。

设计上宁可明确失败，也不做成"看起来生效、其实什么也没做"。等前提条件具备后会接上。

---

## 7. 路径里的变量

`run` 的 `path`、`cwd` 支持下面这些写法（写法与快速启动、QuickMain 一致）：

| 写法 | 展开成 |
|---|---|
| `%LumaFiles%` | LumaFiles.exe 所在的目录 |
| `{luma}` | 同上 |
| `{config}` | 当前生效的配置目录（就是放 `autorun.toml` 的地方） |
| `{portable}` | 便携模式的 `userdata` 目录；**非便携模式下用它会让任务失败** |
| `%任意环境变量%` | 同名环境变量（不分大小写）；启动任务里 `set_env` 声明过的**优先** |
| 相对路径 | 相对 LumaFiles.exe 所在目录 |

两条规则值得记住：

- **只展开一层**。变量值里再写 `%OTHER%` 不会被继续展开，避免配置把程序引到作者没写过的路径上。
- **变量没定义 = 任务失败**，不会把带 `%` 的原样字符串交给 Windows。

---

## 8. 从 Total Commander 的 autorun.cfg 导入

在 **设置 → 高级 → 任务列表** 下方点 **从 TC 的 autorun.cfg 导入**，选文件即可。转换结果会**追加**进当前列表（id 撞名会自动改成 `-2`、`-3`，不会覆盖已有任务），状态栏会告诉你导入了几个任务、有几行没转成功。

支持的写法（不分大小写，`关键字=值` 和 `关键字 值` 都行，每行一条）：

| TC 写法 | 变成 |
|---|---|
| `RunFile=<路径>[,<参数>]` | `run` |
| `Command=<cm_… / em_…>` | `action`（占位，见 §6.5） |
| `SetEnv=<变量名>,<值>` | `set_env` |
| `Delay=<毫秒>` | `delay` |
| `LoadLibrary=<路径>` / `LoadPlugin=<路径>` | `load_plugin`（占位） |
| `WriteIni=<文件>,<分区>,<键>,<值>` | **不转换**，报警告，留给你手动决定 |

`WriteIni` 故意不转换：它指向任意一个 ini 文件，而 `config_set` 只写 LumaFiles 自己的配置，硬套过去一旦同名就可能写坏不相干的设置。

小提示：`RunFile` 里的 `%COMMANDER_PATH%` 这类 TC 变量在 Windows 上通常没定义，导入后记得改成实际路径，或改成 `%LumaFiles%` / 绝对路径。

---

## 9. 完整示例集

### 示例 A：日常最小清单

```toml
schema_version = 1

[autorun]
enabled = true

# 1. 等 1.5 秒，避开开机后磁盘最忙的那一段
[[task]]
id   = "settle"
kind = "delay"
ms   = 1500

# 2. 给本次运行声明一个工具目录
[[task]]
id    = "tools"
kind  = "set_env"
key   = "MYTOOLS"
value = "D:\\Tools"

# 3. 启动同步工具，不等待它结束
[[task]]
id   = "sync"
name = "同步盘预热"
kind = "run"
path = "%MYTOOLS%\\sync.exe"
args = "--once"
```

### 示例 B：改设置（显示隐藏文件 + 语言）

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id    = "hidden-on"
kind  = "config_set"
path  = "ui.show_hidden"
value = "true"

[[task]]
id    = "language-zh"
kind  = "config_set"
path  = "ui.language"
value = "\"zh-CN\""
```

`config_set` 是**写配置文件**，写进去就一直有效，退出程序也不会自己恢复。想回到原值，要么再加两条把值写回去，要么直接在设置页改回来。

### 示例 C：临时关掉一条、以及"前一步失败就别继续"

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id      = "backup"
kind    = "run"
path    = "D:\\Backup\\backup.exe"
# 备份工具没启动成功就没必要继续往下做——把后续任务一起停掉
continue_on_error = false

[[task]]
id      = "index"
kind    = "run"
path    = "D:\\Tools\\indexer.exe"
args    = "--incremental"

[[task]]
id      = "old-thing"
kind    = "run"
path    = "C:\\Old\\legacy.exe"
# 暂时不跑，但先留着配置，想看的时候打开开关即可
enabled = false
```

注意 `continue_on_error = false` 只影响**它后面**的任务；它前面的任务已经跑完了。

### 示例 D：给 Python 声明目录，让 QuickMain / 快速启动也能用

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id    = "python"
kind  = "set_env"
key   = "PYTHON"
value = "C:\\Tools\\Python312"
```

之后在 QuickMain 的条目里填 `%PYTHON%\python.exe`，或快速启动的 `command` 条目里直接写 `python`，都能解析到——**不需要** autorun 任务先跑过一遍，因为解析时读的是同一份声明。

### 示例 E：便携版

便携模式（程序目录下存在 `userdata\` 且配置里选了便携存储）下，可以用 `{portable}` 指到自己的数据目录：

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id   = "warm-cache"
kind = "run"
path = "{portable}\\tools\\warm.exe"

# 变量只对 run 的 path / cwd 生效，这里必须写真实目录
[[task]]
id    = "log-dir"
kind  = "set_env"
key   = "LUMA_PORTABLE_DATA"
value = "D:\\Portable\\data"
```

`set_env` 的 `value` 是**字面量**，写 `{portable}` 只会把它原样当成字符串，不会展开。

### 示例 F：一条失败就停，别让后面的白跑

```toml
schema_version = 1

[autorun]
enabled = true

[[task]]
id                = "mount"
name              = "先确认工具就位"
kind              = "run"
path              = 'D:\Tools\probe.exe'
args              = "--silent"
continue_on_error = false

[[task]]
id   = "pause"
kind = "delay"
ms   = 200

[[task]]
id   = "after"
kind = "run"
path = 'D:\Tools\after.exe'
```

`mount` 起不来时，`pause` 和 `after` 都不会执行；`mount` 成功时三条依次跑。

---

## 10. 执行时机与顺序

- **什么时候跑**：只有在"真正创建主窗口"的那个进程里跑一次，位置在配置和日志初始化之后、窗口创建之前，放在后台线程里——所以窗口照常第一时间出现。
- **不会重复跑**：LumaFiles 是单实例的。已经有实例在运行时，再点一次图标只是把路径转发给已有进程，**不会**再跑一轮任务；只创建托盘/快速启动窗口的后台实例也不跑。
- **顺序**：从上到下，一条接一条。`delay` 会真的把后面全部推迟。
- **失败**：默认"这条失败，后面继续"；只有写了 `continue_on_error = false` 的那条失败才会中止后面的任务。程序本身不会因为任务失败而崩溃或退出。
- **结果去哪看**：只写日志，不弹窗、不打断你（见 §11）。

---

## 11. 排查：任务没生效怎么办

### 11.1 先看日志

自动启动任务的成功/失败/耗时**只记日志**。GUI 版的运行日志默认是**关闭**的：

1. **设置 → 关于 → 运行日志** 打开（对应 `[diagnostics] runtime_log = true`）。
2. **重启** LumaFiles 生效。
3. 日志文件位置：
   - Windows：`LumaFiles.exe` 同目录下的 `nohrs.log.<日期>`；
   - 便携版：`userdata\logs\`。
   - 也可以用 `noh log path` 查目录、`noh log show -n 100` 看最近的记录（见 [`cli.md`](./cli.md) §6）。

日志里搜 `autorun`，能看到每条任务的 `finished` / `failed` 和失败原因。

### 11.2 常见症状对照

| 症状 | 最可能的原因 |
|---|---|
| 什么都没发生 | 设置 → 高级 的总开关没开；或文件里 `[autorun] enabled = false` |
| 改完文件立刻没反应 | 正常：任务只在**启动时**读一次，重启程序才生效 |
| 设置页的任务列表是空的 | 文件不存在（点「打开 autorun.toml」会先写起始文件）；或文件读不出来，页面顶部会显示「无法读取该文件」 |
| 只有一部分任务跑了 | 看页面上方「读取文件时的警告」：写错的任务会被**丢掉**，其余照跑 |
| 整份文件都不生效 | TOML 语法错（页面显示「无法读取该文件」并给出行列位置）；或 `schema_version` 写成了大于 1 的数字 |
| `run` 失败 | 路径不存在（必须是文件，不能是文件夹，也不能只写 `notepad.exe` 这类裸程序名）、变量没定义、或 `admin = true` 时 UAC 被取消 |
| `hidden` / `wait` 没效果 | 已知限制：接受但不生效，日志里会有一条说明 |
| `action` / `load_plugin` 报"暂不支持" | 正常，占位类型（§6.5） |
| 从 TC 导入后有些行没进来 | `WriteIni` 和认不出的行只报警告、不转换（§8） |
| 界面里保存一次，注释就没了 | 界面保存是整份重写文件；想留注释就只手改 |

### 11.3 安全兜底

- 单条任务写错只会被丢弃，不会让程序起不来。
- `run` 启动失败、`config_set` 写失败都只影响那一条任务。
- 唯一要小心的是 `config_set` 的 `value`：写坏 `config.toml` 会让设置回到默认（§6.4）。

---

## 12. 限制与边界

- **不是 TC 插件兼容层**：不加载任何 Total Commander 原生 DLL，也不实现 `autorun.cfg` 的检测字符串语法（`EXT=` / `SIZE` / `[n]` / `FIND` 等）。导入是一次性迁移工具，导入后两套系统互不感知。
- **数量上限**：一个文件最多 256 条任务，`id` 最长 64 字符。
- **`hidden` / `wait` / `timeout_ms`**：目前接受但不生效。
- **`load_plugin` / `action`**：占位，执行时报"暂不支持"。
- **界面编辑的限制**：只能新建 `delay` / `set_env` / `run` / `config_set`；保存会丢掉手写注释。
- **变量展开只对 `run` 的 `path` / `cwd` 生效**：`args` 原样传递，`set_env` 的 `value` 按字面量设置。

---

## 13. 相关文档

- 设计与分阶段计划：[`LumaFiles-自动启动任务方案.md`](./LumaFiles-自动启动任务方案.md)
- 配置分层、分拆文件、便携模式、热重载：[`config.md`](./config.md)
- 启动任务声明的变量如何被 QuickMain / 快速启动复用：[`QuickMain-设计文档.md`](./QuickMain-设计文档.md) §20
- 日志与排查：[`logging.md`](./logging.md)、[`cli.md`](./cli.md) §6
- 全部文档索引：[`ROADMAP.md`](./ROADMAP.md)
