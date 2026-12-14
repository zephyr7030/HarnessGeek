# HarnessGeek 架构（定稿）

状态：**定稿，2026-12-01 由项目所有者确认**；同日按两轮交叉审查补充了实现约定（不改架构和界面布局）。
之后不再调整；确需改动时，必须由所有者明确提出。§12 记录所有者对实现取舍的决定。
需求见 [requirements.md](requirements.md)，智能体行为见 [agent.md](agent.md)，界面布局见 [ui.md](ui.md)。
本文是实现层面事实的唯一来源：进程、数据、帧、原文格式、命令环境、构建、验证项都只写在这里。

## 1. 总览

```
Magisk / KernelSU / APatch 模块 harnessgeek
│
├─ service.sh ──启动──▶ harnessgeek-supervisor（root，常驻，只等待唤醒）
│                          └─按需拉起──▶ harnessgeekd（root，全部状态的唯一持有者，空闲退出）
│                                     ├─ Runtime：filesystem / command / visual / android /
│                                     │           automation / task_control / network / context
│                                     ├─ Agent 子系统（新增）：模型客户端、智能体循环、上下文、
│                                     │           会话存储、diff、智能体与 skill 加载
│                                     └─ framework 辅助进程（app_process，随 daemon 启停）
│                                              ▲
│                              abstract socket │ daemon 主动连接，双方按对端身份认证
│                                              ▼
└─ App com.harnessgeek（只负责显示和输入，对话消息列表由内置 WebView 页面渲染，§6.1；另承担 WebView 搜索、发通知）
```

- 智能体循环、会话、设置、密钥全部在 daemon；App 被杀不影响任何运行。
- 没有工作、App 也不在前台时只保留 supervisor（休眠）；自动化的到点和事件由 supervisor 等待，到时再拉起 daemon（§2.1）。
- 只有 root 后端：不做无障碍、Shizuku、MediaProjection 等非 root 能力来源，屏幕操作只用坐标（所有者，2026-12-04）。
- 产品边界（不开端口、与同类工具不互斥、首版不含虚拟屏等）见 requirements.md §2、§3.2；
  为不互斥，包名、模块 id、数据目录、可执行文件名、socket 名全部与 DroidBridge 不同。

## 2. 进程

| 进程 | 身份 | 生命周期 | 职责 |
|---|---|---|---|
| `harnessgeek-supervisor` | root | 常驻 | 由 `service.sh` 开机启动；等待全部唤醒源（App、到点、网络变化）、按需拉起 daemon；把 daemon 的 stderr 有界落盘（沿用并扩展） |
| `harnessgeekd` | root | 按需 | 唯一的状态持有者：Runtime、Agent 子系统、自动化调度、任务、设置、密钥（沿用并扩展） |
| framework 辅助进程 | root，经 `app_process` | 按需 | 第一次需要时启动，30 秒没用就停，daemon 退出时一并停；挂掉则换代重启；读控件树、剪贴板等（沿用，启停方式 2026-12-04 改） |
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
  自动化执行、待执行的手动自动化；未完成的前端请求和反向请求。等待 `ask_user` 回答的轮次不算工作，状态已落盘，回答时由 App 唤醒。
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
- `alarm`：Runtime 激活时把到点的自动化放进执行（成为工作），顺带做截图到期清理。
- `network`：Runtime 取当前默认网络，与持久化的「上次默认网络」比较；变了才触发 `network.default_changed`，没变就什么都不做。
  上次默认网络存在 Runtime 状态里（§5.3），daemon 运行中和休眠期间看到的变化都更新它。
- `boot`：按下面的 `runtime.ready` 规则触发一次。
- `wake`：等 App 连接。
- 无论哪种原因，启动时都做一次截图到期清理。

**回到休眠**
- 「工作」集合为空、App 不可见，并保持一段时间后，daemon 交接并退出：
  - 本实例里 App 可见过或 App 发过请求：60 秒（用户可能马上回来，免得反复冷启动）；
  - 其余（到点、网络、开机、崩溃重启拉起的）：5 秒（给自动化连锁触发留一点余地），做完就走。
  - 期间出现新工作或 App 变为可见，计时作废。
- App 可见而没有工作时一直待命，不退出，也不持锁。
- 交接：退出前向 stdout 写 `next_due_ms=<毫秒时间戳>`（自动化下次到点与截图到期中较早者，没有则省略）和 `watch=network`
  （有启用的 `network.default_changed` 自动化时），再以空闲退出码退出；退出码定义在 `domain`，supervisor 与 daemon 共用。
  空闲退出不计入崩溃退避。
- 截图到期时间向后取整到整点再交接，避免为清理截图频繁唤醒。

**唤醒锁**
- daemon 只在「工作」集合非空时，通过 `/sys/power/wake_lock` 持有命名唤醒锁 `harnessgeek_<module_id>`，
  保证锁屏后流式请求、命令、任务、自动化可以继续执行。待命和休眠都不持锁；到点和网络变化由内核唤醒源负责叫醒系统。
- 工作里的等待（模型请求重试退避最多 15 分钟、无网络等待最多 10 分钟、自动化的延时步骤）照样持锁：它们都有上限，且属于用户要的工作。
- daemon 崩溃时由 supervisor 在重启前释放同名锁。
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
- App 退到后台、没有工作：60 秒后 daemon 退出；回到 App 后 1 秒内显示后台正常（冷启动耗时写进 §11）。

**`runtime.ready` 事件（语义变更）**
- 只在本次开机的第一个 Runtime 实例激活时触发（按上一个实例记下的开机 id 判断）；同一次开机里的按需启动、
  崩溃重启和重建都不触发。

## 3. Rust 工作区

0.2.0 起 crate 和模块划分以 §13 为准；本节和 §4 的模块表记录 0.1.x 的结构，其中的行为约定仍然有效。

