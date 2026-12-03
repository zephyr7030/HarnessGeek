# HarnessGeek 架构（定稿）

状态：**定稿，2026-12-01 由项目所有者确认**；同日按两轮交叉审查补充了实现约定（不改架构和界面布局）。
之后不再调整；确需改动时，必须由所有者明确提出。§12 记录所有者对实现取舍的决定。
需求见 [requirements.md](requirements.md)，智能体行为见 [agent.md](agent.md)，界面布局见 [ui.md](ui.md)。
本文是实现层面事实的唯一来源：进程、数据、帧、原文格式、工具包、构建、验证项都只写在这里。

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
│                                     ├─ framework 辅助进程（app_process，随 daemon 启停）
│                                     └─ 工具包进程（tools/bin，Java 工具经 app_process）
│                                              ▲
│                              abstract socket │ daemon 主动连接，双方按对端身份认证
│                                              ▼
└─ App com.harnessgeek（只负责显示和输入；另承担 WebView 搜索、发通知）
```

- 智能体循环、会话、设置、密钥全部在 daemon；App 被杀不影响任何运行。
- 空闲时只保留 supervisor；daemon 在启用了需要持续监听的自动化时常驻（§2.1）。
- 产品边界（不开端口、与同类工具不互斥、首版不含虚拟屏等）见 requirements.md §2、§3.2；
  为不互斥，包名、模块 id、数据目录、可执行文件名、socket 名全部与 DroidBridge 不同。

## 2. 进程

| 进程 | 身份 | 生命周期 | 职责 |
|---|---|---|---|
| `harnessgeek-supervisor` | root | 常驻 | 由 `service.sh` 开机启动；等待唤醒、按需拉起 daemon；把 daemon 的 stderr 有界落盘（沿用并扩展） |
| `harnessgeekd` | root | 按需 | 唯一的状态持有者：Runtime、Agent 子系统、自动化调度、任务、设置、密钥（沿用并扩展） |
| framework 辅助进程 | root，经 `app_process` | 随 daemon | daemon 激活时启动、常驻到 daemon 退出，挂掉则换代重启；读控件树、剪贴板等（沿用） |
| 工具进程 | root | 按需 | 工具包命令；Java 类工具由包装脚本经 `app_process` 运行 |
| App `com.harnessgeek` | 普通应用 | 按需 | 显示与输入；替后台执行 WebView 搜索、发通知；不持有任何业务状态 |

### 2.1 按需启动

**supervisor**
- 只等待两类唤醒，不做其他事；任何唤醒源出错都只记录、不退出（它退出后没有东西能重启它）：
  - App 唤醒：监听 abstract socket `<ModuleIdentity.socket_name>.wake`（正式版、调试版各不相同），
    只接受持有前端包数据目录的 uid，收到连接即拉起 daemon；
  - 到点维护：一个 `CLOCK_REALTIME_ALARM` timerfd，带 `TFD_TIMER_CANCEL_ON_SET`（系统时间被修改也会唤醒，
    交给 daemon 重新计算），用 `EPOLLWAKEUP` 注册；从唤醒起持有唤醒源，直到 daemon 启动完成。
- 拉起 daemon 时传入启动原因：`boot`（开机后第一次）、`wake`、`alarm`、`restart`（崩溃后）。
- daemon 的 stdout 接为管道。初始化后发送 `ready`，让 supervisor 结束本次闹钟的启动唤醒保护。空闲退出前经同一管道交接下一个到点时间。

**daemon 空闲退出**
- 条件同时满足并持续 60 秒：
  - App 界面不可见（App 在 `ON_START` / `ON_STOP` 时发可见性请求，见 §6）；
  - 没有运行中的对话轮次（等待 `ask_user` 回答的轮次不算运行中，状态已落盘）；
  - 没有运行中的后台任务、自动化执行、待执行的手动自动化或尚未完成的请求；
  - 没有启用 `network.default_changed` 触发的自动化（启用期间保持常驻）。
- 退出前向 stdout 写一行 `next_due_ms=<毫秒时间戳>`（取自动化与截图到期清理中较早的时间，没有则省略），
  再以约定的空闲退出码退出；退出码定义在 `domain`，supervisor 与 daemon 共用。空闲退出不计入崩溃退避。
- 到点时间只是唤醒提示：supervisor 不保存、不解析自动化；daemon 每次启动都从持久化的自动化重新计算。

**唤醒锁**
- daemon 在不满足空闲条件期间，通过 `/sys/power/wake_lock` 持有命名唤醒锁 `harnessgeek_<module_id>`，
  保证锁屏后流式请求、命令、任务、自动化可以继续执行。只剩等待 `ask_user` 回答时释放。daemon 崩溃时由 supervisor 在重启前释放同名锁。

**`runtime.ready` 事件（语义变更）**
- 只在本次开机的第一个 Runtime 实例激活时触发（按上一个实例记下的开机 id 判断）；同一次开机里的按需启动、
  崩溃重启和重建都不触发。

## 3. Rust 工作区

| crate | 处理 |
|---|---|
| `contract` | 修改：删除 `filesystem.archive`、`visual.lease` 的对外动作；新增工具 `skill`、`fetch`、`web_search`、`ask_user`、`session` 的 schema；自动化新增「智能体」步骤；§6 的帧格式；`context` 保留（App 和诊断使用，不提供给模型） |
| `domain` | 保留；新增数据根路径函数（由现 `daemon::ModuleIdentity::state_base` 移入，daemon 与 supervisor 共用）和空闲退出码 |
| `runtime` | 保留工具实现、自动化、任务；删除 `mcp_listener`、`tunnel`；`mcp` 中端口协议部分删除，工具定义生成和出错提示保留给 Agent；命令新增运行中输出的读取；自动化引擎通过一个 port 调用「智能体」步骤（由 daemon 装配，避免 runtime 依赖 agent） |
| `persistence` | 保留；原子写入接口公开给 agent 使用 |
| `daemon` | 保留；去掉 MCP、通道相关的启动和设置；前端链路按 §6 扩展；空闲退出、唤醒锁、启动原因 |
| `supervisor` | 扩展：唤醒 socket、闹钟 timerfd、启动原因、空闲退出码、到点时间接收；数据根改用 `domain` 的函数 |
| `app_native` | 只有两个可执行文件：`exec_guard` 和 `apk-keygen`（依赖 rcgen） |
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

- 三种协议（OpenAI Chat Completions、Anthropic Messages、Gemini `streamGenerateContent`）各自实现，不引入通用 LLM 框架；HTTP 复用已有的 reqwest + rustls。
- 新增依赖（开工时选定具体 crate、核实许可后固定版本）：HTML 转 Markdown（`fetch`）、YAML 解析（智能体定义和
  `SKILL.md` 的头部）、文本 diff；`app_native` 引入 rcgen（`apk-keygen`）。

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
- 模型可以随服务商保存为待补状态，上下文窗口或最大输出为 0 表示缺失。只有两个上限为正、且最大输出小于上下文窗口的模型
  才能用于对话。目录或列表给出不合理的上限组合时，保留上下文窗口，最大输出留待用户补填。
- 「从服务商获取」读服务商自己的模型列表；列表没给的上限、看图和思考方式，用模块自带的 `catalog/models.json` 补上
  （按完整 id 匹配，或作者之后的名字只有一条时匹配；服务商自己给的值优先）。这份资料由构建任务
  `fetch<Variant>ModelCatalog` 从 models.dev 的 `models.json`（与服务商无关的模型资料，MIT）精简生成：正式版每次构建
  都重新拉取，拉不到就构建失败；调试版沿用上次拉到的。手机上不下载资料库，也不需要手工维护映射。
- token 用量取上一次响应返回的 usage，加上新增内容的估算。
- 模型、智能体、思考开关的切换都在下一轮开始时生效；等待回答的轮次还没结束，此时 daemon 拒绝切换，App 也禁用这两个入口。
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
| `user` | 用户消息、附件引用、来源（用户、插话、提问回答、自动化、`session.create`、输出截断后的续写；本轮的运行来源由开启本轮的记录给出） |
| `assistant` | 文本、思考内容；各服务商的原样字段（`reasoning_content`、thinking 和签名）；完成标记 |
| `tool_call` | 工具名、参数、调用 id |
| `tool_result` | 结果、截图引用、是否出错；中断补齐时为「已取消」 |
| `diff` | 文件路径、diff 或「未生成 diff」的原因 |
| `summary` | 摘要内容和它替换的记录序号范围 |
| `rewind` | 回退到某个序号：编辑重发、重新生成都用追加回退记录实现，之后的记录作废但不删除 |
| `turn_end` | 本轮结束状态：完成、停止、出错、中断；模型请求出错时带失败类别 |

- 记录类型定义在 contract（App 通过帧读取同样的记录）。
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
- 命令的 PATH 由 daemon 显式设置为 `<模块>/tools/bin` 加系统路径，不继承 root 管理器的环境；
  busybox 不建立命令链接，以 `busybox <命令>` 调用，系统 toybox 优先。

### 4.5 屏幕队列

- 现有 `visual.lease` 是抢占式加超时，没有排队。`agent::screen` 在其上实现先进先出队列：
  一轮内第一次屏幕操作时排队取得 lease，本轮结束或进入 `等待回答` 时释放，持有期间自动续期。
- 自动化的屏幕步骤进入同一队列等待，不再因屏幕被占用而失败。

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
tools/bin/    busybox 7zz rg jq curl sqlite3 aapt2 zipalign apk-keygen
              apktool smali baksmali apksigner      ← 包装脚本，经 app_process 运行
tools/java/   apktool-art.jar（不含内置框架资源） apksigner.dex
skills/       内置 skill（清单见 agent.md §3.4）
catalog/      models.json：构建模块时从 models.dev 生成的模型资料（id、上下文、输出上限、看图、思考）
agents/       内置智能体 geek.md
framework/    harnessgeek-framework-api33…37.jar
run/          运行时创建：framework 辅助进程的 socket（沿用）
frontend.apk  frontend.package  frontend.sh  root-provider
module.prop  update.json  service.sh  customize.sh  uninstall.sh  THIRD_PARTY_NOTICES.txt
```

