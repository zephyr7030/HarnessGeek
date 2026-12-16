<p align="center">
  <img src="design/brand/icon.png" alt="HarnessGeek 图标" width="120">
</p>

<h1 align="center">HarnessGeek</h1>

<p align="center">
  <b>安卓上的 root AI 智能体，对精简追求近乎偏执。</b><br>
  麻雀虽小：空闲时只有一个可忽略功耗的进程<br>
  五脏俱全：能保证任何时候唤醒以及多种触发的自动化任务
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
  <img alt="Android 13–17" src="https://img.shields.io/badge/Android-13%E2%80%9317-3DDC84">
  <img alt="arm64-v8a" src="https://img.shields.io/badge/ABI-arm64--v8a-lightgrey">
  <img alt="Magisk, KernelSU, APatch" src="https://img.shields.io/badge/root-Magisk%20%7C%20KernelSU%20%7C%20APatch-orange">
  <a href="https://github.com/zephyr7030/HarnessGeek/releases/latest"><img alt="最新版本" src="https://img.shields.io/github/v/release/zephyr7030/HarnessGeek"></a>
  <a href="https://github.com/zephyr7030/HarnessGeek/releases"><img alt="下载量" src="https://img.shields.io/github/downloads/zephyr7030/HarnessGeek/total?label=downloads"></a>
  <a href="https://ko-fi.com/zephyr7030"><img alt="在 Ko-fi 上支持" src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=kofi&logoColor=white"></a>
</p>

<p align="center">
  <a href="README.md">English</a> · <b>简体中文</b>
</p>

<p align="center">
  <img src="design/brand/poster.zh-CN.png" alt="HarnessGeek 海报：skill 列表、智能体看屏并执行 root 命令、一个对话在后台拉起另一个对话" width="800">
</p>

## 为什么选 HarnessGeek

- **能动手，不只是聊天。** 整个智能体循环跑在手机上的 root 后台进程里，App 只是一个窗口：切走 App 或锁屏，
  智能体照常工作。
- **root，不弹权限确认。** 给已经 root 的人用。智能体知道哪些范围高危，自己判断要不要先问你。
- **为闲着而设计。** 没有任务时只留一个很小的 supervisor 等待：测试机上内存 3.4MB，整夜 14 小时只用 0.4 秒 CPU，
  不持唤醒锁。其余部分按需启动、空闲退出。
- **用你自己的模型。** 兼容 OpenAI 协议的服务（DeepSeek、OpenAI 等）、Anthropic 和 Gemini，思考内容按各家要求回传。
- **该开放的地方开放。** 智能体是 Markdown 文件，skill 沿用 Agent Skills 格式（`SKILL.md`）。不装 Linux 环境，
  不带 Python、Node：后台是原生 Rust。

## 智能体能做什么

| 工具 | 覆盖范围 |
|---|---|
| `filesystem` | 以 root 访问设备上任意位置的文件：查看、读取、写入和精确编辑（每次修改都以 diff 展示给你）、移动、复制、删除、下载 |
| `command` | 以 root 运行 Shell 命令，长命令自动转为后台任务 |
| `visual` | 看屏（控件树和截图）、点按、长按、滑动、输入、按键、返回对话 |
| `android` | 应用包、启动 App 和 Activity、intent、剪贴板、通知 |
| `automation` | 不需要对话也能运行的自动化（见下文） |
| `task_control` | 列出、查看、取消后台任务 |
| `network` | 网卡与路由、连通性诊断（DNS、TCP、TLS、路由）、抓包、注包 |
| `fetch` · `web_search` | 网页转成 Markdown；用搜索 skill 搜索，没有时用不可见 WebView 走必应 |
| `session` | 拉起其他对话并等待结果，读取、改名、压缩、停止或删除对话 |
| `ask_user` | 带选项向你提问并等待回答 |
| `skill` | 任务需要时加载 skill |

不内置工具包：智能体用手机已有的命令（toybox、Android 自带命令、root 管理器的 busybox）；内置 skill
`system-tools` 告诉它 ripgrep、jq、7-Zip、curl、sqlite3 各用什么代替，缺工具时怎么办。

## 自动化

说一次，手机就一直替你做。自动化保存在手机上，不需要打开对话也会运行。

| | |
|---|---|
| **触发** | 指定时间 · 每隔 N 分钟（1 分钟到 30 天） · 日历规则（RRULE，带时区） · 事件：后台启动、默认网络变化 |
| **步骤** | 工具调用 · 条件 · 循环 · 延时 · `agent` 步骤：启动一整个智能体对话 |
| **运行** | 每次运行都是一个后台任务，可以列出、查看、取消；到点时由 supervisor 唤醒手机 |

## 内置 skill

