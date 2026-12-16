# HarnessGeek 架构

状态：描述 0.2.1 的实现。架构 2026-12-01 由项目所有者确认，之后的变更都由所有者决定，文中注明日期的是所有者的决定。
改变行为的提交在同一个提交里改本文；本文与代码不一致时先查清哪一边错了，不按本文把代码改回去。
需求见 [requirements.md](requirements.md)，智能体行为见 [agent.md](agent.md)，界面布局见 [ui.md](ui.md)。
本文是实现层面事实的唯一来源：进程、数据、帧、原文格式、命令环境、构建都只写在这里。

## 1. 总览

```
Magisk / KernelSU / APatch 模块 harnessgeek
│
├─ service.sh ──启动──▶ harnessgeek-supervisor（root，常驻，只等待唤醒）
│                          └─按需拉起──▶ harnessgeekd（root，全部状态的唯一持有者，空闲退出）
│                                     ├─ 工具：filesystem / command / visual / android /
│                                     │           automation / task_control / network / context
│                                     ├─ Agent 子系统：模型客户端、智能体循环、上下文、
│                                     │           会话存储、diff、智能体与 skill 加载
│                                     └─ framework 辅助进程（app_process，随 daemon 启停）
│                                              ▲
│                              abstract socket │ daemon 主动连接，双方按对端身份认证
│                                              ▼
└─ App com.harnessgeek（只负责显示和输入，对话消息列表由内置 WebView 页面渲染，§6.1；另承担 WebView 搜索、发通知）
```

- 智能体循环、会话、设置、密钥全部在 daemon；App 被杀不影响任何运行。
- 没有工作、App 也不在前台时只保留 supervisor（休眠）；自动化的到点和事件由 supervisor 等待，到时再拉起 daemon（§2.1）。
- 只有 root 后端：不做无障碍、Shizuku、MediaProjection 等非 root 能力来源（所有者，2026-12-04）。屏幕操作用观察里的
  节点编号或坐标（§4.4）。
- 产品边界（不开端口、与同类工具不互斥、首版不含虚拟屏等）见 requirements.md §2、§3.2；
  为不互斥，包名、模块 id、数据目录、可执行文件名、socket 名全部与 DroidBridge 不同。

## 2. 进程

| 进程 | 身份 | 生命周期 | 职责 |
|---|---|---|---|
| `harnessgeek-supervisor` | root | 常驻 | 由 `service.sh` 开机启动；等待全部唤醒源（App、到点、网络变化）、按需拉起 daemon；把 daemon 的 stderr 有界落盘 |
| `harnessgeekd` | root | 按需 | 唯一的状态持有者：工具、Agent 子系统、自动化调度、任务、设置、密钥；命令看护是它的 `guard` 子命令 |
| framework 辅助进程 | root，经 `app_process` | 按需 | 第一次需要时启动，30 秒没用就停，daemon 退出时一并停；挂掉则换代重启；读剪贴板、应用名等 |
| App `com.harnessgeek` | 普通应用 | 按需 | 显示与输入；替后台执行 WebView 搜索、发通知；不持有任何业务状态 |

### 2.1 后台生命周期（2026-12-04 重新设计，所有者要求：最小占用保活，有任务才活动）

目标：没有工作时整个后台只剩 supervisor 一个单线程进程，不持唤醒锁、不轮询，CPU 不被它唤醒；自动化到点、网络变化、
App 打开时能立刻拉起 daemon；工作做完就回到休眠。

**三种状态**

| 状态 | 进程 | 唤醒锁 | 何时进入 |
|---|---|---|---|
| 休眠 | 只有 supervisor | 无 | daemon 空闲退出后；开机后 daemon 做完开机任务 |
| 工作 | supervisor + daemon（framework 辅助进程按需） | daemon 持有 | 「工作」集合非空 |
| 待命 | supervisor + daemon | 无 | 「工作」集合为空，但 App 可见，或还在退出前的等待时间里 |

- 「工作」集合由 daemon 的一个函数算出，元素是原因名：运行中的对话轮次和标题生成；Runtime 中未结束的任务、同步执行、
  自动化执行、待执行的手动自动化；未完成的前端请求和反向请求；应用内更新（§9.1）。等待 `ask_user` 回答的轮次不算工作，状态已落盘，回答时由 App 唤醒。
- 「App 可见」由 App 在 `ON_START` / `ON_STOP` 时上报（§6），连接断开即视为不可见。App 不可见就算前端已退出。
- 状态或任一原因变化时，daemon 在 stderr 记一行：时间、状态、工作原因、App 是否可见。daemon 与 supervisor 写到 stderr 的
  每一行都以 UTC 时间（ISO 8601，毫秒）开头。

**唤醒：全部唤醒源都在 supervisor**

supervisor 单线程，用一个 epoll 等下面几类事件，不做其他事；任何唤醒源出错都只记录、不退出（它退出后没有东西能重启它）：

| 唤醒源 | 做法 | 启动原因 |
|---|---|---|
| App | 监听 abstract socket `<ModuleIdentity.socket_name>.wake`（正式版、调试版各不相同），只接受持有前端包数据目录的 uid | `wake` |
| 到点 | 一个 `CLOCK_REALTIME_ALARM` timerfd，带 `TFD_TIMER_CANCEL_ON_SET`（系统时间被修改也唤醒，交给 daemon 重新计算），`EPOLLWAKEUP` 注册 | `alarm` |
| 网络变化 | 只在 daemon 交接了 `watch=network` 时打开一个 netlink 路由 socket（`RTMGRP_LINK`、`RTMGRP_IPV4_ROUTE`、`RTMGRP_IPV6_ROUTE`），`EPOLLWAKEUP` 注册；收到消息后等 3 秒没有新消息（最多等 10 秒）再拉起一次，把一串变化合成一次 | `network` |
| 开机 | `service.sh` 启动 supervisor 后立即拉起一次 | `boot` |
| 崩溃 | daemon 非正常退出后按退避重启，重启前释放 daemon 的同名唤醒锁 | `restart` |

- 从唤醒事件起，supervisor 持有内核唤醒源（`EPOLLWAKEUP`），直到 daemon 在 stdout 写出 `ready`；daemon 写 `ready` 之前
  先算好「工作」集合并在需要时拿到自己的唤醒锁，两段之间没有空档。
- daemon 运行期间 supervisor 关闭网络 socket，由 daemon 自己监听（daemon 已有同样的 netlink 监听）；同一时刻只有一方在听。
- supervisor 不保存、不解析自动化：到点时间和是否监听网络都是 daemon 交接的提示，daemon 每次启动都从持久化状态重新计算。

**启动后做什么**
- `alarm`：Runtime 激活时把到点的自动化放进执行（成为工作）。
- `network`：Runtime 取当前默认网络，与持久化的「上次默认网络」比较；变了才触发 `network.default_changed`，没变就什么都不做。
  上次默认网络存在 Runtime 状态里（§5.3），daemon 运行中和休眠期间看到的变化都更新它。
- `boot`：按下面的 `runtime.ready` 规则触发一次。
- `wake`：等 App 连接。
- 无论哪种原因，启动时都清理到期的文件：会话截图（按设置的保留天数），命令输出文件和工具发布的截图（`tmp/`，一天）。

**回到休眠**
- 「工作」集合为空、App 不可见，并保持一段时间后，daemon 交接并退出：
  - 本实例里 App 可见过或 App 发过请求：60 秒（用户可能马上回来，免得反复冷启动）；
  - 其余（到点、网络、开机、崩溃重启拉起的）：5 秒（给自动化连锁触发留一点余地），做完就走。
  - 期间出现新工作或 App 变为可见，计时作废。