- `customize.sh` 为 `bin/`、`tools/bin/` 设置 0755，其余 0644。

### 5.2 数据根 `/data/adb/harnessgeek/<模块 id>/`（权限 0700，模块更新保留，卸载删除）

路径只由 `domain` 的数据根函数给出；`uninstall.sh` 是唯一的 shell 侧拼接，删除时按模块 id 计算同一路径。

```
（沿用）Runtime 的状态存储：自动化、任务、执行记录、故障文件；tmp/ 归 Runtime 的任务和 visual 使用
config/settings.json      默认模型、摘要模型、上下文阈值、命令前台等待阈值、截图保留天数、停用的 skill、通知开关
config/providers.json     服务商：协议、名称、地址、密钥、模型列表（0600）
keys/                     改 APK 用的签名密钥：`apk-keygen` 首次生成的随机 PKCS#8 私钥和证书（apksigner `--key` / `--cert`）
agents/<名字>.md          用户智能体；与内置同名时覆盖内置，删除覆盖文件即恢复内置
skills/<名字>/SKILL.md    用户 skill
tool-home/                Java 类工具的 HOME 和临时目录；apktool 由包装脚本用文件锁串行执行
sessions/<会话 id>/
    meta.json             标题、标题来源（旧文件按默认标题读取）、智能体、模型、状态、来源、时间
    transcript.jsonl      原文（§4.2）
    blobs/                截图、附件（截图到期删除，上下文中以文字占位代替）
```

