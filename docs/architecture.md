# HarnessGeek 架构（定稿）

状态：**定稿，2026-12-01 由项目所有者确认**。之后不再调整；确需改动时，必须由所有者明确提出。
需求见 [requirements.md](requirements.md)，智能体行为见 [agent.md](agent.md)，界面布局见 [ui.md](ui.md)。

## 1. 总览

```
Magisk / KernelSU / APatch 模块 harnessgeek
│
├─ service.sh ──启动──▶ harnessgeek-supervisor（root，唯一常驻进程，只等待唤醒）
│                          └─按需拉起──▶ harnessgeekd（root，全部状态的唯一持有者，空闲退出）
│                                     ├─ Runtime：filesystem / command / visual / android /
│                                     │           automation / task_control / network
│                                     ├─ Agent 子系统（新增）：模型客户端、智能体循环、上下文、
│                                     │           会话存储、diff、智能体与 skill 加载
│                                     ├─ framework 辅助进程（app_process，按 API 33–37 选 jar）
│                                     └─ 工具包进程（tools/bin，Java 工具经 app_process）
│                                              ▲
│                              abstract socket │ daemon 主动连接，双方按对端身份认证
│                                              ▼
└─ App com.harnessgeek（只负责显示和输入；另承担 WebView 搜索、发通知）
```

- 智能体循环、会话、设置、密钥全部在 daemon；App 被杀不影响任何运行。
- 空闲时只保留 supervisor 一个最小进程，其他进程全部按需启动（§2.1）。
- 不开任何网络端口：没有 MCP 端口，没有 ChatGPT 通道。
- 与 DroidBridge 等工具不互斥：包名、模块 id、数据目录、可执行文件名、socket 名全部不同。

## 2. 进程

| 进程 | 身份 | 职责 |
|---|---|---|
| 进程 | 身份 | 生命周期 | 职责 |
|---|---|---|---|
| `harnessgeek-supervisor` | root | 常驻 | 由 `service.sh` 开机启动；平时只等待唤醒，按需拉起 daemon；把 daemon 的 stderr 有界落盘，异常退出可查原因（沿用并扩展） |
| `harnessgeekd` | root | 按需 | 唯一的状态持有者：Runtime、Agent 子系统、自动化调度、任务、设置、密钥（沿用并扩展）；空闲后退出 |
| framework 辅助进程 | root，经 `app_process` | 按需 | 读控件树、剪贴板等需要框架 API 的操作，每次操作启动、完成即退出（沿用） |
| 工具进程 | root | 按需 | 工具包命令；apktool、apksigner 由包装脚本经 `app_process` 在 ART 上运行 |
| App `com.harnessgeek` | 普通应用 | 按需 | 显示与输入；替后台执行 WebView 搜索、发通知；不持有任何状态 |

### 2.1 按需启动

- supervisor 空闲时只等待两类唤醒，不做其他事：
  - App 唤醒：App 打开时连接 supervisor 的 abstract socket `harnessgeek-wake`，supervisor 只接受持有前端包数据目录的 uid；
  - 自动化到点：一个 `CLOCK_REALTIME_ALARM` 的 timerfd（可从休眠中唤醒），时间由 daemon 退出前交给它。
- 被唤醒、开机或 daemon 崩溃后，supervisor 拉起 daemon；daemon 启动后照旧主动连接 App。
- daemon 空闲退出的条件，同时满足并持续 60 秒：没有 App 连接；没有运行中或等待回答的对话轮次；
  没有运行中的后台任务和自动化；没有启用事件触发（如 `network.default_changed`）的自动化——事件需要持续监听，
  启用了这类自动化时 daemon 常驻。
- 退出前 daemon 把下一个到点时间交给 supervisor，并用约定的退出码表示「空闲退出」，与崩溃区分；
  空闲退出不计入崩溃退避。
- 到点时间只是唤醒提示：supervisor 不保存、不解析自动化；daemon 每次启动都从持久化的自动化重新计算，
  自动化只有一个权威来源。
- `runtime.ready` 事件保持原语义：只在开机后那次启动触发，按需启动不触发。

## 3. Rust 工作区