| crate | 处理 |
|---|---|
| `contract` | 修改：删除 `filesystem.archive`、`visual.lease` 的对外动作；删除 `visual.interact` 的节点目标（`target: node`、`node_ref`、`node_unavailable_reason`）和文本结果的 `data_ref` / `stdout_ref` / `stderr_ref`（§4.4）；新增工具 `skill`、`fetch`、`web_search`、`ask_user`、`session` 的 schema；自动化新增「智能体」步骤；§6 的帧格式；`context` 保留（App 和诊断使用，不提供给模型）。所有 `INVALID_ARGUMENT` 带出错字段的路径和原因 |
| `domain` | 保留；新增数据根路径函数（由现 `daemon::ModuleIdentity::state_base` 移入，daemon 与 supervisor 共用）和空闲退出码；执行者选路只剩 root 宿主 |
| `runtime` | 保留工具实现、自动化、任务；删除 `mcp_listener`、`tunnel`、非 root 宿主（`ApkRuntime`）和非 root 能力来源（§10）；状态以内存为准（§5.3）；`mcp` 中端口协议部分删除，工具定义生成和出错提示保留给 Agent；命令新增运行中输出的读取；自动化引擎通过一个 port 调用「智能体」步骤（由 daemon 装配，避免 runtime 依赖 agent） |
| `persistence` | 保留；原子写入接口公开给 agent 使用 |
| `daemon` | 保留；去掉 MCP、通道相关的启动和设置；前端链路按 §6 扩展；空闲退出、唤醒锁、启动原因 |
| `supervisor` | 扩展：唤醒 socket、闹钟 timerfd、按需的 netlink 网络监听、启动原因、空闲退出码、到点时间和监听项的接收；数据根改用 `domain` 的函数 |
| `app_native` | 只有一个可执行文件：`exec_guard` |
| `agent`（新增） | 见 §4 |

发布配置：`strip = "symbols"`、`lto = "fat"`、`codegen-units = 1`（数据见 requirements.md §6）。

## 4. Agent 子系统（新 crate `agent`）

| 模块 | 职责 |
|---|---|
| `provider/openai` | OpenAI Chat Completions：流式 SSE、工具调用、DeepSeek 的 `reasoning_content` 回传、思考开关映射 |
| `provider/anthropic` | Anthropic Messages：流式 SSE、工具调用、extended thinking（含签名原样回传） |
| `runner` | 轮次状态机（§4.3）；一个会话一次只跑一轮，多个会话并行；停止、插话、`ask_user` 等待、错误重试 |
| `tools` | 工具定义投影（§4.4）与调用：Runtime 工具进程内调用，新增工具在本模块实现 |
| `context` | 拼装上下文（agent.md §2.1）、环境摘要、清理旧工具结果、兜底摘要与手动压缩（agent.md §6） |
| `store` | 会话元数据、原文（§4.2）、附件和截图、截图到期清理 |
| `diff` | `filesystem` 写入前读取旧内容、计算 diff 记入原文（§4.6） |
| `catalog` | 每轮开始时扫描智能体定义和 skill 目录（不常驻监视） |
| `screen` | 屏幕操作的先进先出队列（§4.5） |
| `settings` | 服务商、模型、阈值等设置，所有默认值只在这里定义；密钥只写不读（§5.2） |
| `sessions` | 打开、列出、删除会话，会话元数据（含已读位置） |
| `turns` | 轮次受理、排队、停止、插话、回答；受理时确定本轮运行配置（§4.2） |
| `requests` | App 请求的分发，每个请求只转给负责它的模块；不含业务逻辑 |

- 2026-12-04（所有者批准）：原 `host.rs` 按上表拆成 `sessions`、`turns`、`requests` 等模块，文件列表、会话图片各成一个模块；只搬家，不改行为。

- 三种协议（OpenAI Chat Completions、Anthropic Messages、Gemini `streamGenerateContent`）各自实现，不引入通用 LLM 框架；HTTP 复用已有的 reqwest + rustls。
- 新增依赖（开工时选定具体 crate、核实许可后固定版本）：HTML 转 Markdown（`fetch`）、YAML 解析（智能体定义和
  `SKILL.md` 的头部）、文本 diff。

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
  用自己的 UA 并按会话发稳定 id 来路由和缓存（opencode.ai/v2/docs/console/go，2026-12-01 查阅），其他服务忽略该头。
- 请求失败按类别处理（分类规则参照 opencode 的 provider-error，2026-12-02 查阅）：限流、额度用完、鉴权、内容审核、
  模型不存在、上下文超长、请求无效、服务端出错或过载、网络失败、无网络、超时、断流、无法识别的返回。
  - 可重试的类别（限流、服务端、网络、超时、断流、未知）最多重试 10 次，间隔从 2 秒翻倍、封顶 10 秒，
    随机缩短至多五分之一；超时最多 3 次；`Retry-After`（秒、毫秒或 HTTP 日期）更长时以它为准，最多 15 分钟；
    响应头 `x-should-retry` 可以推翻默认判断。
  - 无网络（域名解析失败、无路由）另计预算：间隔从 2 秒翻倍、封顶 30 秒，累计等待最多 10 分钟，不占上面的次数。
  - 重试前向 App 发 `retry` 事件（第几次、等待毫秒、类别），界面在运行条显示倒计时；被重试那次的流式内容丢弃。
  - 上下文超长：先做一次兜底摘要再重试一次，仍超长则以错误结束。
  - 回复因输出上限截断且没有工具调用：追加一条来源为续写的 `user` 记录，让模型接着写，每轮最多 3 次。
  - 摘要请求只在服务方确定没有执行时（429、503/529、未连上）重试，最多 3 次。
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

- 记录类型定义在 contract（App 通过帧读取同样的记录）。
- 一轮的执行（包括等待回答后继续）一律按开启它的记录里的运行配置；没有这个字段的旧记录按会话元数据（2026-12-04）。
- 加载时丢弃不完整的末行。
- 进程中断导致某个 `tool_call` 没有结果时，加载时补一条「已取消」的 `tool_result`，保证发给模型的请求合法。
  `ask_user` 的调用除外：没有回答的 `ask_user` 表示会话处于 `等待回答`（daemon 空闲退出后也靠它恢复）。
- `ask_user` 的回答是 `user` 记录（来源为提问回答，带所回答的调用 id）；发给模型时投影为该调用的工具结果，
  因为两家协议都要求工具调用之后紧跟它的结果。
- 流式输出中途失败且不再重试时，已收到的片段以未完成标记落盘、界面可见，但不发给模型；会重试的那次不落盘。
- 「重试」从最后一个完成的记录继续，不重放已经执行过的工具调用。

### 4.3 轮次状态