- 密钥只写不读：App 只能设置或清除，读回时只得到掩码；诊断导出不含密钥。
- skill 查找优先级：智能体默认目录下的 `.agents/skills` > 数据根 `skills/` > 模块内置 `skills/`。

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
| 请求 | 可见性；会话（列表、新建、改名、删除、压缩、快照、读取记录）；发送、插话、停止、回答、重新生成、编辑重发、导出；设置、服务商、智能体、skill（含导入）、自动化、任务、诊断；`context.status`（后台状态） |
| 事件 | 文本和思考增量、工具调用开始和结束、diff 摘要、轮次状态、模型请求重试、提问、任务进度和输出、会话列表变化 |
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

## 7. 智能体运行流程

1. App 发送消息 → daemon 追加原文 → 拼装上下文（agent.md §2.1）。
2. 每次请求模型前检查上下文用量，需要时清理旧工具结果或做兜底摘要（agent.md §6）。
3. 调用模型流式接口；文本、思考增量即时推送给 App。
4. 模型发起工具调用 → `agent::tools` 执行（屏幕操作经 §4.5 队列）；结果追加原文、推送给 App。
5. 重复 2–4，直到模型给出最终回复，写 `turn_end`。

## 8. 工具包

| 工具 | 来源 | 许可 |
|---|---|---|
| busybox | meefik 安卓版 | GPL-2.0 |
| 7-Zip（7zz） | 官方 linux-arm64 | LGPL-2.1 + unRAR 限制 |
| ripgrep | 官方 aarch64 musl 静态版 | Unlicense / MIT |
| jq | 官方 linux-arm64 | MIT |
| curl | NDK 从源码编译，链接系统 C 库，使用系统域名解析 | curl 许可 |
| sqlite3 | NDK 从源码编译 | 公有领域 |
| apktool（含 smali、baksmali） | 官方 jar 经 d8 转 dex，去掉内置框架资源，使用系统 `/system/framework/framework-res.apk` | Apache-2.0 / BSD |
| apksigner | Android SDK build-tools 的 jar 经 d8 转 dex | Apache-2.0 |
| aapt2、zipalign | arm64 原生版，自行从 AOSP 源码用 NDK 编译 | Apache-2.0 |
| apk-keygen | 本仓库 `app_native` 的第二个可执行文件，用 rcgen 生成随机私钥和自签证书 | Apache-2.0（本仓库） |