| crate | 处理 |
|---|---|
| `contract` | 保留；工具的输入输出 schema 同时作为提供给模型的工具定义来源 |
| `domain` | 保留 |
| `runtime` | 保留工具实现、自动化、任务；**删除** `mcp_listener`（MCP 端口）、`tunnel`（ChatGPT 通道）；`mcp` 中与端口协议相关的部分删除，工具 schema 部分保留供 Agent 使用；自动化新增「智能体」步骤 |
| `persistence` | 保留；新增数据继续用其原子写入 |
| `daemon` | 保留；去掉 MCP、通道相关的启动和设置；前端链路新增事件推送和反向请求（§6） |
| `supervisor` | 保留 |
| `app_native` | 只保留 `exec_guard` 可执行文件；删除不 root 版使用的 JNI 部分 |
| `agent`（新增） | 见 §4 |

发布配置：`strip = "symbols"`、`lto = "fat"`、`codegen-units = 1`（实测后台二进制从 23.5MB 降到 12.0MB）。

## 4. Agent 子系统（新 crate `agent`）

| 模块 | 职责 |
|---|---|
| `provider/openai` | OpenAI Chat Completions：流式 SSE、工具调用、`reasoning_content` 回传（DeepSeek 规则）、`thinking` / `reasoning_effort` 映射 |
| `provider/anthropic` | Anthropic Messages：流式 SSE、工具调用、extended thinking |
| `runner` | 一个会话一次只跑一轮；多个会话并行；处理停止、插话、`ask_user` 等待、错误 |
| `tools` | 模型工具调用 → Runtime 进程内调用；新增工具 `skill`、`fetch`、`web_search`、`ask_user`、`session` |
| `context` | 拼装上下文（agent.md §2.1）、环境摘要、清理旧工具结果、兜底摘要与手动压缩 |
| `store` | 会话元数据、JSONL 原文、附件和截图、截图到期清理 |
| `diff` | `filesystem` 修改文件时计算 diff，记入会话原文；不保存文件副本，不提供撤销 |
| `catalog` | 加载智能体定义和 skill，监视目录变化 |
| `settings` | 服务商、模型、阈值等设置；密钥只存数据目录，不进上下文、不出 daemon |

- 两种协议各自实现，不引入通用 LLM 框架；HTTP 复用已有的 reqwest + rustls。
- 屏幕操作通过 Runtime 内部的 `visual.lease` 排队，同一时刻只有一个会话操作屏幕。
- 新增依赖只有一个 HTML 转 Markdown 的开源 crate（供 `fetch`），开工时选定并核实许可。

## 5. 数据与文件

### 5.1 模块目录 `/data/adb/modules/harnessgeek/`（随模块更新替换，只读）

```
bin/        harnessgeekd  harnessgeek-supervisor  harnessgeek-exec-guard
tools/bin/  busybox 7zz rg jq curl sqlite3 aapt2 zipalign
            apktool smali baksmali apksigner      ← 包装脚本，经 app_process 运行
tools/java/ apktool-art.jar（不含内置框架资源） apksigner.dex
skills/     内置 skill：toolkit apk-mod magisk-module automation ui-operation harnessgeek-config
agents/     内置智能体 geek.md
framework/  harnessgeek-framework-api33…37.jar
frontend.apk、module.prop、service.sh、customize.sh、uninstall.sh、THIRD_PARTY_NOTICES.txt
```

### 5.2 数据根 `/data/adb/harnessgeek/harnessgeek/`（权限 0700，模块更新保留，卸载删除）

```
（沿用）Runtime 的状态存储：自动化、任务、执行记录、故障文件
config/settings.json      默认模型、摘要模型、阈值、命令超时、截图保留天数
config/providers.json     服务商：协议、地址、密钥、模型列表（0600）
keys/sign.p12             安装时生成的 APK 签名密钥
agents/<名字>.md          用户智能体（同名覆盖内置）
skills/<名字>/SKILL.md    用户 skill（智能体默认目录下的 .agents/skills 优先于此，此处优先于内置）
sessions/<会话 id>/
    meta.json             标题、智能体、模型、状态、来源、时间
    transcript.jsonl      原文，逐条追加
    blobs/                截图、附件（截图按保留天数清理）
tmp/                      工具运行的临时目录（apktool 的 HOME、java.io.tmpdir）
```

调试版模块 `harnessgeek_debug` 使用 `/data/adb/harnessgeek/harnessgeek_debug/`，互不影响。

## 6. App 与 daemon 的链路

沿用现有机制：App 监听 abstract socket，daemon 主动连接；App 只接受 root 对端，daemon 只回应持有前端包数据目录的 uid。
daemon 未运行时，App 先连接 supervisor 的 `harnessgeek-wake` 唤醒它（§2.1）。
帧在现有「请求 / 响应（带 id）」之外新增两类：