`空闲 → 请求模型 → 执行工具 → 请求模型 … → 结束`，另有 `等待回答`（`ask_user`）。

- 停止：取消进行中的模型请求；已交给 Runtime 的调用等它返回、按实际结果记录，正在运行的命令任务发取消；
  尚未执行的调用补「已取消」结果，写 `turn_end`。
- 插话：在当前工具调用结束、下一次请求模型之前，作为 `user`（插话）记录加入。
- 同时运行的会话最多 4 个，超出时新的运行排队。
- 运行来源：用户、自动化的「智能体」步骤、`session.create`。只有自动化来源不能使用 `ask_user`。
- `session.create` 只能由用户或自动化来源的运行调用，由它启动的运行不能再调用，防止递归。

### 4.4 工具定义投影

contract 中的 schema 是唯一来源，`agent::tools` 按固定规则投影成模型可用的定义：

- 顶层改为 `{type: object, properties: {action: {enum}, input: {anyOf: [...]}}}`，满足 Anthropic 的限制。
  只有一个动作的工具（`command`、`ask_user`、`skill`、`fetch`、`web_search`）直接以该动作的输入作为参数，不套这一层
  （所有者，2026-12-07：会话里约 15% 的 command 调用把字段放错层）。两种写法都能解析；页面按两种读取摘要。
- `automation` 和 `network` 的输入很大又少用（自动化的步骤树约 1.9 万字符、网络约 0.8 万），每次请求只给动作名和一个
  `describe` 动作；模型用 `describe`（可带 `{"action": 名字}`）取回与校验一致的输入 schema 再调用（所有者，2026-12-07）。
  调错时出错信息照旧附上该动作的输入形状。
- 去掉模型不该看到的字段：`run_as`（固定为 root）、`lease_id`、`as_task`、`timeout_ms` 的非 root 上限说明。
- 工具说明（description、examples、出错提示）重写为与投影后的输入一致的英文，`runtime::tool_catalog` 中继承来的说明
  仍写着 archive、`run_as`、`as_task`、lease，随投影一起改。
- 截图结果：Anthropic 放在 `tool_result` 的内容里；OpenAI 的 `tool` 消息不能带图，另附一条 user 消息放截图。
- 投影后的定义在开工时用两家真实 API 验证（§11）。

**命令**
- 智能体的命令一律以任务方式启动；前台等待阈值（设置项，默认 120 秒）内结束则直接返回结果，
  否则返回任务编号，命令继续运行。
- 硬截止沿用 contract 的 `timeout_ms`；智能体调用时默认取 root 上限 1 小时。contract 的默认值 30 秒保持不变，
  自动化的命令步骤行为不变。
- 运行中的输出由 Runtime 以有界尾部输出返回；智能体用 `task_control.get` 查看，App 定期刷新展开的后台命令结果。
- 输出超过内联上限时，完整输出写到数据根 `tmp/outputs/<任务 id>.stdout`（或 `.stderr`），结果给出开头和结尾各占一半上限的内容
  和这个文件路径；文件随 Runtime 的 `tmp/` 一天内清理。不再返回 `stdout_ref` / `stderr_ref`（2026-12-04，所有者批准）。
- `filesystem.read` 一律返回正文：UTF-8 读取按字符边界截断，结果带 `next_offset`（读完时省略）；base64 读取按字节。
  文本不再发布为 artifact，artifact 只存截图等图片（`image_ref`）。原因：读到的片段放不下时返回新引用、再读又是新引用，
  智能体永远拿不到正文（2026-12-04 真机）。
- 屏幕：`visual.observe` 给出节点的文字、描述、id 和 bounds，不给节点引用；点按、长按、滑动都用坐标，三种手势的坐标参数写法一致。
  自动化的元素查找步骤在 root 宿主上用 uiautomator 层级按文字、id 匹配，`wait_ms` 是硬上限，到点返回 `NOT_FOUND`；取消在 1 秒内生效。
- 命令的 PATH 由 daemon 显式设置为系统路径（`/system/bin`、`/system/xbin`、`/vendor/bin`、`/product/bin`、
  `/system_ext/bin`、`/odm/bin`），不继承 root 管理器的环境；模块不带命令行工具（§8）。

### 4.5 屏幕队列

- 屏幕操作经一个先进先出队列：一轮内第一次屏幕操作时排队取得占用，本轮结束或进入 `等待回答` 时释放。
- 自动化的屏幕步骤进入同一队列等待，不再因屏幕被占用而失败。
- 对外的 `visual.lease` 已删除（§10），占用只在后台内部；实现见 §13.7。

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
bin/          harnessgeekd  harnessgeek-supervisor  harnessgeek-exec-guard
skills/       内置 skill（清单见 agent.md §3.4）
catalog/      models.json：构建模块时从 models.dev 生成的模型资料（id、上下文、输出上限、看图、思考）
agents/       内置智能体 geek.md
framework/    harnessgeek-framework-api33…37.jar
run/          运行时创建：framework 辅助进程的 socket（沿用）
frontend.apk  frontend.package  frontend.sh  root-provider
module.prop  service.sh  customize.sh  uninstall.sh  stop.sh  update.sh（§9.1）
THIRD_PARTY_NOTICES.txt   第三方组件清单
THIRD_PARTY_LICENSES.txt  模块里每个第三方组件的许可证全文，构建时由 `tools/collect-licenses.py` 收集
```

- `customize.sh` 为 `bin/` 设置 0755，其余 0644。

### 5.2 数据根 `/data/adb/harnessgeek/<模块 id>/`（权限 0700，模块更新保留，卸载删除）

路径只由 `domain` 的数据根函数给出；`uninstall.sh` 是唯一的 shell 侧拼接，删除时按模块 id 计算同一路径。

```
（沿用）Runtime 的状态存储：自动化、任务、执行记录、故障文件；tmp/ 归 Runtime 的任务和 visual 使用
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

- daemon 是唯一持有者：Runtime 激活时从磁盘读一次，之后以内存为准；每次提交先改内存副本，原子写入成功后才替换内存，
  写入失败时内存不变、错误上报。不再在每次读取时重新解析文件。