- 不含 fd、aria2：分别由 `rg --files` / `busybox find`、curl / `filesystem.download` 代替。
- ART 运行参数（实测）：apktool 需 `-Dos.name=Linux -Dsun.arch.data.model=64`，`HOME`、`-Duser.home`、
  `-Djava.io.tmpdir` 指向 `tool-home/`；apksigner 使用 PKCS12 密钥库时需 `--ks-type PKCS12`。

## 9. 构建与发布

- Gradle：`:app`（开启 R8 和资源压缩）、`:ui-common`；`assembleStableMagiskModule` 产出不含前端的模块 zip，
  `:app:assembleSignedStableMagiskModule` 使用 §12 D6 的签名和证书指纹生成可安装的正式模块。
- Rust：`cargo ndk -t arm64-v8a --platform 33`，只支持 arm64-v8a；支持 Android 13–17（API 33–37）。
- 发布到公开仓库 `zephyr7030/HarnessGeek` 的 GitHub Releases；`module.prop` 的 `updateJson` 指向仓库内 `magisk/update.json`。
- 体积数据见 requirements.md §6。

## 10. 从继承代码中删除

- MCP 端口（`mcp_listener`）、ChatGPT 通道（`tunnel`）及其设置、界面、`AGENT-SETUP.md`。
- 不 root 版代码：`app_native` 中除 `exec_guard` 以外的部分、契约里不 root 版的 Kotlin 夹具路径、架构检查脚本中只针对不 root 版的规则。
- 契约中的 `filesystem.archive`、`visual.lease` 对外动作（lease 机制保留给 §4.5 内部使用）。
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
5. apktool 使用系统 `framework-res.apk` 反编译；`apktool b` 回编配合自编译的 aapt2、zipalign。
6. R8 开启后 App 的运行（反射、序列化的保留规则）。
7. 开机状态下安装新模块时，现有模块目录的 `module.prop` 是否被立即替换。
8. 打开 App 到 daemon 连上的耗时。

## 12. 所有者决定（2026-12-01）

| 编号 | 事项 | 决定 |
|---|---|---|
| D1 | 模型的上下文窗口和最大输出从哪来 | 服务商设置的模型表单增加「上下文窗口」「最大输出」两个数字（§4.1） |
| D2 | 改 APK 用的签名密钥 | 随机生成即可：工具包命令 `apk-keygen`（基于 rcgen）首次需要时生成，`apk-mod` skill 告诉智能体怎么用；界面不涉及（§5.2、§8） |
| D3 | 导入 skill 的格式 | zip 包和单个 `SKILL.md` |
| D4 | 通知 | daemon 以 root 授予通知权限；App 设置里有通知开关，默认开；只发最少的必要通知（requirements.md §3.4） |
| D5 | 自动化的屏幕步骤与对话抢屏幕 | 进入同一队列等待（§4.5） |
| D6 | 前端 APK 发布签名 | 已生成：`%USERPROFILE%\.harnessgeek\release-keys\`（`harnessgeek-release.p12`、`keystore-password.txt`），所有者另有离线备份；证书指纹记在 `release-config.properties` 的 `apk_signer_sha256` |
| D7 | 服务商接入 | 使用预设并自动获取模型，上限缺失的模型可以保存为待补状态（ui.md §4、本文 §4.1） |
