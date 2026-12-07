# Changelog / 更新日志

## 0.1.0 — first release / 首个版本

### English

First public release of HarnessGeek: a root AI agent for Android, delivered as a Magisk / KernelSU / APatch module with a chat app.

**What is in it**
- A root daemon that runs the whole agent loop. A small supervisor stays resident and does nothing but wait; the daemon starts on demand, holds a wake lock only while it works, and exits when idle. The app is only a window onto it.
- Chat page: streaming Markdown with math and code highlighting, collapsible thinking and tool steps, edit-in-place for your messages, interjecting while a turn runs, questions from the agent with options, session status lights, an automations folder in the drawer.
- Model providers: OpenAI-compatible and Anthropic protocols, an add-provider flow that recognises known addresses, lists the provider's models and shows the failure reason in place.
- Tools for the agent: filesystem, command (with background tasks), visual (screen observe and interact), android, automation, network, web fetch, sessions.
- No bundled toolkit: the agent uses the phone's own commands and your root manager's busybox; the built-in `system-tools` skill gives the replacement for ripgrep, jq, 7-Zip, curl and sqlite3 and says what to do when a tool is missing.
- `THIRD_PARTY_LICENSES.txt` in the module holds the full licence text of every third-party component it ships.

**Known gaps**
- Decompiling, rebuilding and signing APKs need apktool, aapt2, zipalign and apksigner, which phones do not ship; the agent uses them only when you have installed them (for example in Termux).
- Search from the app's hidden WebView can be blocked by a system network policy on some devices; the agent falls back to `fetch`.
- Measured on a test phone with the release build: cold start, backend start and idle exit, memory, streaming and opening the drawer; the problems found there are fixed. Not yet measured: an overnight battery run with the screen off, keyboard animation, and scrolling through long history.

### 简体中文

HarnessGeek 的首个公开版本：给安卓用的 root AI 智能体，以 Magisk / KernelSU / APatch 模块加聊天 App 的形式发布。

**包含什么**
- root 后台进程跑完整的智能体循环。常驻的只有一个 supervisor，它只负责等待；后台进程按需启动，工作时才持有唤醒锁，空闲退出。App 只是一个窗口。
- 对话页：流式 Markdown、公式和代码高亮，思考和工具步骤可折叠，原地编辑自己的消息，运行中可插话，智能体带选项的提问，会话状态灯，抽屉里的自动化文件夹。
- 模型服务商：OpenAI 兼容和 Anthropic 两种协议；添加服务商时识别已知地址、读取模型列表，失败原因就地显示。
- 智能体的工具：文件、命令（含后台任务）、屏幕（观察和操作）、Android、自动化、网络、网页抓取、会话。
- 不内置工具包：智能体用手机自带的命令和 root 管理器的 busybox；内置 skill `system-tools` 写明 ripgrep、jq、7-Zip、curl、sqlite3 各用什么代替，缺工具时怎么办。
- 模块里的 `THIRD_PARTY_LICENSES.txt` 收录模块中每个第三方组件的许可证全文。

**已知缺口**
- 反编译、回编、签名 APK 需要 apktool、aapt2、zipalign、apksigner，手机系统不带；只有你自己装了（例如在 Termux 里）智能体才会用。
- 部分设备的系统网络策略会拦截 App 隐藏 WebView 的联网，搜索回退时智能体会改用 `fetch`。
- 已在测试机上用发布构建实测：冷启动、后台启动与空闲退出、内存、流式输出、拉出抽屉，测出的问题已修。尚未实测：熄屏一夜的耗电、键盘动画、翻长历史。