- 保留期：终态的任务和自动化执行记录保留 7 天，且最多 200 条（先删最旧的）；请求去重记录过期即删。清理在提交时顺带完成，不另设定时器。
- daemon 主循环由事件唤醒（前端请求、任务结束、可见性变化、到点、截图到期、退出等待计时），不按固定间隔轮询。
- Runtime 状态里记「上次默认网络」，供休眠期间的网络变化判断是否真的变了（§2.1）。
- 原因：真机上 `runtime-state.json` 已有 1.29MB、434 条任务从未清理，而 daemon 每秒整份读取解析一次。

## 6. App 与 daemon 的链路

沿用现有机制：App 监听 abstract socket，daemon 主动连接；App 只接受 root 对端，daemon 只回应持有前端包数据目录的 uid。
daemon 未运行时，App 先连接 supervisor 的唤醒 socket（§2.1）。

**帧格式**（定义在 contract）

| `kind` | 方向 | 说明 |
|---|---|---|
| `request` / `response` | App → daemon / 回应 | App 分配 id |
| `event` | daemon → App | 带 `(session_id, seq)`；会话列表、任务等全局事件用 `session_id = null` |
| `reverse_request` / `reverse_response` | daemon → App / 回应 | daemon 分配 id，与 App 的 id 空间分开 |

- App 用 `frontend.visibility` 的 `{"visible": bool}` 上报界面可见性（§2.1），每次重连重报。断开时 daemon 清除该连接的可见状态。
- 快照返回当前 `seq`，App 丢弃 `seq` 不大于快照的事件。
- 每个连接一个有界发送队列，满了就断开，App 重连后重新取快照；推送不会阻塞智能体循环。
- 会话快照分页；工具结果和 diff 在展开时单独读取；单帧上限沿用 4MB。
- App 用 `session.image` 按会话、记录序号和图片序号分块读取会话图片，再绘制缩略图。截图到期或手动清理会话图片后，daemon 发送 `session_blobs_changed`，App 重新读取可见的缩略图。
- 「发送、插话、回答」只返回「已受理」，结果通过事件到达。
- 附件、导入的 skill 文件由 App 读取后分块上传（单个附件上限 20MB）；图片在 App 侧缩放到长边不超过 1568 像素。
- 智能体编辑从后台读取原始 Markdown，保存时核对原文件是否变化并写入用户目录。App 读取 ZIP 中的条目或单个 `SKILL.md`，后台校验相对路径和定义后将暂存目录发布为一个用户 skill。同名用户 skill 导入冲突由后台提示。

| 方向 | 内容 |
|---|---|
| 请求 | 可见性；会话（列表、新建、改名、删除、压缩、快照、读取记录、标记已读）；发送、插话（可带附件）、停止、回答、重新生成、编辑重发、导出；设置、服务商、智能体、skill（含导入）、自动化、任务、诊断；`context.status`（后台状态） |
| 事件 | 文本和思考增量、工具调用开始和结束、diff 摘要、轮次状态、模型请求重试、提问、任务进度和输出、会话列表变化（每个会话带状态：运行中、等待回答、出错、完成未读、空闲） |
| 反向请求 | WebView 搜索、发通知 |

- 需要反向请求而 App 未运行时，daemon 以 root 用 `am start-foreground-service` 启动 App 的短时前台服务
  （包含已被强行停止的状态），App 连上后执行；Android 要求的前台服务通知为静默、低优先级，任务结束即移除。
- App 由模块安装成功后，安装脚本调用 daemon 授予 `android.permission.POST_NOTIFICATIONS`。通知开关存在 `config/settings.json`，关闭时 daemon 不会向 App 发通知请求。
  反向操作 `notification.session` 携带 `session_id` 和 `kind`（`question`、`completed` 或 `failed`）。App 回应 `posted`，活动界面已可见时回应 `false`。
  App 以会话 ID 更新同一条系统通知。点通知后等待后台可用，再打开对应会话。等待通知回执期间，daemon 保持运行。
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
| `navigation_swipe` | `generation`、`direction`（`left`、`right`）、`phase`（`drag`、`release`、`cancel`）、`distance_px`（越过触摸阈值后起算的 CSS 像素，非负） | 正文上已识别的横向导航手势，交给 App 的抽屉和整页横滑；触摸起点落在可横向滚动的元素（宽表、代码块、公式）上时由页面自己滚动，不发出 |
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

所有者 2026-12-06 决定：模块不带命令行工具包（D19）。原因：系统自带的 toybox 和 Android 命令已覆盖常用操作，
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
  `:app:assembleSignedStableMagiskModule` 使用 §12 D6 的签名和证书指纹生成可安装的正式模块。
- Rust：`cargo ndk -t arm64-v8a --platform 33`，只支持 arm64-v8a；支持 Android 13–17（API 33–37）。
- 对话页 `web/chat/`（§6.1）：Node 24（`web/chat/.node-version` 固定），npm，`package-lock.json` 入库，依赖写精确版本；
  esbuild 打包，TypeScript 做类型检查，单测用 Node 自带的 `node --test`。Gradle 任务 `:app:buildChatWeb` 执行 `npm ci` 和构建脚本，
  产物放 `app/build/generated/chatWeb/` 并加入 assets；构建机没有 Node 时构建失败，不跳过。
- 对话页的依赖（所有者 2026-12-04 批准 R6 时一并批准）：react、react-dom 18.3.1；mdast-util-from-markdown 2.0.3、
  mdast-util-gfm 3.1.0、mdast-util-math 3.0.0、micromark-extension-gfm 3.0.0、micromark-extension-llm-math 3.1.0；katex 0.16.22；
  prismjs 1.30.0；clsx 2.1.1（与 chat-demo `cdf9617` 相同）；开发依赖 esbuild、typescript、对应的 `@types/*`，开工时取稳定版并固定。
  不用 mermaid。App 新增 `androidx.webkit`，开工时取稳定版并固定。照搬的 chat-demo 文件在文件头注明来源和 MIT，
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
  2. 停止 supervisor 和 daemon（与 `uninstall.sh` 共用 `stop.sh`）。
  3. 用暂存目录逐项替换正在用的模块目录：新版本没有的项删除，管理器的标记（`disable`、`remove`、`update`、`skip_mount`）
     和 `run/` 保留；复制时保留 SELinux 上下文。
  4. 同步运行 `frontend.sh`，像开机时一样从模块目录装新 App，输入输出接 `/dev/null`（旧 App 随之被系统结束）。
  5. 以 `service.sh` 重新启动后台；App 原本在前台时重新打开它。
  - 中途失败写 `update/result`；已经停了后台的照样重新启动后台。新 daemon 启动时读到失败就以 `failed` 显示原因。
    在第 5 步之前断电，下次开机由 root 管理器从暂存目录完成同一次更新，App 由开机时的 `frontend.sh` 安装。
  - root 管理器会把这次安装当作「重启后生效」显示，直到下次开机；这期间后台和 App 已经是新版本。
