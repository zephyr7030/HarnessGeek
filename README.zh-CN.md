# HarnessGeek

**住在你安卓手机里的 root AI 智能体。** 改脚本、操作 App、改 APK——以 root 身份在后台运行，界面精简到 DeepSeek 官方客户端的程度。

[English](README.md)

> **状态：0.1.0，首个版本。** 包含什么、还缺什么见[更新日志](CHANGELOG.md)。

## 为什么做它

手机上的 AI App 能聊天，HarnessGeek 能**动手**：它是一个 Magisk / KernelSU / APatch 模块，整个智能体循环跑在 root 后台进程里，App 只是一个窗口——杀掉 App，智能体照常工作。

- **root，不弹权限确认。** 给已经 root 的人用。智能体以 root 运行，没有确认层；它知道哪些范围高危，自己判断要不要先问你。
- **后台运行。** 长命令自动转后台任务，多个对话并行，自动化可以按时间或事件启动一次智能体运行，操作屏幕时排队而不是互相抢。
- **用你自己的模型。** 兼容 OpenAI 协议的服务（DeepSeek、OpenAI 等）和 Anthropic，思考内容按各家要求回传。
- **只在该自定义的地方自定义。** 智能体是带头部配置的 Markdown 文件，skill 沿用 Agent Skills 格式（`SKILL.md`），别的不用配。
- **轻。** 不装 Linux 环境，不带 Python、Node。空闲时只常驻一个守护进程，其余按需启动。

## 能做什么

| | |
|---|---|
| **脚本与文本** | 读写、精确编辑设备上任意位置的文件，每次修改都记录 diff 供你查看；懂 Shell 和 Magisk 模块。 |
| **自动化操作手机** | 看屏（控件树加截图）、点按、滑动、输入、按键、启动 App 和 intent；创建并运行带定时、日历规则、事件触发的自动化。 |
| **APK** | 用 Android 自带的命令找到、查看、安装 APK；反编译、回编、签名时，手机上有 apktool、aapt2、zipalign、apksigner（例如装在 Termux 里）就用，没有就说明缺什么。 |
| **联网** | `fetch` 把网页转成 Markdown；搜索服务商做成 skill，没装时用不可见 WebView 走必应。 |
| **网络** | 网络诊断、抓包、注包。 |

不内置工具包：智能体用手机已有的命令（toybox、Android 自带命令、root 管理器的 busybox）；内置 skill 告诉它 ripgrep、jq、7-Zip、curl、sqlite3 各用什么代替，缺工具时怎么办。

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

## 运行要求

- 已 root 的 Android 13–17（API 33–37），arm64-v8a
- Magisk、KernelSU 或 APatch
- 一个兼容 OpenAI 协议的服务或 Anthropic 的 API 密钥

## 构建

```sh
# Rust 后台（需要 Android NDK 和 cargo-ndk）
cd rust && cargo ndk -t arm64-v8a --platform 33 build --release
# App 和模块
./gradlew assembleStableMagiskModule
```

## 与 DroidBridge 的关系

HarnessGeek 的后台复制自 [DroidBridge](https://github.com/zephyr7030/DroidBridge) 的 root 运行时，之后独立演进。两者互不冲突，可以同时安装。

## 许可

[Apache-2.0](LICENSE)。内置的第三方工具保留各自的许可，见 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。

如果 HarnessGeek 对你有用，可以[在 Ko-fi 上请开发者喝杯咖啡](https://ko-fi.com/zephyr7030)。