- App 可见而没有工作时一直待命，不退出，也不持锁。
- 交接：退出前向 stdout 写 `next_due_ms=<毫秒时间戳>`（自动化下次到点与文件到期中最早者，没有则省略）和 `watch=network`
  （有启用的 `network.default_changed` 自动化时），再以空闲退出码退出；退出码定义在 `common`，supervisor 与 daemon 共用。
  空闲退出不计入崩溃退避。
- 文件到期时间向后取整到整点再交接，避免为清理文件频繁唤醒。

**唤醒锁**
- daemon 只在「工作」集合非空时，通过 `/sys/power/wake_lock` 持有命名唤醒锁 `harnessgeek_<module_id>`，
  保证锁屏后流式请求、命令、任务、自动化可以继续执行。待命和休眠都不持锁；到点和网络变化由内核唤醒源负责叫醒系统。
- 工作里的等待（模型请求重试退避最多 15 分钟、无网络等待最多 10 分钟、自动化的延时步骤）照样持锁：它们都有上限，且属于用户要的工作。
- daemon 崩溃时由 supervisor 在重启前释放同名锁；应用内更新和卸载用信号停止 daemon，由 `stop.sh` 的 `stop_backend`
  在 daemon 结束后释放。
- 原因：2026-12-04 真机上 daemon 被闹钟拉起后持锁 8 小时 32 分，手机整夜没有休眠（HANDOFF 记录）；旧设计还会在启用网络触发时
  让 daemon 常驻并持锁。

**占用**
- supervisor：单线程，不用异步运行时；只有 wake socket、timerfd、daemon 的 stdout 管道、子进程信号和（按需）netlink socket 几个描述符；
  等待时不设超时，不轮询。
- daemon：主循环由事件唤醒（§5.3），不按固定间隔轮询；framework 辅助进程按需启停（§2 表）；工具进程随调用结束。
- App：不常驻后台服务；不可见时不主动唤醒 daemon，只在反向请求时由 daemon 拉起短时前台服务（§6）。

**验收（真机）**
- 休眠 10 分钟：只有 supervisor，`/proc/<pid>/status` 的 `voluntary_ctxt_switches` 不增长（没有唤醒源触发时），
  `/sys/power/wake_lock` 里没有本模块的锁；supervisor 匿名内存不超过 1MB。
- 熄屏一夜（有一个每小时的自动化）：电量历史里系统正常休眠，本模块唤醒锁累计时间约等于自动化实际执行时间。
- 闹钟拉起且没有到点的工作：daemon 在 10 秒内退出。网络切换（Wi-Fi 开关）：有网络触发的自动化时执行一次，没有时 daemon 不启动。
- App 退到后台、没有工作：60 秒后 daemon 退出；回到 App 后 1 秒内显示后台正常。

**`runtime.ready` 事件（语义变更）**
- 只在本次开机的第一个 Runtime 实例激活时触发（按上一个实例记下的开机 id 判断）；同一次开机里的按需启动、
  崩溃重启和重建都不触发。

## 3. 代码结构

| crate | 内容 | 依赖 |
|---|---|---|
| `common`（库） | 模块身份与数据根、空闲退出码、supervisor 与 daemon 的交接协议、原子写文件（写临时文件、fsync、改名、fsync 目录） | 只有 std |
| `supervisor` | §2.1 的唤醒与拉起 | `common` |
| `daemon` | `harnessgeekd`：App 链路、生命周期、工具、自动化、任务、智能体、应用内更新；命令看护是 `harnessgeekd guard` 子命令 | `common` 和第三方库 |

`tools/check-architecture.ps1` 检查本表的依赖方向。发布配置：`strip = "symbols"`、`lto = "fat"`、`codegen-units = 1`。

```
daemon/src/
  main.rs          子命令分派：默认运行；guard
  host/            装配和生命周期：启动、主循环、「工作」集合与空闲交接（§2.1）、App 链路（帧、连接、有界发送队列、
                   请求分发）、反向请求（通知、WebView 搜索、短时前台服务）、唤醒锁、应用内更新、APK 证书
  tools/           全部工具；模型、App、自动化走同一个入口（§3.1）
    schema.json    全部动作的输入 schema 与说明（数据文件）；schema.rs 按它诊断输入错误
    android  filesystem  visual  network  capture  command  tasks  automation  context  artifacts
    tz.rs          读系统 tzdata；rrule.rs  RRULE 展开（§3.3）
  platform/        系统薄封装，只被 tools 和 host 使用：framework 辅助进程、content、netlink、pcap、命令看护
  agent/           Agent 子系统（§4）
```

- 模块之间只有这一个方向：`host` → `agent`、`tools` → `platform`；`agent` → `tools`。`tools` 不知道 `agent`：自动化的智能体步骤
  通过 `Tools` 构造时传入的一个函数启动。同一能力只有一份实现。
- 依赖：HTTP 用 reqwest + rustls；YAML 用 `yaml_serde`（智能体定义和 `SKILL.md` 的头部）；HTML 转 Markdown 用 `htmd`（`fetch`）；
  文本 diff 用 `similar`。三种模型协议各自实现，不引入通用 LLM 框架。
- Rust 的排版由 `rust/rustfmt.toml` 决定，`cargo fmt --all --check` 必须通过。0.2.0 的瘦身（代码从 69,538 行减到 41,293 行）
  所有者 2026-12-13 决定到此为止；之后的改动不让行数无故增长（`python tools/count-lines.py`）。

### 3.1 工具入口与类型

- 入口：`Tools::call(&self, tool: &str, action: &str, input: Value) -> Result<Value, PublicError>`。
  - 模型的调用：`agent::tools` 先纠正常见写法（字段平铺不包 `input`、`input` 写成字符串、数字和数组写成字符串），再调用入口。
  - App 的调用：链路的 `submit` 请求收发信封（`outcome`、`protocol_version`、`request_id`、`result` 或 `error`），在 `host` 解开后调用
    同一个入口。信封只在这一处编解码。
  - 自动化步骤：直接调用同一个入口。
- 输入先用 serde 解析成各工具自己的输入类型；失败时由 `tools::schema` 按 `schema.json` 找出出错字段和原因，生成
  `INVALID_ARGUMENT`（带字段路径、原因和该动作的字段表）。
- `schema.json` 是 schema 的唯一来源：各动作的输入 schema（含对模型隐藏的 `run_as`、`as_task`、`lease_id`）和智能体自有工具
  （`skill`、`fetch`、`web_search`、`ask_user`、`session`）的 schema。发给模型的定义和 `describe` 由 `agent::tools` 从它投影（§4.4）。
- 出错：`ToolError { code, reason, peer_reason, os_error }`，转成对外 JSON 的函数只有一个。

### 3.2 基准文件

发给模型的文字和工具出错信息由两个基准文件锁定，测试逐字节比对；改动需要所有者同意，改完用 ignored 测试重写基准：

| 内容 | 基准 | 重写 |
|---|---|---|
| 发给模型的工具定义、`describe` 的返回 | `rust/fixtures/model-tools.json` | `write_model_facing` |
| 工具出错信息，含 `INVALID_ARGUMENT` 的字段路径、原因和字段表 | `rust/fixtures/invalid-arguments.json` | `write_invalid_arguments` |