- 体积数据见 requirements.md §6。

## 10. 从继承代码中删除

- MCP 端口（`mcp_listener`）、ChatGPT 通道（`tunnel`）及其设置、界面、`AGENT-SETUP.md`。
- 不 root 版代码：`app_native` 中除 `exec_guard` 以外的部分、契约里不 root 版的 Kotlin 夹具路径、架构检查脚本中只针对不 root 版的规则。
- 契约中的 `filesystem.archive`、`visual.lease` 对外动作（lease 机制保留给 §4.5 内部使用）。
- 非 root 宿主和能力来源（所有者，2026-12-04）：`RuntimeHost::ApkRuntime`，Shizuku、无障碍、MediaProjection、通知监听、
  App 原生与 App framework 提供者及其预检、能力事实和选路分支；契约里的节点引用；文本读取和命令输出的 data_ref（§4.4）。
- Compose 的消息列表和 Kotlin 侧的消息推导（`ChatModel` 的轮次、折叠、显示项），由 §6.1 的页面代替。
- 现有 root 前端的全部页面，按 ui.md 重做；`ui-common` 中可复用的组件保留。

## 11. 验证

### 11.1 已验证（2026-11-29，测试机 PJE110，Android 17，KernelSU，SELinux enforcing）

- apktool 3.0.3 经 d8 转 dex 后由 `app_process` 运行，16MB APK 反编译约 5 秒（当时使用内置框架资源）。
- apksigner 经 d8 转 dex 后校验、签名正常，重签后 v2、v3 校验通过。
- musl 静态 curl 因没有 `/etc/resolv.conf` 无法解析域名，因此改为 NDK 编译。
- 2026-12-01（电脑上）：模型客户端经 OpenCode Go 调用 `deepseek-v4.1-flash`（OpenAI 协议，
  `https://opencode.ai/inference/go/openai/v1`）：流式文本、思考、工具调用、回传思考内容后的工具结果轮次都正常，
  提示词缓存命中；`thinking.type` 与 `reasoning_effort` 两种思考方式都被接受，DeepSeek 用前者（只有它回传思考内容）。
  缺 `x-opencode-session` 时返回 400。测试见 `rust/crates/agent/tests/live_api.rs`（默认跳过，设环境变量后运行）。
- 同日：投影后的全部工具定义（§4.4）被 DeepSeek 接受，模型按 `{action, input}` 调用 `command` 且不带 `run_as`；
  整套工具定义约 14k 输入 token，由前缀缓存承担。Anthropic 一侧未能实测：OpenCode Go 账户关闭了 Claude 模型访问（403），
  待有 Anthropic 密钥时补测。
- 同日（测试机 PJE110，调试版模块）：App 链路上用开发探针（`rust/crates/daemon/examples/link_probe.rs`，以调试版 App 的
  uid 经 `run-as` 运行）驱动 daemon：配置服务商、新建会话、两轮对话都在真机完成——智能体以 root 执行 shell 命令得到
  正确结果；`visual.observe` 的截图复制进会话 `blobs/`，模型看图描述了屏幕内容；轮次结束后立即发送的下一条消息被接受。
- 同日：DeepSeek 接受旧轮次已被摘要替换、之前的助手工具调用不带 `reasoning_content` 的请求（`live_history_without_reasoning_is_accepted`）。
- 2026-12-02（测试机 PJE110，KernelSU）：按 ui.md 重做的调试版 App 作为 `untrusted_app` 监听 abstract socket，root daemon
  连接成功；在 App 里完成多轮对话：工具调用行、思考折叠、`filesystem` 写入与编辑的增删行数和 diff 页、`ask_user`
  提问卡片作答后继续、Markdown 渲染、新消息跟随到底部、首条消息作为默认标题、服务商不填密钥保存后原密钥保留。
- 同日：附件（图片缩到长边 1568、文件按路径交给智能体）、编辑后重发、重新生成（可换模型）在真机跑通。
- 同日压力测试：18 个口语化的模糊任务（电量存储、应用占用、亮度、截屏、打开设置页、最近安装、网络、网页、
  应用版本权限、CPU 温度、大文件、日志报错、后台任务、勿扰、WiFi、定时提醒、卸载、新闻），经开发探针在真机逐个
  运行，`deepseek-v4.1-flash`。发现并修复：模型常把字段平铺不包 `input`、把 `input` 写成字符串、把数字和数组写成
  字符串，Runtime 的 `INVALID_ARGUMENT` 又不说明字段，模型要试多次——后台按 schema 纠正这些写法，并在参数错误里
  附上该动作的字段、类型和必填项；命令结果去掉任务记录字段；提示词不再声称有未安装的工具包，并要求走捷径、
  验证一次即可；新增 `toolkit` skill（常见问题的单条命令）。效果：「哪个应用最占空间」从 87 秒降到 44 秒，
  「最近装了哪些应用」从 248 秒降到 46 秒，其余任务多在 10–40 秒完成。
- 压力测试中保存含 `command` 步骤的自动化一直被拒（智能体试了十余种写法后改写开机脚本绕过，耗时 21 分钟）：
  后台给命令步骤补 `run_as` 时写进了 `input`，契约的步骤字段是 `args`，已修正。
- 压力测试中未解决：shell 拿不到应用显示名，模型会为此反复尝试（需 framework 辅助进程提供）。

### 11.2 开工时验证（只决定实现细节）

按依赖顺序：

1. App（`untrusted_app`）连接 root 进程 abstract socket 是否被 SELinux 允许——Magisk、KernelSU、APatch 各测一次；
   不允许时由所有者在备选方案中决定。KernelSU 已通过（§11.1），Magisk、APatch 待测。