| 方向 | 帧 | 内容 |
|---|---|---|
| App → daemon | 请求 | 会话（列表、新建、改名、删除、压缩）、发送消息、插话、停止、回答提问、重新生成、编辑重发、导出；设置、服务商、智能体、skill、自动化、任务、诊断 |
| daemon → App | 事件（新增） | 文本和思考的增量、工具调用开始和结束、文件 diff、运行状态、提问、任务进度、会话列表变化 |
| daemon → App | 反向请求（新增） | WebView 搜索、发通知 |

- App 不在运行时，daemon 以 root 用 `am` 唤起 App 的组件后再连接，用于 WebView 搜索和发通知。
- App 重新连上时先取当前状态快照，再接收增量事件，不依赖本地缓存。

## 7. 智能体运行流程

1. App 发送消息 → daemon 追加到会话原文 → 拼装上下文（agent.md §2.1、§6 清理规则）。
2. 调用模型流式接口；文本、思考增量即时推送给 App。
3. 模型发起工具调用 → `agent::tools` 进程内调用 Runtime（屏幕操作先取 lease）；结果追加原文、推送给 App。
4. 重复 2–3，直到模型给出最终回复；每一步落盘，进程重启后会话可查看，未完成的轮次标记为中断。
5. 一轮结束后检查上下文用量，需要时执行清理或兜底摘要。

运行来源：用户在 App 里发起；自动化的「智能体」步骤发起（无人值守，不能提问）；智能体用 `session.create` 发起。

## 8. 工具包（定稿）

| 工具 | 来源 |
|---|---|
| busybox | meefik 安卓版 |
| 7-Zip（7zz） | 官方 linux-arm64 |
| ripgrep | 官方 aarch64 musl 静态版 |
| jq | 官方 linux-arm64 |
| curl | NDK 从源码编译，链接系统 C 库，使用系统域名解析 |
| sqlite3 | NDK 从源码编译 |
| apktool（含 smali、baksmali） | 官方 jar 经 d8 转 dex，去掉内置框架资源，使用系统 `/system/framework/framework-res.apk` |
| apksigner | Android SDK build-tools 的 jar 经 d8 转 dex |
| aapt2、zipalign | arm64 原生版，优先自行从 AOSP 源码用 NDK 编译 |

- 不含 fd、aria2：分别由 `rg --files` / busybox `find`、curl / `filesystem.download` 代替。
- 所有第三方二进制在构建脚本中固定版本和 SHA-256；GPL 组件（busybox）在 `THIRD_PARTY_NOTICES.txt` 写明来源和源码获取方式。
- ART 运行参数（实测）：apktool 需 `-Dos.name=Linux -Dsun.arch.data.model=64`，`HOME`、`-Duser.home`、
  `-Djava.io.tmpdir` 指向 `tmp/`；apksigner 使用 PKCS12 密钥库时加 `--ks-type PKCS12`。

## 9. 构建与发布

- Gradle：`:app`（开启 R8 和资源压缩）、`:ui-common`；`assembleStableMagiskModule` 产出模块 zip。
- Rust：`cargo ndk -t arm64-v8a --platform 33`，只支持 arm64-v8a。
- 支持 Android 13–17（沿用 framework 辅助 jar 覆盖的 API 33–37）。
- 发布到公开仓库 `zephyr7030/HarnessGeek` 的 GitHub Releases；`module.prop` 的 `updateJson` 指向仓库内 `magisk/update.json`。
- 体积目标：模块包约 20MB，安装后约 42MB（见 requirements.md §6）。

## 10. 从继承代码中删除

- MCP 端口（`mcp_listener`）、ChatGPT 通道（`tunnel`）及其设置、界面、文档（`AGENT-SETUP.md`）。
- 不 root 版专用代码：`app_native` 的 JNI 部分、契约里不 root 版的 Kotlin 夹具路径。
- 工具 `context`、`filesystem.archive`；`visual.lease` 不再暴露给模型。
- 现有 root 前端的全部页面，按 ui.md 重做；`ui-common` 中可复用的组件保留。
- 架构检查脚本中只针对不 root 版的规则。

## 11. 开工时的验证项

不改变架构，只决定实现细节：

- `apktool b` 回编与自编译的 aapt2、zipalign；apktool 使用系统 `framework-res.apk` 反编译。
- App 不在前台时由 daemon 唤起、完成 WebView 搜索和发通知。
- R8 开启后 App 的运行（反射、序列化的保留规则）。
- DeepSeek 在旧轮次被摘要整条替换后是否仍接受请求。
- 打开 App 到 daemon 连上的耗时；休眠中自动化到点能否准时唤醒 supervisor 并拉起 daemon。