- 2026-12-13 所有者取消了精简 skill、工具说明和系统提示词：省下的 token 很少（整套工具定义约 14k token，大头在字段 schema），
  而提示词里的规则是针对模型实际毛病加的，改写有退化风险。

### 3.3 时区与 RRULE

- 不用 chrono-tz 和 rrule（约 2.2MB）。时区：读 `/apex/com.android.tzdata/etc/tz/tzdata`（没有时 `/system/usr/share/zoneinfo/tzdata`），
  按 Android tzdata 的索引找到时区，解析其中的 TZif（v2 及以上用 64 位段和末尾的 POSIX TZ 规则）。只读一次、按时区缓存；
  文件读不到时报错，不退回 UTC。
- RRULE：`DTSTART` 是本地时间，落在夏令时缺口里报错；展开结果（含夏令时缺口和重叠里的时刻）与 rrule 0.14 相同。
  rrule 和 chrono-tz 留作开发依赖：测试用它们对照展开结果和时区换算。

## 4. Agent 子系统（`daemon/src/agent/`）

| 模块 | 职责 |
|---|---|
| `provider/` | 三种协议：`openai`（Chat Completions，流式 SSE、工具调用、DeepSeek 的 `reasoning_content` 回传、思考开关映射）、`anthropic`（Messages，extended thinking 含签名原样回传）、`gemini`（`streamGenerateContent`）；失败分类、模型列表 |
| `runner` | 轮次状态机（§4.3）：请求模型、执行工具、停止、插话、`ask_user` 等待、错误重试 |
| `turns` | 轮次受理、排队、停止、插话、回答、重新生成、编辑重发；受理时确定本轮运行配置（§4.2） |
| `tools` | 工具定义投影（§4.4）与调用：后台工具经 `Tools::call`，智能体自有工具在本模块实现 |
| `context`、`compact`、`prompt` | 拼装上下文（agent.md §2.1）、环境摘要、清理旧工具结果、兜底摘要与手动压缩（agent.md §6） |
| `store`、`records` | 会话元数据、原文（§4.2）、截图到期清理 |
| `sessions`、`images`、`files` | 会话的列出、删除、快照、已读位置、存储占用与清理；会话图片和附件上传；App 文件选择器的目录列表 |
| `diff` | `filesystem` 写入前读取旧内容、计算 diff 记入原文（§4.6） |
| `catalog`、`catalog_edit` | 每轮开始时扫描智能体定义和 skill 目录（不常驻监视）；App 对智能体、skill（含导入）的修改 |
| `settings` | 服务商、模型、阈值等设置，所有默认值只在这里定义；密钥只写不读（§5.2） |
| `state` | 共享状态和 App 请求的分发，每个请求只转给负责它的模块 |

### 4.1 模型与服务商

- 模型引用格式为「服务商名/模型名」，智能体定义和设置都用这个格式。
- 思考方式取值与开关的映射（「关」都不是报错，而是尽量少想）：

  | 取值 | 开 | 关 |
  |---|---|---|
  | 无 | 不可开（界面开关置灰） | 不发思考参数 |
  | `thinking.type`（DeepSeek） | `thinking: {type: enabled}` | `thinking: {type: disabled}` |
  | `reasoning_effort`（OpenAI 兼容） | `reasoning_effort: high` | `reasoning_effort: low` |
  | `adaptive`（Anthropic 当前模型） | `thinking: {type: adaptive, display: summarized}` | 不发 `thinking`，`output_config.effort: low` |
  | `budget_tokens`（Anthropic 旧模型及兼容接口） | `thinking: {type: enabled, budget_tokens: 最大输出的一半，至少 1024}` | 不发 `thinking` |
  | `thinking_level`（Gemini 3 及以后） | `thinkingConfig: {thinkingLevel: HIGH, includeThoughts: true}` | `thinkingLevel: LOW`（Gemini 3 不能关闭思考） |
  | `thinking_budget`（Gemini 2.5） | `thinkingConfig: {thinkingBudget: -1, includeThoughts: true}` | `thinkingBudget: 0` |
- 深度思考开关是每个模型的设置，存在 `providers.json` 的模型条目里；缺省值在 `agent::settings` 定义（开）；
  思考方式为「无」的模型没有这个开关。智能体定义不再带思考默认值（所有者，2026-12-04）。
- 模型可以随服务商保存为待补状态，上下文窗口或最大输出为 0 表示缺失。只有两个上限为正、且最大输出小于上下文窗口的模型
  才能用于对话。目录或列表给出不合理的上限组合时，保留上下文窗口，最大输出留待用户补填。
- 「从服务商获取」读服务商自己的模型列表；列表没给的上限、看图和思考方式，用模块自带的 `catalog/models.json` 补上
  （按完整 id 匹配，或作者之后的名字只有一条时匹配；服务商自己给的值优先）。这份资料由构建任务
  `fetch<Variant>ModelCatalog` 从 models.dev 的 `models.json`（与服务商无关的模型资料，MIT）精简生成：正式版每次构建
  都重新拉取，拉不到就构建失败；调试版沿用上次拉到的。手机上不下载资料库，也不需要手工维护映射。
- token 用量取上一次响应返回的 usage，加上新增内容的估算。
- 模型、智能体、模型的思考开关的切换都在下一轮开始时生效；等待回答的轮次还没结束，此时 daemon 拒绝切换，App 也禁用这两个入口。
- 切换到另一个服务商时，先对会话做一次全量摘要再继续，避免把一家的思考内容交给另一家
  （Anthropic 的思考块带签名，DeepSeek 带工具时要求回传之前所有轮次的思考内容）。
- 每个请求带 `User-Agent: HarnessGeek/<版本>` 和 `x-opencode-session: <会话 id>`：OpenCode Go 要求编码智能体类客户端
  用自己的 UA 并按会话发稳定 id 来路由和缓存（opencode.ai/v2/docs/console/go，2026-12-01 查阅；缺这个头时返回 400），其他服务忽略该头。
- 请求失败按类别处理（分类规则参照 opencode 的 provider-error，2026-12-02 查阅）：限流、额度用完、鉴权、内容审核、
  模型不存在、上下文超长、请求无效、服务端出错或过载、网络失败、无网络、超时、断流、无法识别的返回。
  - 可重试的类别（限流、服务端、网络、超时、断流、未知）最多重试 10 次，间隔从 2 秒翻倍、封顶 10 秒，
    随机缩短至多五分之一；超时最多 3 次；`Retry-After`（秒、毫秒或 HTTP 日期）更长时以它为准，最多 15 分钟；
    响应头 `x-should-retry` 可以推翻默认判断。
  - 无网络（域名解析失败、无路由）另计预算：间隔从 2 秒翻倍、封顶 30 秒，累计等待最多 10 分钟，不占上面的次数。
  - 重试前向 App 发 `retry` 事件（第几次、等待毫秒、类别），界面在运行条显示倒计时；被重试那次的流式内容丢弃。
  - 上下文超长：先做一次兜底摘要再重试一次，仍超长则以错误结束。
  - 回复因输出上限截断且没有工具调用：追加一条来源为续写的 `user` 记录，让模型接着写，每轮最多 3 次。
  - 摘要请求只在服务方确定没有执行时（429、503/529、未连上）重试，最多 3 次。因输出上限被截断的摘要算失败，不替换历史；
    分段摘要时，单独一段超过分段上限的内容按字符边界切开。
  - 仍失败则本轮以错误结束，`turn_end` 带类别，界面用自己的话说明原因，可展开原始错误，并提供「重试」。
