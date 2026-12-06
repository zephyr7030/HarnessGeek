# Changelog / 更新日志

## 0.1.0 — first release / 首个版本

### English

First public release of HarnessGeek: a root AI agent for Android, delivered as a Magisk / KernelSU / APatch module with a chat app.

**What is in it**
- A root daemon that runs the whole agent loop. A small supervisor stays resident and does nothing but wait; the daemon starts on demand, holds a wake lock only while it works, and exits when idle. The app is only a window onto it.
- Chat page: streaming Markdown with math and code highlighting, collapsible thinking and tool steps, edit-in-place for your messages, interjecting while a turn runs, questions from the agent with options, session status lights, an automations folder in the drawer.
- Model providers: OpenAI-compatible and Anthropic protocols, an add-provider flow that recognises known addresses, lists the provider's models and shows the failure reason in place.
- Tools for the agent: filesystem, command (with background tasks), visual (screen observe and interact), android, automation, network, web fetch, sessions.
- Toolkit in the module: busybox 1.34.1, 7-Zip 26.06, ripgrep 16.0.0, jq 1.8.2, sqlite 3.54.1, apksigner and `apk-keygen`. Every prebuilt download is pinned by SHA-256; sources and licences are in `THIRD_PARTY_NOTICES.txt`.

**Known gaps**
- APK decompile and rebuild tools (apktool, smali, baksmali, aapt2, zipalign) and curl are not in this release.
- Search from the app's hidden WebView can be blocked by a system network policy on some devices; the agent falls back to `fetch`.
- Not yet measured: an overnight battery run with the screen off, and frame data on the release build for keyboard animation and scrolling through long history. The performance audit plan is written down but was not carried out.

### 简体中文

HarnessGeek 的首个公开版本：给安卓用的 root AI 智能体，以 Magisk / KernelSU / APatch 模块加聊天 App 的形式发布。

**包含什么**
- root 后台进程跑完整的智能体循环。常驻的只有一个 supervisor，它只负责等待；后台进程按需启动，工作时才持有唤醒锁，空闲退出。App 只是一个窗口。
- 对话页：流式 Markdown、公式和代码高亮，思考和工具步骤可折叠，原地编辑自己的消息，运行中可插话，智能体带选项的提问，会话状态灯，抽屉里的自动化文件夹。
- 模型服务商：OpenAI 兼容和 Anthropic 两种协议；添加服务商时识别已知地址、读取模型列表，失败原因就地显示。
- 智能体的工具：文件、命令（含后台任务）、屏幕（观察和操作）、Android、自动化、网络、网页抓取、会话。
- 模块内置工具包：busybox 1.34.1、7-Zip 26.06、ripgrep 16.0.0、jq 1.8.2、sqlite 3.54.1、apksigner 和 `apk-keygen`。每个预编译下载都固定了 SHA-256，来源和许可见 `THIRD_PARTY_NOTICES.txt`。

**已知缺口**
- APK 反编译、回编工具（apktool、smali、baksmali、aapt2、zipalign）和 curl 不在这个版本里。
- 部分设备的系统网络策略会拦截 App 隐藏 WebView 的联网，搜索回退时智能体会改用 `fetch`。
- 尚未实测：熄屏一夜的耗电，以及 R8 包上键盘动画和翻长历史的帧数据。性能审查方案已写好，没有执行。