2. 闹钟 timerfd 加唤醒锁：休眠中自动化能否准点唤醒并执行完毕。
3. `am start-foreground-service` 启动被强行停止的 App：能否发通知、完成 WebView 搜索。
4. 投影后的工具定义 Anthropic 是否接受（DeepSeek 一侧已验证，见 §11.1）。
5. R8 开启后 App 的运行（反射、序列化的保留规则）。
6. 开机状态下安装新模块时，现有模块目录的 `module.prop` 是否被立即替换。
7. 打开 App 到 daemon 连上的耗时。

## 12. 所有者决定（2026-12-01）

| 编号 | 事项 | 决定 |
|---|---|---|
| D1 | 模型的上下文窗口和最大输出从哪来 | 服务商设置的模型表单增加「上下文窗口」「最大输出」两个数字（§4.1） |
| D2 | 改 APK 用的签名密钥 | ~~随机生成，工具包命令 `apk-keygen`~~：随工具包一起取消（D19） |
| D3 | 导入 skill 的格式 | zip 包和单个 `SKILL.md` |
| D4 | 通知 | daemon 以 root 授予通知权限；App 设置里有通知开关，默认开；只发最少的必要通知（requirements.md §3.4） |
| D5 | 自动化的屏幕步骤与对话抢屏幕 | 进入同一队列等待（§4.5） |
| D6 | 前端 APK 发布签名 | 已生成：`%USERPROFILE%\.harnessgeek\release-keys\`（`harnessgeek-release.p12`、`keystore-password.txt`），所有者另有离线备份；证书指纹记在 `release-config.properties` 的 `apk_signer_sha256` |
| D7 | 服务商接入 | 使用预设并自动获取模型，上限缺失的模型可以保存为待补状态（ui.md §4、本文 §4.1） |

2026-12-04 所有者批准的架构变更（审查依据见 HANDOFF.md）；所有者同时授权 Claude 直接决定实现上的待定项，标「代定」：

| 编号 | 事项 | 决定 |
|---|---|---|
| D8 | 能力来源 | 只做 root 后端，删除非 root 宿主和能力来源，屏幕只用坐标（§1、§10） |
| D9 | Runtime 状态 | 内存为准、写透落盘，终态记录限期清理，主循环事件驱动（§5.3） |
| D10 | 唤醒锁与生命周期 | 只在有工作时持有；全部唤醒源（App、到点、网络变化）移到 supervisor，daemon 不再为监听常驻；非 App 拉起的实例做完 5 秒就退，App 用过的 60 秒；辅助进程按需启停（§2.1，所有者要求最小占用保活后重新设计） |
| D11 | 大输出 | 去掉文本的 data_ref，命令长输出存文件给路径，读取按字符边界截断（§4.4） |
| D12 | agent 模块 | `host.rs` 按职责拆分（§4） |
| D13 | 对话页渲染 | 消息列表用 WebView 复用 chat-demo，Compose 保留其余界面（§6.1、§9） |
| D14 | 深度思考 | 每个模型一个开关，对话页不再有（§4.1、ui.md §2.2、§4） |
| D15 | 轮次配置（代定） | 开启一轮的 `user` 记录带运行配置，等待回答后继续也按它执行（§4.2） |
| D16 | 工具链（代定） | 对话页用 npm + esbuild + `node --test`，不引入 pnpm、rspack、测试框架（§9） |
| D17 | 状态灯（代定） | 红灯、绿灯在打开会话后熄灭；自动化文件夹默认收起，灯取 黄 > 红 > 蓝 > 绿（ui.md §3） |
| D18 | 输出文件（代定） | 命令长输出写 `tmp/outputs/`，随 Runtime 的 `tmp/` 一天内清理（§4.4） |
| D19 | 命令行工具包（2026-12-06） | 模块不带任何命令行工具；智能体用系统自带的命令，缺的工具按 `system-tools` skill 处理（§8） |
| D20 | 0.2.0 瘦身（2026-12-09） | 产品代码砍掉一半以上（口径与基线见 §13），功能和对模型、对 App 的行为不变；可重写内部结构、合并 crate；删未用依赖、时区改读系统库、去掉 schemars、~~精简 skill 和工具说明~~（2026-12-13 所有者取消，见 §13.8）；先瘦身，再做待办功能，最后测性能 |

## 13. 0.2.0 瘦身（2026-12-09 所有者批准；2026-12-09 晚定稿为施工架构，实现细节 Claude 代定）

本节是 0.2.0 的目标架构，与 §3、§4 的 crate 和模块划分冲突时以本节为准；§2、§4.1–§4.7、§5–§9 的行为不变。
施工步骤和完成标准在 HANDOFF.md 的任务书里，本节只写结构和约定。

### 13.1 口径与目标

- 计数：`python tools/count-lines.py [<git 版本>]`。计 git 跟踪的 `.rs`（截到第一个 `#[cfg(test)]`）、`.kt`、`.java`、`.ts`、
  `.tsx`、`.css`、`.mjs`、`.sh`、`.kts`；不计 `tools/`，不计路径中含 `tests`、`test`、`androidTest`、`examples`、`benches`
  目录的文件和 `*.test.*`。JSON 数据文件不计行，结算时单独报。
- 基线 `v0.1.1` 按该脚本为 69,538 行（早先手工统计的 69,809 口径不同，作废）；原定目标不超过 34,769 行（一半）。
- **所有者 2026-12-13 决定瘦身到此为止**：停在 41,293 行（比基线少 40.6%），不再为行数重写；13.10 的预算不再施工，
  S9（App、对话页、Java 精简）取消。之后的改动只需不让行数无故增长。
- 测试不计入，随内部结构一起改写为只测对外行为，覆盖不降。
- Rust 的排版由 `rust/rustfmt.toml` 决定（`max_width = 120`、`use_small_heuristics = "Max"`），`cargo fmt --all --check` 必须通过。
  所有者 2026-12-13 决定：排版省下的行（45,815 → 41,780）计入目标。

### 13.2 不变的东西（以 0.1.1 为准，用基准文件锁定）