- 协议要点（2026-11-29 查阅官方文档）：
  - DeepSeek：模型 `deepseek-flash`（支持看图）、`deepseek-v4-pro`（不支持看图），窗口 1M；思考模式默认开启，
    OpenAI 格式下用 `thinking: {type: enabled/disabled}`，`reasoning_effort` 取 low/high/max；
    带工具的请求必须回传之前所有轮次的 `reasoning_content`，否则返回 400；提示词缓存按前缀命中，
    命中价格约为未命中的 2%。来源：api-docs.deepseek.com 的 thinking_mode、tool_calls、kv_cache、vision、pricing。
  - Anthropic：每次请求必须带 `max_tokens`；工具的 `input_schema` 顶层不能是 `oneOf`；上下文编辑和服务端压缩
    为测试版功能，HarnessGeek 不依赖，自行清理和摘要。来源：platform.claude.com 的 context-editing、compaction。
  - Anthropic 思考（2026-12-01 核对 Claude API 参考，缓存于 2026-11-03）：Claude 4.7 及之后的模型（含 5 系列）
    拒绝 `budget_tokens`（返回 400），只用 `thinking: {type: adaptive}`，深度由 `output_config.effort` 控制；
    Opus 5.5、Sonnet 5.5 不能关闭思考，`{type: disabled}` 返回 400；思考文本默认不返回，需 `display: summarized`；
    思考块（含签名）在同一模型上原样回传。提示词缓存在 system 末块和最后一条消息末块上加 `cache_control: {type: ephemeral}`。
  - Gemini（2026-12-02 查阅 ai.google.dev 的 generate-content、thinking、models）：`POST {地址}/models/{模型}:streamGenerateContent?alt=sse`，
    密钥放 `x-goog-api-key`；工具用 `functionDeclarations` 的 `parametersJsonSchema`；思考签名 `thoughtSignature` 可能出现在
    任何 part 上，原样放回同一个 part 回传（带签名的思考块存在思考块里，正文和函数调用上的签名存为 `signature` 思考块，
    记下所属调用 id 或该正文 part 在正文中的结束位置，回传时正文按签名逐段还原成各自的 part）；Gemini 没给 id 的函数调用由本地生成 id，回传时不带。未用真实密钥验证过。

### 4.2 会话原文

`transcript.jsonl` 只追加、不改写，每行一条记录，带递增序号、时间和产生它的服务商与模型。

| 记录 | 内容 |
|---|---|
| `user` | 用户消息、附件引用、来源（用户、插话、提问回答、自动化、`session.create`、输出截断后的续写；本轮的运行来源由开启本轮的记录给出）；开启一轮的记录另带本轮运行配置（智能体、服务商/模型、思考开关），受理时写入 |
| `assistant` | 文本、思考内容；各服务商的原样字段（`reasoning_content`、thinking 和签名）；完成标记 |
| `tool_call` | 工具名、参数、调用 id |
| `tool_result` | 结果、截图引用、是否出错；中断补齐时为「已取消」 |
| `diff` | 文件路径、diff 或「未生成 diff」的原因 |
| `summary` | 摘要内容和它替换的记录序号范围 |
| `rewind` | 回退到某个序号：编辑重发、重新生成都用追加回退记录实现，之后的记录作废但不删除 |
| `turn_end` | 本轮结束状态：完成、停止、出错、中断；模型请求出错时带失败类别 |

- 记录类型定义在 `agent::records`（App 通过帧读取同样的记录）。
- 一轮的执行（包括等待回答后继续）一律按开启它的记录里的运行配置；没有这个字段的旧记录按会话元数据（2026-12-04）。
- 加载时丢弃不完整的末行。
- 进程中断导致某个 `tool_call` 没有结果时，加载时补一条「已取消」的 `tool_result`，保证发给模型的请求合法。
  `ask_user` 的调用除外：没有回答的 `ask_user` 表示会话处于 `等待回答`（daemon 空闲退出后也靠它恢复）。
- `ask_user` 的回答是 `user` 记录（来源为提问回答，带所回答的调用 id）；发给模型时投影为该调用的工具结果，
  因为两家协议都要求工具调用之后紧跟它的结果。
- 流式输出中途失败且不再重试时，已收到的片段以未完成标记落盘、界面可见，但不发给模型；会重试的那次不落盘。
- 「重试」从最后一个完成的记录继续，不重放已经执行过的工具调用。
- 重新生成作废产生该回复的一轮，从开启它的消息重跑；换了模型时连开启它的消息一起作废并以新配置重发，
  之后的回答和重试都用新模型。编辑重发只接受用户自己发的、开启一轮的消息。

### 4.3 轮次状态

`空闲 → 请求模型 → 执行工具 → 请求模型 … → 结束`，另有 `等待回答`（`ask_user`）。

- 停止：取消进行中的模型请求；已交给 Runtime 的调用等它返回、按实际结果记录，正在运行的命令任务发取消；
  尚未执行的调用补「已取消」结果，写 `turn_end`。
- 插话：在当前工具调用结束、下一次请求模型之前，作为 `user`（插话）记录加入。轮次停止（包括还在排队时被停止）、
  或因轮次之外的故障结束时，还没被取走的插话照样写成插话记录，不开始新的一轮，随下一条消息交给模型（所有者，2026-12-14）；
  轮次正常结束时它们开启下一轮。
- 同时运行的会话最多 4 个，超出时新的运行排队。
- 运行来源：用户、自动化的「智能体」步骤、`session.create`。只有自动化来源不能使用 `ask_user`。
- `session.create` 只能由用户或自动化来源的运行调用，由它启动的运行不能再调用，防止递归。

### 4.4 工具定义投影

`schema.json` 是唯一来源（§3.1），`agent::tools` 按固定规则投影成模型可用的定义：

- 顶层改为 `{type: object, properties: {action: {enum}, input: {anyOf: [...]}}}`，满足 Anthropic 的限制。
  只有一个动作的工具（`command`、`ask_user`、`skill`、`fetch`、`web_search`）直接以该动作的输入作为参数，不套这一层
  （所有者，2026-12-07：会话里约 15% 的 command 调用把字段放错层）。两种写法都能解析；页面按两种读取摘要。
- `automation` 和 `network` 的输入很大又少用（自动化的步骤树约 1.9 万字符、网络约 0.8 万），每次请求只给动作名和一个
  `describe` 动作；模型用 `describe`（可带 `{"action": 名字}`）取回与校验一致的输入 schema 再调用（所有者，2026-12-07）。
  调错时出错信息照旧附上该动作的输入形状。
- 去掉模型不该看到的字段：`run_as`（固定为 root）、`lease_id`、`as_task`、`timeout_ms` 的非 root 上限说明。
- 工具说明（description、出错提示）是与投影后的输入一致的英文。
- 截图结果：Anthropic 放在 `tool_result` 的内容里；OpenAI 的 `tool` 消息不能带图，另附一条 user 消息放截图。

**命令**
- 智能体的命令一律以任务方式启动；前台等待阈值（设置项，默认 120 秒）内结束则直接返回结果，
  否则返回任务编号，命令继续运行。