| skill | 用途 |
|---|---|
| `system-tools` | 常见桌面工具在这台手机上用什么代替，常见手机问题的一行命令 |
| `ui-operation` | 操作 App 界面，并确认界面按预期变化 |
| `automation` | 创建并验证自动化 |
| `magisk-module` | 查看和修改 Magisk 兼容模块 |
| `apk-mod` | 查看、修改、重新签名并安装 APK |
| `harnessgeek-config` | 编写你自己的智能体和 skill |

## 运行要求

- 已 root 的手机，Android 13 到 17（API 33–37），**arm64-v8a**。
- [Magisk](https://github.com/topjohnwu/Magisk)、[KernelSU](https://github.com/tiann/KernelSU) 或
  [APatch](https://github.com/bmax121/APatch)。
- 一个兼容 OpenAI 协议的服务、Anthropic 或 Gemini 的 API 密钥。

## 安装

1. 从[最新发布](https://github.com/zephyr7030/HarnessGeek/releases/latest)下载 `harnessgeek-stable-magisk.zip`。
2. 在 Magisk、KernelSU 或 APatch 里作为模块安装，重启。模块会自己装好 App（桌面名 **HG**）。
3. 打开 App，在设置里添加模型服务商，开始对话。

从 0.1.1 起，设置里会提示新版本，更新不用重启手机；root 管理器也会按模块里的更新地址提示新版本。
移除模块会同时卸载 App，并删除 `/data/adb/harnessgeek/` 下的全部 HarnessGeek 数据。

## 截图

| skill | 看屏诊断 | 后台多会话 |
|---|---|---|
| <img src="design/brand/shots/zh-CN/skills.png" width="240"> | <img src="design/brand/shots/zh-CN/steps.png" width="240"> | <img src="design/brand/shots/zh-CN/spawn.png" width="240"> |

## 安全与隐私

- **智能体以 root 运行，不会每一步都问你。** 它知道哪些范围高危（刷写分区、系统分区、`/data/adb`、`/data/system`、
  批量删除等），在这些地方会判断要不要先问你，但模型仍可能出错。丢不起的东西请先备份。
- HarnessGeek 没有自己的服务器，不收集任何数据。它只连你添加的模型服务商、智能体要抓取的网页，以及没有搜索 skill
  时的必应搜索。
- 模型请求走 TLS，使用内置的 WebPKI 根证书。API 密钥保存在 HarnessGeek 的数据目录里，只有 root 能读。
- App 和后台进程通过抽象 socket 通信，双方都校验对端身份。

## 工作方式

```
Magisk / KernelSU / APatch 模块
├─ supervisor（root，常驻，只等待唤醒）
│    └─按需拉起─▶ harnessgeekd（root 后台，持有全部状态，空闲退出）
│                  ├─ 智能体：模型客户端、对话循环、上下文、会话、diff
│                  └─ Runtime 工具：文件、命令、屏幕、Android、自动化、任务、网络
│                            ▲ abstract socket，双方都校验对端身份
└─ App：只负责显示和输入，不持有状态
```

设计文档在 [`docs/`](docs)：[需求](docs/requirements.md)、[智能体视角](docs/agent.md)、[架构](docs/architecture.md)、[界面](docs/ui.md)。

## 从源码构建

需要 JDK 17+、带 NDK 29.0.14206865 的 Android SDK、Rust（版本固定在 `rust/rust-toolchain.toml`）和
`cargo-ndk`、Node 24、Python 3。Rust 后台和对话页都由 Gradle 一并构建：

```sh
./gradlew assembleStableMagiskModule
```

模块输出到 `app/build/outputs/magisk/`。

## 与 DroidBridge 的关系

HarnessGeek 的后台最初复制自 [DroidBridge](https://github.com/zephyr7030/DroidBridge) 的 root 运行时，之后独立演进。
DroidBridge 让别处的智能体（ChatGPT、电脑上的智能体）操作手机；HarnessGeek 本身就是手机上的智能体。两者可以同时安装。

## 支持这个项目

HarnessGeek 由开发者利用业余时间开发和维护。如果它对你有用，可以在 [Ko-fi](https://ko-fi.com/zephyr7030) 上支持；
问题和机型反馈欢迎提到 [GitHub issues](https://github.com/zephyr7030/HarnessGeek/issues)。

## 许可

HarnessGeek 以 [Apache License 2.0](LICENSE) 授权。第三方组件保留各自的许可，见
[THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)；全文在模块里的 `THIRD_PARTY_LICENSES.txt`。

HarnessGeek 是独立项目，与 DeepSeek、OpenAI、Anthropic、Magisk、KernelSU、APatch 均无关联，也未获其认可。
文中产品名称归各自所有者。