| 不变项 | 基准 |
|---|---|
| 发给模型的工具定义、`describe` 的返回 | `rust/fixtures/model-tools.json`（已有） |
| 工具出错信息，含 `INVALID_ARGUMENT` 的字段路径、原因和字段表 | `rust/fixtures/invalid-arguments.json`（施工第一步从现有代码导出） |
| 工具结果 | 真机调用组 `tools/device/calls.py <组>` 与 0.1.1 daemon 的输出逐条比对（`diff.py`） |
| App 链路的帧、请求、事件、反向请求 | 现有 contract 的链路测试改写后保留；例外见 13.6 |
| 会话目录、`config/`、用户智能体和 skill 的文件格式；自动化定义和触发语义；任务状态和保留期；命令前台等待与输出文件；后台生命周期（§2.1） | 现有行为测试 |

0.2.0 不改 `model-tools.json`：精简 skill、工具说明和系统提示词已取消（13.8 第 8 步）。

### 13.3 crate

| crate | 内容 | 依赖 |
|---|---|---|
| `common`（库） | 模块身份与数据根、空闲退出码、supervisor 与 daemon 的交接协议、原子写文件（写临时文件、fsync、改名、fsync 目录） | 只有 std、libc |
| `supervisor` | 不变（§2.1） | `common` |
| `daemon` | `harnessgeekd`：App 链路、生命周期、工具、自动化、任务、智能体、应用内更新；命令看护是 `harnessgeekd guard` 子命令 | `common` 和第三方库 |

`contract`、`domain`、`runtime`、`persistence`、`agent`、`app_native` 删除，所需内容并入 `daemon`；
`harnessgeek-exec-guard` 不再打包（§5.1 的 `bin/` 只剩两个可执行文件）。`tools/check-architecture.ps1` 改为检查本表的依赖方向。

### 13.4 daemon 模块

```
daemon/src/
  main.rs          子命令分派：默认运行；guard
  host/            装配和生命周期
    mod.rs         启动：打开存储、建 Tools 和 Agent、启动调度器；主循环；「工作」集合与空闲交接（§2.1）
    link.rs        App 链路：帧编解码、连接、有界发送队列、请求分发（只转发，不含业务）
    reverse.rs     反向请求：通知、WebView 搜索、短时前台服务
    wake_lock.rs  update.rs  apk_cert.rs
  tools/           全部工具；模型、App、自动化走同一个入口
    mod.rs         Tools；call()；ToolError 与出错 JSON
    schema.rs      按 schema.json 诊断输入错误（INVALID_ARGUMENT 的路径、原因、字段表）
    schema.json    全部动作的输入 schema 与说明（数据文件）
    android.rs  filesystem.rs  visual.rs  network.rs  capture.rs  command.rs  tasks.rs
    automation.rs  context.rs  artifacts.rs
    tz.rs          读系统 tzdata
    rrule.rs       RRULE 展开
  platform/        系统薄封装，只被 tools 和 host 使用
    helper.rs      framework 辅助进程（app_process）
    content.rs  netlink.rs  pcap.rs  guard.rs
  agent/           原 agent crate，模块划分沿用 §4 的表；host.rs、requests.rs 的端口转接随之消失
```

- 模块之间只有这一个方向：`host` → `agent`、`tools` → `platform`；`agent` → `tools`。`tools` 不知道 `agent`：自动化的智能体步骤
  通过 `Tools` 构造时传入的一个函数启动（现有 `StartAgent`）。
- 同一能力只有一份实现：现在 `daemon/src/{network,visual,android,content,command}.rs` 与 `tools/` 重复的部分合并到 `tools/` 或 `platform/`。

### 13.5 工具入口与类型

- 入口：`Tools::call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolError>`。
  - 模型的调用：`agent::tools` 做现有的写法纠正（平铺字段、字符串化的 input 和数字等，§11.1）后直接调用，不再编码成请求信封。
  - App 的调用：链路的 `submit` 请求仍收发 0.1.1 的信封形状（`outcome`、`protocol_version`、`request_id`、`result` 或 `error`），
    在 `host::link` 解开信封后调用同一个入口。信封只在这一处编解码。
  - 自动化步骤：直接调用同一个入口。
- 输入：先用 serde 解析成各工具自己的输入类型（由 contract 迁来，去掉 schemars 派生）；失败时由 `tools::schema` 按 `schema.json`
  找出出错字段和原因，生成与 0.1.1 相同的 `INVALID_ARGUMENT`（现在 `contract::validate` 的算法搬过来，改读数据文件）。
- `schema.json` 是 schema 的唯一来源：内容是 0.1.1 生成的各动作输入 schema（含对模型隐藏的 `run_as`、`as_task`、`lease_id`）和
  智能体自有工具（`skill`、`fetch`、`web_search`、`ask_user`、`session`）的 schema。发给模型的定义和 `describe` 由 `agent::tools`
  从它投影（隐藏字段、按需描述的工具），结果必须与 `model-tools.json` 逐字节相同。结果 schema 不保留（没有读者）。
- 出错：`ToolError { code, reason, peer_reason, os_error }`（即现在的 `DomainError`），错误码只保留仍会产生的；
  转成 JSON 的函数只有一个（现在的 `tools::public_error`）。
- 请求去重、准入栅栏、执行者选路、能力推导、端口与假实现全部删除，没有替代。

### 13.6 状态与文件

- Runtime 状态是数据根下的两个文件，各归一个模块，内存为准、经 `common` 的原子写落盘（§5.3 的保留期不变）：
  `tasks.json`（任务，`tools::tasks`）和 `automations.json`（自动化定义、执行记录、上次默认网络、开机 id，`tools::automation`）。
  早先写的「一份 `state.json`」作废：两者没有共同的事务，分开写不会产生两处各自更新的同一事实。
- 0.1.x 迁移：首次启动时若有 `runtime-state.json`，自动化定义按现有导入逻辑迁入 `automations.json`（已实现）；导入写盘成功后删除
  `runtime-state.json`、`runtime-state.lock`、`runtime-owner.json`、`runtime-live.json`、`runtime-live.lock`、`runtime-reset-intent.json`、
  `diagnostics/` 和 0.1.x 命令看护的 `execution-guards/`。导入失败时保留旧文件、报错，不删。
- 「重置后台数据」（`reset_runtime_data`）：取消全部任务并等它们的进程组清理完，删除 `tasks.json`、`automations.json` 和 `tmp/`，
  再以空状态重新打开。会话、`config/`、用户智能体和 skill 不动。