- 硬截止是 `timeout_ms`；智能体调用时默认取 root 上限 1 小时，自动化的命令步骤和 App 的调用默认 30 秒。
- 运行中的输出由 Runtime 以有界尾部输出返回；智能体用 `task_control.get` 查看，App 定期刷新展开的后台命令结果。
- 每个流边读边写到数据根 `tmp/outputs/<id>.stdout`（或 `.stderr`）的临时文件，每个流最多 64MiB，超出的部分不写，
  结果的 `stdout_truncated` / `stderr_truncated` 标出（所有者，2026-12-14）。内存里只留开头和最近的各 64KiB。
  能内联放下的输出不留文件；放不下或不是 UTF-8 时，结果给出真正的开头和结尾（各占内联上限的一半）和文件路径
  （`stdout_path` / `stderr_path`）。文件一天后清理（§2.1）。没有 `max_output_bytes` 参数；0.2.0 保存的自动化里的这个字段在读入时去掉。
- `filesystem.read` 一律返回正文：UTF-8 读取按字符边界截断，结果带 `next_offset`（读完时省略）；base64 读取按字节。
  文本不再发布为 artifact，artifact 只存截图等图片（`image_ref`）。原因：读到的片段放不下时返回新引用、再读又是新引用，
  智能体永远拿不到正文（2026-12-04 真机）。
- 屏幕：`visual.observe` 读控件树（uiautomator 层级）。模型看到的是每个它能指名或操作的节点一行（所有者，2026-12-07；
  逐行，2026-12-14）：编号、去掉包名的类名、带引号的文字和描述、去掉本应用前缀的 id、`[左,上,右,下]` 的 bounds、为真的标志
  （不可用时写 `disabled`）；没有文字、id、动作的布局容器和不在显示区内的节点略去并计数（列表把滚出去的项留在边缘的空框里）。
  不要求截图时，带文字或描述、且在显示区内的节点少于 3 个才附截图；`include_image` 为真或假时照办。
- 点按、长按用观察里的节点编号（取它可见 bounds 的中心，同样按坐标检查）或坐标；滑动用坐标。一个回复里的屏幕操作按顺序执行，
  其中一个失败时，同一回复里其后的屏幕操作不再执行。点按、长按、滑动都带观察编号，执行前核对：显示没变；带节点的观察要求前台应用
  没变、点下去的位置上还是同一个节点（滑动不核对节点），不带节点的观察要求整个界面没变；不符时返回 `STALE_REFERENCE`。
  输入文字和按键带了观察编号时核对前台应用没变。
- 返回对话界面：`visual.return_to_chat` 无参数；先检查前台是否为当前构建的 `frontend_package`（`com.harnessgeek` 或 `com.harnessgeek.debug`），不是时经 framework 辅助进程拉起它，用于在非自动化对话里完成视觉操作后回到前端。
- 自动化的元素查找步骤按文字、id 匹配节点，点它可见 bounds 的中心，输入文字时带上这次观察；`wait_ms` 是硬上限，到点返回 `NOT_FOUND`。
  读控件树在另一个线程上进行，执行每 100 毫秒检查一次取消和截止时间，每次操作前也检查。
- 命令的 PATH 由 daemon 显式设置为系统路径（`/system/bin`、`/system/xbin`、`/vendor/bin`、`/product/bin`、
  `/system_ext/bin`、`/odm/bin`），不继承 root 管理器的环境；模块不带命令行工具（§8）。

### 4.5 屏幕队列

- 屏幕只有一个持有者，归 `tools::visual`：一个先进先出的等待队列（`tokio::sync::Mutex<()>`，按请求顺序交出锁），
  持有凭证是 `OwnedMutexGuard` 加一个 UUID；凭证释放即放开，没有超时和续期。没有对外的租用动作。
- 智能体一轮在第一次屏幕操作前排队取得凭证，本轮结束或进入「等待回答」时释放；轮次被停止时排队随之取消。
- 自动化执行在第一次屏幕步骤前排队取得凭证，执行结束释放；执行被取消时排队随之取消。屏幕被占用时等待，不失败。
- `visual.interact` 只放行当前持有者：带了不匹配的 `lease_id` 返回 `PERMISSION_DENIED`，带了已释放或不存在的返回 `STALE_REFERENCE`，
  不带且没人持有时照常执行（App 直接调用的情形）。

自动化的 `agent` 步骤由 Runtime 经 daemon 调用 Agent，携带 `agent` 和 `prompt`。该步骤在会话受理后继续执行。

### 4.6 diff

- 只对 `filesystem` 的写入和编辑生成：写入前读取旧内容。
- 文本文件且不超过 1MB 时生成 diff；二进制、超限或以 base64 写入时记「未生成 diff」及原因。
- 移动、删除、复制记录为文件操作，不生成 diff。
- 完整 diff 只存在原文里；推送给 App 的事件只带增删行数，App 打开 diff 页时再按记录序号读取。

### 4.7 新增工具的约定

- 工具列表只由智能体定义决定，不随运行来源变化（变化会让提示词缓存失效）：自动化来源调用 `ask_user`、
  `session.create` 启动的运行再调用 `session.create`，都在调用时返回错误。
- `ask_user`：轮次进入 `等待回答`；按 requirements.md §3.4 发通知；回答以 `user` 记录加入（§4.2）。
- `session`：`read` 返回指定会话的摘要或最近 50 条记录（最多 64KB），可读本会话被清理的结果；
  对本会话调用 `compact` 在本轮结束后执行；对本会话调用 `stop` 被拒绝（直接结束本轮即可）。
- `web_search`：搜索 skill 在 `SKILL.md` 头部声明 `web_search: <脚本相对路径>`。由 Runtime 的命令通道在 skill 目录运行 shell 脚本，把查询作为一个参数。
  脚本向标准输出写 JSON 数组（`title`、`url`、`snippet`）。启用了多个时按 skill 查找优先级选择，同一级按名称顺序选择。
  选中的脚本失败时把原因交回本轮。没有可用搜索 skill 时走 App 的 WebView 搜索（§6）。

## 5. 数据与文件

### 5.1 模块目录 `/data/adb/modules/harnessgeek/`（随模块更新整体替换）

```
bin/          harnessgeekd  harnessgeek-supervisor
skills/       内置 skill（清单见 agent.md §3.4）
catalog/      models.json：构建模块时从 models.dev 生成的模型资料（id、上下文、输出上限、看图、思考）
agents/       内置智能体 geek.md
framework/    harnessgeek-framework-api33…37.jar
run/          运行时创建：framework 辅助进程的 socket
frontend.apk  frontend.package  frontend.sh  root-provider
module.prop  service.sh  customize.sh  uninstall.sh  stop.sh  update.sh（§9.1）
THIRD_PARTY_NOTICES.txt   第三方组件清单
THIRD_PARTY_LICENSES.txt  模块里每个第三方组件的许可证全文，构建时由 `tools/collect-licenses.py` 收集
```

- `customize.sh` 为 `bin/` 设置 0755，其余 0644。

### 5.2 数据根 `/data/adb/harnessgeek/<模块 id>/`（权限 0700，模块更新保留，卸载删除）

路径只由 `common` 的数据根函数给出；`uninstall.sh` 是唯一的 shell 侧拼接，删除时按模块 id 计算同一路径。

```
tasks.json                任务（`tools::tasks`）
automations.json          自动化定义、执行记录、上次默认网络、开机 id（`tools::automation`）
tmp/outputs/              命令长输出（§4.4）和抓包文件，一天后删除
tmp/artifacts/            工具发布的截图等图片（`image_ref`），一天后删除，最多 1024 个、512MB
tmp/                      其余为工具的临时文件，用完即删
config/settings.json      默认模型、摘要模型、上下文阈值、命令前台等待阈值、截图保留天数、停用的 skill、通知开关
config/providers.json     服务商：协议、名称、地址、密钥、模型列表（含每个模型的思考开关）（0600）
agents/<名字>.md          用户智能体；与内置同名时覆盖内置，删除覆盖文件即恢复内置
skills/<名字>/SKILL.md    用户 skill
sessions/<会话 id>/
    meta.json             标题、标题来源（旧文件按默认标题读取）、智能体、模型、状态、来源、时间、已读位置（旧文件按全部已读）
    transcript.jsonl      原文（§4.2）
    summary.json          会话列表用的摘要（状态、最后时间、来源），由原文推出的缓存，记着读取时的原文长度；
                          长度不符即从原文重算（原文只追加），会话打开时列表直接用内存里的记录
    blobs/                截图、附件（截图到期删除，上下文中以文字占位代替）
update/                   应用内更新（§9.1）：下载的 zip、安装日志 apply.log、失败结果 result；daemon 启动时清掉上次的残留
```

- 密钥只写不读：App 只能设置或清除，读回时只得到掩码；诊断导出不含密钥。
- skill 查找优先级：智能体默认目录下的 `.agents/skills` > 数据根 `skills/` > 模块内置 `skills/`。

### 5.3 Runtime 状态（2026-12-04，所有者批准）

- `tasks.json` 和 `automations.json` 各归一个模块（两者没有共同的事务）。daemon 是唯一持有者：激活时从磁盘读一次，之后以内存为准；
  每次提交先改内存副本，经 `common` 的原子写成功后才替换内存，写入失败时内存不变、错误上报。
- 保留期：终态的任务和自动化执行记录保留 7 天，且最多 200 条（先删最旧的）；请求去重记录过期即删。清理在提交时顺带完成，不另设定时器。
- daemon 主循环由事件唤醒（前端请求、任务结束、可见性变化、到点、截图到期、退出等待计时），不按固定间隔轮询。
- Runtime 状态里记「上次默认网络」，供休眠期间的网络变化判断是否真的变了（§2.1）。
- 原因：真机上 0.1.x 的 `runtime-state.json` 已有 1.29MB、434 条任务从未清理，而 daemon 每秒整份读取解析一次。
- 0.1.x 迁移：首次启动时若有 `runtime-state.json`，自动化定义迁入 `automations.json`；写盘成功后删除 0.1.x 的状态文件、
  `artifacts/`、`diagnostics/` 和 `execution-guards/`。导入失败时保留旧文件、报错，不删。
- 「重置后台数据」：取消全部任务并等它们的进程组清理完，删除 `tasks.json`、`automations.json` 和 `tmp/`，再以空状态重新打开。
  会话、`config/`、用户智能体和 skill 不动。
- 命令看护：命令由 `harnessgeekd guard` 启动并独占一个进程组；daemon 退出时看护杀掉整组；任务记录进程组号和组长启动时间，
  daemon 启动时把未结束的任务记为 `interrupted` 并清掉仍在的同一进程组。
- `context.status` 返回 `{"version": <模块 versionCode>, "sdk_int": <int>, "host_generation": <int>}`，App 只用它判断后台是否可用。
  `context` 不提供给模型。

## 6. App 与 daemon 的链路

App 监听 abstract socket，daemon 主动连接；App 只接受 root 对端，daemon 只回应持有前端包数据目录的 uid。
daemon 未运行时，App 先连接 supervisor 的唤醒 socket（§2.1）。

**帧格式**（定义在 `host` 的链路模块）

| `kind` | 方向 | 说明 |
|---|---|---|
| `request` / `response` | App → daemon / 回应 | App 分配 id |
| `event` | daemon → App | 带 `(session_id, seq)`；会话列表、任务等全局事件用 `session_id = null` |
| `reverse_request` / `reverse_response` | daemon → App / 回应 | daemon 分配 id，与 App 的 id 空间分开 |

- App 用 `frontend.visibility` 的 `{"visible": bool}` 上报界面可见性（§2.1），每次重连重报。断开时 daemon 清除该连接的可见状态。
- 快照返回当前 `seq`，App 丢弃 `seq` 不大于快照的事件。
- 每个连接一个有界发送队列，满了就断开，App 重连后重新取快照；推送不会阻塞智能体循环。
- 会话快照分页；工具结果和 diff 在展开时单独读取；单帧上限 4MB。
- App 用 `session.image` 按会话、记录序号和图片序号分块读取会话图片，再绘制缩略图。截图到期或手动清理会话图片后，daemon 发送 `session_blobs_changed`，App 重新读取可见的缩略图。
- 「发送、插话、回答」只返回「已受理」，结果通过事件到达。
- 附件、导入的 skill 文件由 App 读取后分块上传（单个附件上限 20MB）；图片在 App 侧缩放到长边不超过 1568 像素。
- 存储占用（设置 → 运行）：截图、附件（含未完成的上传）、对话数据，以及只显示不清理的运行缓存（数据根 `tmp/`）。
  清理附件时，未完成的上传只删一小时没有新数据的（App 已放弃的），正在上传的不动；跳过正在运行的对话。
- 智能体编辑从后台读取原始 Markdown，保存时核对原文件是否变化并写入用户目录。App 读取 ZIP 中的条目或单个 `SKILL.md`，后台校验相对路径和定义后将暂存目录发布为一个用户 skill。同名用户 skill 导入冲突由后台提示。

| 方向 | 内容 |
|---|---|
| 请求 | 可见性；会话（列表、新建、改名、删除、压缩、快照、读取记录、标记已读）；发送、插话（可带附件）、停止、回答、重新生成、编辑重发、导出；设置、服务商、智能体、skill（含导入）、自动化、任务、诊断；`context.status`（后台状态） |
| 事件 | 文本和思考增量、工具调用开始和结束、diff 摘要、轮次状态、模型请求重试、提问、任务进度和输出、会话列表变化（每个会话带状态：运行中、等待回答、出错、完成未读、空闲）、屏幕操作浮层状态（`screen_overlay`） |
| 反向请求 | WebView 搜索、发通知、屏幕操作浮层唤醒与截屏同步隐藏（`screen_overlay.update`、`screen_overlay.capture_hide`） |

- 需要反向请求而 App 未运行时，daemon 以 root 用 `am start-foreground-service` 启动 App 的短时前台服务
  （包含已被强行停止的状态），App 连上后执行；Android 要求的前台服务通知为静默、低优先级，任务结束即移除。
- App 由模块安装成功后，安装脚本调用 daemon 授予 `android.permission.POST_NOTIFICATIONS` 及 `appops` `SYSTEM_ALERT_WINDOW`（供屏幕操作浮层使用，ui.md §2.4）。通知开关存在 `config/settings.json`，关闭时 daemon 不会向 App 发通知请求。
  反向操作 `notification.session` 携带 `session_id` 和 `kind`（`question`、`completed` 或 `failed`）。App 回应 `posted`，活动界面已可见时回应 `false`。
  App 以会话 ID 更新同一条系统通知。点通知后等待后台可用，再打开对应会话。等待通知回执期间，daemon 保持运行。