- 删除 App 的「滞留执行」闸门和 `stranded_executions`、`clear_stranded_executions`、`fault_files` 请求（所有者 2026-12-09 同意），
  诊断导出里的 `fault_files` 一并去掉。daemon 非空闲退出只由 supervisor 在自己的日志里记一行（已实现）。
- `context.status`：App 只用它判断后台是否可用（`RuntimeSnapshot` 的字段都没有读者）。改为返回
  `{"version": <模块 versionCode>, "sdk_int": <int>, "host_generation": <int>}`，App 的 `RuntimeSnapshot` 同步缩成这三项，
  同一个提交里两端一致。`context.catalog` 没有调用方，删除。`context` 仍不提供给模型。
- 命令看护：命令由 `harnessgeekd guard` 启动并独占一个进程组；daemon 退出时看护杀掉整组；任务记录进程组号和组长启动时间，
  daemon 启动时把未结束的任务记为 `interrupted` 并清掉仍在的同一进程组（已实现）。

### 13.7 屏幕占用（§4.5 的实现）

- 屏幕只有一个持有者，归 `tools::visual`：一个先进先出的等待队列（`tokio::sync::Mutex<()>`，它按请求顺序交出锁），
  持有凭证是 `OwnedMutexGuard` 加一个 UUID；凭证释放即放开，没有超时和续期。
- 智能体一轮在第一次屏幕操作前排队取得凭证，本轮结束或进入「等待回答」时释放；轮次被停止时排队随之取消。
- 自动化执行在第一次屏幕步骤前排队取得凭证，执行结束释放；执行被取消时排队随之取消（任务的取消信号要能唤醒异步等待）。
- `visual.interact` 只放行当前持有者：带了不匹配的 `lease_id` 返回 `PERMISSION_DENIED`，带了已释放或不存在的返回 `STALE_REFERENCE`，
  不带且没人持有时照常执行（App 直接调用的情形）。
- 现在的 100ms 轮询（`try_hold`）不是先进先出，按本节替换。

### 13.8 施工顺序（每步测试全绿、可单独提交）

1. 计数脚本和 `invalid-arguments.json` 基准。
2. `context` 迁到 `tools::context`（13.6），旧 runtime 不再被构造；屏幕占用改为 13.7。
3. 智能体直接调用 `Tools::call`，去掉信封往返。
4. `schema.json` 与 `tools::schema` 代替 schemars 和 `contract::validate`；contract 的类型迁入 daemon；删除 `contract`。
5. 删除 `runtime`、`domain`、`persistence`、`app_native`；0.1.x 旧文件清理（13.6）；App 删滞留执行闸门、`fault_files`，`RuntimeSnapshot` 缩小；
   模块打包去掉 exec-guard；`check-architecture.ps1` 按 13.3 重写。
6. `agent` 并入 `daemon/src/agent/`；daemon 按 13.4 整理，合并重复实现。
7. `tz.rs` + `rrule.rs` 代替 chrono-tz 和 rrule（13.9）。
8. ~~精简 skill、工具说明和系统提示词~~：所有者 2026-12-13 取消。省下的 token 很少（整套工具定义约 14k token，大头在字段 schema），而提示词里的规则是 §11.1 压力测试后针对模型实际毛病加的，改写有退化风险。skill、工具说明、系统提示词保持 0.1.1 的文字。
9. App、`ui-common`、对话页、framework 辅助进程（Java）精简到 13.10 的预算。
10. 结算：行数、体积、真机全量回归、§2.1 的生命周期验收。

### 13.9 时区与 RRULE

- chrono-tz 约 1.2MB，rrule 连同它带进的 regex 约 1.0MB（用同版本最小程序对比测得）；rrule 硬依赖 chrono-tz，所以两者一起换掉。
- 时区：读 `/apex/com.android.tzdata/etc/tz/tzdata`（没有时 `/system/usr/share/zoneinfo/tzdata`），按 Android tzdata 的索引找到时区，
  解析其中的 TZif（v2 及以上用 64 位段和末尾的 POSIX TZ 规则）。只读一次、按时区缓存；文件读不到时报错，不退回 UTC。
- RRULE：接受的写法、`DTSTART` 的要求（本地时间，落在夏令时缺口里报错）、`RRULE_SEARCH_LIMIT`、出错信息都与 0.1.1 一致；
  展开结果（含夏令时缺口和重叠里的时刻）与 rrule 0.14 相同。
  rrule 和 chrono-tz 留作开发依赖：测试用它们对照展开结果和时区换算，覆盖 RFC 5545 的每个 `BY*` 部分、`COUNT`、`UNTIL`、`INTERVAL`、`WKST`，
  以及至少两个有夏令时的时区跨越切换的情形。

### 13.10 行数预算（2026-12-13 按新排版重定；超出某一项可以由其他项补，合计不得超过目标）

| 部分 | 2026-12-13 | 预算 |
|---|---:|---:|
| `common` | 174 | 300 |
| `supervisor` | 1,097 | 1,000 |
| `daemon` 的 `host/` 与根目录 | 3,212 | 3,000 |
| `daemon` 的 `tools/` + `platform/` | 11,539 | 11,000 |
| `daemon` 的 `agent/` | 8,531 | 6,000 |
| App 与 `ui-common` 的 Kotlin | 8,819 | 6,500 |
| 对话页 `web/` | 4,655 | 3,600 |
| framework 辅助进程（Java） | 2,986 | 2,200 |
| `.kts` 与 `.sh` | 748 | 700 |
| **合计** | **41,780** | **34,300** |

### 13.11 体积（2026-12-09 实测，arm64 发布构建）

- `harnessgeekd` 13.45MB：按符号归属，Rust 核心库泛型 1.5MB、`contract` 1.0MB、`runtime` 0.8MB、`agent` 0.6MB、
  serde 0.4MB、`daemon` 0.4MB、rustls 0.3MB、`persistence` 0.2MB、schemars 0.2MB。另有 `.eh_frame` 0.8MB
  和 `.gcc_except_table` 0.5MB，它们是 panic 展开所需，保留：前端请求的处理函数出 panic 时，仍要回应一个内部错误。
- 体积不设硬目标；结算时报告 `harnessgeekd`、模块 zip、`frontend.apk` 与 0.1.1 的对比。