- 屏幕操作浮层（ui.md §2.4）：智能体进入 `visual` 工具调用时，daemon 通过全局事件 `screen_overlay` 推送 `{active, session_id, title, step_action}`（App 未连接时经反向请求 `screen_overlay.update` 唤醒）；`visual.observe` 截屏前后通过反向请求 `screen_overlay.capture_hide`（`{hidden: bool}`）等待两帧 VSync 同步隐藏与恢复；调用 `visual.return_to_chat` 成功、轮次结束或链路断开时自动清除浮层。
- 反向操作 `web_search` 携带 `query`，App 对 Bing 的结果页取标题、链接和摘要，返回 §4.7 的同一 JSON 数组。通知和搜索共用短时前台服务，最后一个请求结束后停止服务。
- 版本：daemon 只在启动时检查自身与模块版本；App 发现与 daemon 版本不同时显示「已更新，重启后生效」。
- App 显示的后台状态：正常、启动中（已唤醒、等待 daemon 连接）、未运行（supervisor 不可达，模块未启用）、异常。
- 未配置任何服务商时，输入框不可发送，提示前往设置。
- 会话状态由 daemon 推导：运行中、等待回答、出错（最后一轮以出错结束）、完成未读（最后一轮正常结束且晚于已读位置）、空闲；
  出错和完成未读在已读位置越过最后一轮后变为空闲。App 打开会话且界面可见时，用「标记已读」上报看到的最后序号。

### 6.1 对话页 WebView（2026-12-04，所有者批准）

对话页的消息列表是 App 内置的网页，复用 DeepSeek 官方开源前端 `deepseek-ai/chat-demo`（MIT，提交 `cdf9617`）的消息渲染。

- 源码在仓库 `web/chat/`（TypeScript + React），构建见 §9。页面打包进 APK 的 assets，经 `WebViewAssetLoader` 以
  `https://appassets.androidplatform.net/chat/` 加载。页面不联网：assets 和下面的图片路径之外的请求一律拦截；
  点链接交给 App，用系统浏览器打开。
- 页面只渲染，不持有业务状态。App 是页面数据的唯一来源：把 daemon 的会话快照、记录和事件原样转给页面。
  记录到界面元素的推导（轮次分段、折叠、思考区、工具行、提问、待响应插话、运行状态行）只在页面里做，Kotlin 侧不再推导消息列表；
  ViewModel 只从快照取会话状态，供输入区和顶栏使用。
- 布局：WebView 铺满顶栏以下到屏幕底；输入区带不透明底色叠在上面。对话列表贴底排（ui.md §2），所以对话和输入区
  可以作为一个整体平移而不露空：键盘升降时，在绘制阶段按系统键盘动画的同一帧平移（照 Android `WindowInsetsAnimation`
  的做法）；输入区高出静止高度的部分，在同一次布局里先量输入区、再按它把整页上移。两者都不重新布局 WebView，
  页面在动画中不靠消息跟上；对话区按顶栏下沿裁剪。WebView 自身不随键盘改变大小。App 发给页面（`insets`）两个值：
  输入区的静止高度作列表底部留白；被推出可见区的顶部高度（键盘部分开始弹出时按目标高度发一次、收起结束后再发一次，
  加上输入区高出的部分）作顶部留白，所以留白不会少于被遮住的部分。页面按 ui.md §2 的跟随规则保持位置：
  在底部的保持在底部，其余靠浏览器的滚动锚定不动。
- 通道：`WebViewCompat.addWebMessageListener`，只接受上面的源；消息是 JSON 文本，`type` 区分。
  带 `generation` 的消息：App 每次切换会话或重新取快照时加一；页面丢弃代次不等于当前的消息，App 丢弃过期代次的页面请求。

App → 页面

| `type` | 字段 | 说明 |
|---|---|---|
| `style` | `dark`、`reduced_motion`（系统关闭了动画，页面里转圈等无限动画停住）、`colors`（App 主题的颜色表）、`locale`、`touch_slop_px`（Android 系统触摸阈值，换算成 CSS 像素）、`strings`（页面的全部文案，取自 strings.xml：`text` 原文和带 `%1$s` 的模板、`plurals` 按复数类别的各形式、`causes` 失败原因；页面不另存文案） | 页面加载完成和主题、语言变化时发送 |
| `insets` | `top_px`、`bottom_px` | 见上面的布局 |
| `session` | `generation`、`session_id`、`state`、`records`、`has_older` | 整份替换：切换会话、重连后的快照 |
| `records` | `generation`、`records` | 追加新记录；`rewind` 记录按 §4.2 让之后的记录作废 |
| `older` | `generation`、`records`、`has_older` | 更早的一页 |
| `stream` | `generation`、`event` | §6 的会话事件原样转发（文本和思考增量、工具开始结束、重试、轮次状态） |
| `tool_result` | `generation`、`seq`、`result` | 页面请求展开的工具结果 |
| `task_output` | `generation`、`task_id`、`output` | 展开的后台命令的输出，App 定期刷新 |
| `scroll_to_bottom` | `generation` | 发送、插话、回答之后，页面回到底部并恢复跟随 |
| `images_changed` | `generation` | 截图清理后，页面重新加载可见的图片 |

页面 → App

| `type` | 字段 | App 的处理（都调用 ViewModel 里该动作唯一的函数） |
|---|---|---|
| `ready` | — | 依次发 `style`、`insets`、`session` |
| `load_older` | `generation`、`before_seq` | 离顶端不到一屏时由页面发出；读取更早一页 |
| `expand_tool` | `generation`、`seq` | 读取工具结果 |
| `task` | `generation`、`task_id`、`op`（`watch`、`unwatch`、`cancel`） | 订阅或停止刷新后台命令输出；取消任务 |
| `edit` | `generation`、`seq`、`text` | 长按用户消息：进入原地编辑 |
| `regenerate` | `generation`、`seq` | 选模型后重新生成 |
| `export` | `generation`、`seq` | 导出为 Markdown |
| `answer` | `generation`、`call_id`、`option` | 回答提问 |
| `answer_other` | `generation`、`call_id` | 聚焦底部输入框回答 |
| `retry` | `generation` | 出错后重试 |
| `copy` | `text` | 写剪贴板（页面不直接用剪贴板接口） |
| `navigation_swipe` | `generation`、`direction`（`left`、`right`）、`phase`（`drag`、`release`、`cancel`）、`distance_px`（越过触摸阈值后起算的 CSS 像素，非负） | 正文上已识别的横向导航手势，交给 App 的抽屉和整页横滑；触摸起点落在可横向滚动的元素（宽表、代码块、公式）上时，若该方向仍有剩余可滚动空间则由页面自己滚动，已滚至边缘时透传给宿主（所有者，2026-12-16） |
| `open_link` | `url` | 系统浏览器打开 |
| `open_diff` | `generation`、`seq` | 打开 diff 页 |
| `open_summary` | `generation`、`seq` | 查看摘要 |

- 图片：页面用 `https://appassets.androidplatform.net/session-image/<会话 id>/<记录序号>/<图片序号>` 取缩略图，
  App 的路径处理器经 `session.image` 分块读取、缩放后返回；会话不是当前会话时返回 404。
- 页面文字中英两种，跟随 `style.locale`。公式（KaTeX）和代码高亮在页面内完成；流式时按 chat-demo 的规则节流：
  按上次渲染耗时的 2 倍、最多 2 秒合并一次更新。
- 页面出错（脚本异常、渲染进程退出）由 App 记录原因，并在列表位置显示错误行和「重新加载」；不静默。

## 7. 智能体运行流程

1. App 发送消息 → daemon 追加原文 → 拼装上下文（agent.md §2.1）。
2. 每次请求模型前检查上下文用量，需要时清理旧工具结果或做兜底摘要（agent.md §6）。
3. 调用模型流式接口；文本、思考增量即时推送给 App。
4. 模型发起工具调用 → `agent::tools` 执行（屏幕操作经 §4.5 队列）；结果追加原文、推送给 App。
5. 重复 2–4，直到模型给出最终回复，写 `turn_end`。

## 8. 命令环境（不带工具包）

所有者 2026-12-06 决定：模块不带命令行工具包。原因：系统自带的 toybox 和 Android 命令已覆盖常用操作，
root 管理器自带 busybox，网页和下载由 `fetch`、`filesystem.download` 负责；随模块发二进制要逐个维护版本、校验和许可，
得不偿失。

- 智能体能用的命令：系统 PATH 里的 toybox 和 Android 命令（`dumpsys`、`cmd`、`pm`、`am`、`settings`、`content`、
  `getprop`、`logcat` 等）；root 管理器的 busybox（Magisk `/data/adb/magisk/busybox`、KernelSU `/data/adb/ksu/bin/busybox`、
  APatch `/data/adb/ap/bin/busybox`），按完整路径调用；装了 Termux 时它的 `bin/` 里的命令（需要设置它的库路径）。
- 不确定某个命令是否存在时先用 `command -v` 确认（agent.md §4.1）。
- 内置 skill `system-tools` 写明：常见工具（ripgrep、jq、7-Zip、curl、sqlite3）各自的系统替代做法，怎样找 busybox 和 Termux 里的命令，
  以及都找不到时怎么办：说明哪一步做不了和原因，给出用户可选的办法（例如在 Termux 里安装、在电脑上完成），
  不自行下载或安装可执行文件。
- 改 APK 需要的 apktool、aapt2、zipalign、apksigner 手机系统都不带：`apk-mod` skill 先用系统命令完成能做的部分
  （找到安装包、`dumpsys package` 看清单信息、`unzip -l` 看内容），需要反编译、回编或签名时按上一条找工具，找不到就告诉用户。

## 9. 构建与发布

- Gradle：`:app`（开启 R8 和资源压缩）、`:ui-common`；`assembleStableMagiskModule` 产出不含前端的模块 zip，
  `:app:assembleSignedStableMagiskModule` 用发布签名生成可安装的正式模块。发布签名在 `%USERPROFILE%\.harnessgeek\release-keys\`
  （`harnessgeek-release.p12`、`keystore-password.txt`，所有者另有离线备份），不进仓库；证书指纹记在 `release-config.properties`
  的 `apk_signer_sha256`。
- Rust：`cargo ndk -t arm64-v8a --platform 33`，只支持 arm64-v8a；支持 Android 13–17（API 33–37）。
- 对话页 `web/chat/`（§6.1）：Node 24（`web/chat/.node-version` 固定），npm，`package-lock.json` 入库，依赖写精确版本；
  esbuild 打包，TypeScript 做类型检查，单测用 Node 自带的 `node --test`。Gradle 任务 `:app:buildChatWeb` 执行 `npm ci` 和构建脚本，
  产物放 `app/build/generated/chatWeb/` 并加入 assets；构建机没有 Node 时构建失败，不跳过。
- 对话页的依赖（所有者 2026-12-04 批准 R6 时一并批准）：react、react-dom 18.3.1；mdast-util-from-markdown 2.0.3、
  mdast-util-gfm 3.1.0、mdast-util-math 3.0.0、micromark-extension-gfm 3.0.0、micromark-extension-llm-math 3.1.0；katex 0.16.22；
  prismjs 1.30.0；clsx 2.1.1（与 chat-demo `cdf9617` 相同）；开发依赖 esbuild、typescript、对应的 `@types/*`，版本固定在 `package-lock.json`。
  不用 mermaid。App 用 `androidx.webkit`。照搬的 chat-demo 文件在文件头注明来源和 MIT，
  chat-demo 与上述依赖的许可写进 `THIRD_PARTY_NOTICES.txt`。
- 发布到公开仓库 `zephyr7030/HarnessGeek` 的 GitHub Releases；`module.prop` 的 `updateJson` 指向仓库内 `magisk/update.json`。
  `update.json` 除 root 管理器读的 `version`、`versionCode`、`zipUrl`、`changelog` 外，还有发布 zip 的 `sha256`（§9.1 校验用）；它不打进模块，否则 zip 的哈希会随它变。

### 9.1 应用内更新（2026-12-08，所有者批准）

- 只有 `module.prop` 写了 `updateJson` 的模块（正式版）检查更新；调试版没有这一项，不查。地址必须是 HTTPS；
  调试构建另外接受 `http://127.0.0.1:` 开头的地址，只为真机测试。
- 检查：App 每次连上后台时请求 `update.check`，daemon 一小时内不重复读；`force` 立即重读。读到的 `versionCode`
  比自己大才算有新版本。状态只在内存里，daemon 退出即清空，下次 App 打开时重新检查。
- 状态（`update.status` 返回，变化时推全局事件 `update_changed`）：`idle`、`checking`、`available`、`downloading`
  （附已收和总字节）、`ready`、`installing`、`failed`（附原因）；另有 `latest`（版本、更新记录地址）和 `now`。
  `checking`、`downloading`、`ready`、`installing` 计入「工作」集合（原因 `update`，§2.1）。
- 安装只在用户点「更新」后开始（`update.install`）：下载到数据根 `update/`，大小不超过 256MB，边下边算 SHA-256，
  与 `update.json` 的 `sha256` 不符即删；再核对 zip 里 `module.prop` 的 `id` 是本模块、`versionCode` 与公告一致且更大，
  `frontend.apk` 的签名证书（v3，没有则 v2 签名块里第一个签名者的第一张证书）与已安装 App 的相同。三项都过才进入 `ready`。
  对 GitHub 的信任与 root 管理器自己的模块更新相同；签名本身由 Android 安装时验证。
- `ready` 后等「工作」集合里除 `update` 和 App 请求外再无原因时安装；`now`（用户确认立即更新）不等，正在运行的对话、
  任务和自动化随后台停止而中断。
- 安装由模块里的 `update.sh` 完成，daemon 以单独的会话启动它（不随 daemon 停止），输出写 `update/apply.log`：
  1. 交给 root 管理器自己的安装命令（KernelSU `/data/adb/ksud module install`、APatch `/data/adb/apd module install`、
     Magisk `magisk --install-module`）。管理器照常把模块暂存到 `/data/adb/modules_update/<id>/`（下次开机生效）。
     调用时带环境变量 `HARNESSGEEK_UPDATE=1`，`customize.sh` 见到就不装 App：`pm install` 把标准输入输出交给系统进程，
     系统进程用不了管理器的管道，2026-12-08 KernelSU 真机上这样装会卡一分多钟后失败（`Failed transaction`）。
  2. 停止 supervisor 和 daemon，再释放 daemon 的唤醒锁（与 `uninstall.sh` 共用 `stop.sh` 的 `stop_backend`）。
  3. 用暂存目录逐项替换正在用的模块目录：新版本没有的项删除，管理器的标记（`disable`、`remove`、`update`、`skip_mount`）
     和 `run/` 保留；复制时保留 SELinux 上下文。
  4. 同步运行 `frontend.sh`，像开机时一样从模块目录装新 App，输入输出接 `/dev/null`（旧 App 随之被系统结束）。
  5. 以 `service.sh` 重新启动后台；App 原本在前台时重新打开它。
  - 中途失败写 `update/result`；已经停了后台的照样重新启动后台。新 daemon 启动时读到失败就以 `failed` 显示原因。
    在第 5 步之前断电，下次开机由 root 管理器从暂存目录完成同一次更新，App 由开机时的 `frontend.sh` 安装。
  - root 管理器会把这次安装当作「重启后生效」显示，直到下次开机；这期间后台和 App 已经是新版本。
