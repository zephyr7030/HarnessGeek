# Changelog / 更新日志

## 0.2.3 — screen-operation edge glow, automation reliability & core hardening / 屏幕操作边缘流光、自动化体验修复与内核全面加固

### English

**New**
- **Foreground screen-operation overlay**: while the agent operates another app's screen, an Android 13+ AGSL `RuntimeShader` edge glow and a compact top task pill (status dot, task/step label, 1-tap Stop button, tap to jump back to the chat, horizontal swipe to tuck) appear in the foreground, automatically hiding for 2 VSync frames around `visual.observe` screenshots and filtering out of UI hierarchy dumps. `SYSTEM_ALERT_WINDOW` is granted automatically alongside notifications.
- **Automation takeover promotion**: once the user sends a message, interjection, or answer in an automation-started conversation, it automatically promotes into the normal time-grouped conversation list instead of remaining permanently under the Automations folder.

**Changed**
- Stopped, failed, and interrupted turns now keep earlier completed thinking/tool segments folded under `N steps done` (leaving only non-ok tools and the trailing stop step visible), skip whitespace-only assistant replies, and show `visual.interact` operations (e.g. `interact tap`) instead of observation UUIDs.
- Turn environment timestamps now use RFC3339 with seconds, and `# Environment` explicitly states the active agent name.
- Recorded the associated `session_id` in `AutomationExecutionSummary` and clamped automation element clicks to visible display bounds.

**Fixed**
- **Visual & `FLAG_SECURE` resilience**: `visual.aim` now matches controls structurally (ignoring volatile rotating search hints and full-screen XML hashes), oversized node text truncates cleanly, foreground package detection scans past `max_nodes`, paste supports up to 64 KiB, and `visual.observe` detects Android `FLAG_SECURE` windows so the model stops retrying black screenshots or altering device power settings.
- **Agent & provider state machine**: eliminated TOCTOU races in `chat.edit`/`chat.regenerate`, blocked `resume` on waiting/empty sessions, unified `Err` turn finalization (`close_open_calls` + `keep_unrun`), fixed compaction accounting for freshly cleared tool results, and hardened Anthropic/OpenAI/Gemini streaming, SSE EOF flush, HTTP-date validation, and cached `rustls` TLS config.
- **Tools, Magisk & build**: fixed `netlink` alignment underflow, recursive N-level union schema validation, `filesystem.read` `ESPIPE`/offset bounds, symlink/size-safe `filesystem.write` edits, `guard` `spawn_failed` isolation, artifact clock-skew/temp-file pruning, noisy `frontend_request` lifecycle log flooding, `update.sh` atomic staging, cross-platform `d8` builds, and bundled `deepseek-ai/chat-demo` MIT license text.

### 简体中文

**新增**
- **屏幕操作前景浮层**：智能体（含后台自动化）操作其他应用屏幕时，前台展示 Android 13+ AGSL `RuntimeShader` 边缘流光与顶部紧凑任务胶囊（呼吸状态点、任务与步骤提示、一键停止按钮、点击返回对话、横向拖动贴边收起）；`visual.observe` 截屏时自动同步隐藏两帧并从控件树过滤，确保模型看到的截图与控件树零污染；root 后台自动授予 `SYSTEM_ALERT_WINDOW` 权限。
- **自动化接管后恢复为普通对话**：用户在自动化发起的会话中发送消息、插话或回答后，该会话自动从「自动化」文件夹移出，恢复到按时间分组的普通对话列表。

**改进**
- 停止、中断或出错的轮次保留前面已成功完成的思考与工具折叠（仅展开失败/取消项与最后停住的一步），过滤纯空白助手回复，并让 `visual.interact` 摘要显示具体操作（如 `interact tap`）而非 `observation_id` UUID。
- 每轮设备环境时间改为带秒的 RFC3339 格式，`# Environment` 显式列出当前智能体名称；自动化执行摘要记录关联 `session_id`，并将元素点击裁剪到屏幕可见区域内。

**修复**
- **看屏与 `FLAG_SECURE` 容错**：`visual.aim` 改为按控件结构特征匹配（忽略轮播搜索词等动态文本及无节点整屏哈希），超长节点文本按 UTF-8 边界安全截断，跨过 `max_nodes` 追踪前台包名，文本粘贴上限提升至 64 KiB；`visual.observe` 自动识别 Android `FLAG_SECURE` 窗口并明确提示模型，避免在黑屏截图中死循环或修改系统常亮设置。
- **智能体状态机与三家模型流**：消除 `chat.edit`/`chat.regenerate` 竞态、禁止对等待回答/空会话执行 `resume`、统一异常收尾（关闭悬空调用并保留未执行插话）、修正刚清理工具结果的上下文容量估算，并加固 Anthropic/OpenAI/Gemini 流式解析、SSE EOF 冲刷、HTTP 日期校验与全局复用 `rustls` 配置。
- **工具、模块脚本与构建**：修复 `netlink` 对齐下溢、多层嵌套联合 schema 校验、`filesystem.read` 偏移/`ESPIPE` 边界与 `Edit` 防符号链接/超限防护、`guard` 启动失败不误锁命令、`artifacts` 时钟回拨与 `.part` 误删、抑制 `frontend_request` 高频心跳刷屏、`update.sh` 先暂存后替换、跨平台 `d8` 构建与补全 `deepseek-ai/chat-demo` MIT 许可原文。

## 0.2.2 — return to chat, redesigned settings & UI/backend hardening / 视觉自动回前台、设置页重排与全面加固

### English

**New**
- Added `visual.return_to_chat` and mapped built-in skills into tool descriptions so non-automated visual runs return cleanly to the chat screen before replying.
- Long-pressing a user message bubble opens a lightweight Material 3 action menu (Edit & resend / Copy) with automatic placement near the top edge.
- Added a dedicated **Storage** page in Settings and one-tap **Export diagnostics** / **Reset backend data** entries directly under **Data & diagnostics**.

**Changed**
- Redesigned Settings from scratch into 5 clean groups (**Models**, **Agents & Skills**, **Behavior & policy**, **Data & diagnostics**, **About**), removed the legacy duplicate About screen, separated parameter forms from immediate actions, and refined bilingual copy.
- Collapsed built-in skills in Settings → Skills into a single disabled system row; refined MD3 minimalism across the chat shell, input capsule hairline border, file picker navigation stack, and diff viewer.
- Horizontal scrolling inside wide tables and code blocks now only hands off to drawer/new-chat gestures at the scroll edges.

**Fixed**
- Eliminated the drawer/model-sheet close hitch and post-close touch freeze by moving swipe detectors to stationary hosts, releasing scrim/back interception immediately on close, and tightening settle springs.
- Fixed the landscape-keyboard-to-portrait rotation bug where the chat view floated mid-screen above an empty white gap.
- Hardened chat WebView timeline identity (`sessionEpoch`), touch-aware scroll follow, failed `ask_user` rendering, URL sanitization, and dark/WCAG AA contrast.
- Fixed cold-start reverse requests (notifications & WebView search) timing out when the App is not running, and hardened daemon IPC against abstract-socket hijacking and slow-client queue overflows.
- Hardened the in-app updater (HTTPS redirect checks, bounded manifest/ZIP reads, `apk_cert` bounds checks, failure persistence across reconnects, temp file cleanup) and supervisor alarm/log handling.

### 简体中文

**新增**
- 新增 `visual.return_to_chat` 动作并将内置 Skill 映射到工具描述中，非自动化视觉操作结束后可自动回到对话界面再输出最终回复。
- 长按用户消息气泡弹出轻量 Material 3 操作菜单（编辑后重发 / 复制），顶部区域自动向下翻转避免裁切。
- 设置页新增独立的「存储空间」子页（不带保存按钮），并在「数据与诊断」分组直接提供「导出诊断信息」与「重置后台数据」入口。

**改进**
- 从零重排设置页为 5 个清晰分组（模型、智能体与 Skill、行为与策略、数据与诊断、关于），移除旧项目残留的重复关于页与重复开源许可入口，参数表单与即时维护动作彻底分离，并统一中英文文案。
- 设置 → Skill 中将内置 Skill 收拢为一条不可操作的灰色「系统 Skill」项；优化全局 Material 3 极简视觉、输入框 1dp 细描边、文件选择器返回栈与 diff 视图体验。
- 宽表格与代码块横向滚动改为边缘透传，不再与抽屉/左滑开新对话手势冲突。

**修复**
- 修复左滑关闭对话列表（抽屉）与模型面板末尾卡顿及动画结束后长时间断触的问题：手势移至静止容器、收起开始即释放遮罩拦截并收紧回弹弹簧。
- 修复横屏打开键盘后切回竖屏导致对话与输入区悬浮在屏幕中段、下方留白的问题。
- 加固对话 WebView 单时间线渲染、`sessionEpoch` 会话隔离、触摸滚动跟随、失败 `ask_user` 展示、链接安全校验及深色/对比度样式。
- 修复 App 未运行时反向请求（通知与内置搜索）冷启动超时的问题，加固抽象 socket 防占坑/防自旋及慢客户端满队立即断连。
- 加固应用内更新器（每跳 HTTPS 重定向校验、清单与 ZIP 解压限长、`apk_cert` 越界防护、重启失败原因保留、失败清理残片）与 supervisor 闹钟转发和日志写入恢复。

## 0.2.1 — quicker screen work, smoother motion / 屏幕操作更快，动效更顺

### English

**New**
- The agent reads a screen as one short line per control it can name or act on, and taps a control by its number. Controls scrolled out of view are left out. On the test phone a calculator task took 9 model rounds instead of 20.
- A screenshot comes only when the controls say little about the screen: a Settings task sent none instead of eight.
- Several screen actions can go in one reply (the keys of a keypad, for example); they run in order and stop at the first that fails.

**Changed**
- Motion follows one system across the app: pages, panels, rows and buttons share the same timings and curves, and a swipe you let go of finishes at the speed of your finger. Expanding rows, new rows and the jump-to-latest button animate.
- A long command output is kept whole in a file, up to 64 MiB per stream, and the result shows its real beginning and end. The command option `max_output_bytes` is gone; automations that set it keep working.
- Stopping a turn no longer starts another one. Messages you sent during the turn that it had not taken yet stay in the conversation and reach the model with your next message.

**Fixed**
- A download that may not overwrite no longer replaces a file that appeared while it ran, and an exact edit no longer overwrites a change made to the file after it was read.
- Stopping an automation also stops the command or download it was waiting for. An automation's element step stops promptly when cancelled or out of time, and types only into the app it looked at.
- A reply regenerated with another model keeps that model when you answer its question or retry.
- A summary cut off by the model's output limit no longer replaces the conversation, and one very long message no longer makes a summary request too large.
- Editing is offered only for messages that can be edited.
- Settings → Run shows the runtime cache, screenshots taken by tools are removed after a day, and clearing attachments also removes uploads the app gave up.
- After an in-app update the backend's wake lock is released, so the phone can sleep.
- The output store 0.1 left behind in the data folder is removed.

### 简体中文

**新增**
- 智能体读屏幕时，每个能指名或操作的控件只占一行，点按时直接用控件编号；滚出屏幕的控件不再列出。在测试机上，一个计算器任务从 20 轮模型请求降到 9 轮。
- 只有控件说明不了屏幕时才附截图：一个设置任务从 8 张截图降到 0 张。
- 一个回复里可以连发多个屏幕操作（例如依次按键盘上的键），按顺序执行，遇到失败就停。

**改进**
- 全 App 使用同一套动效：页面、面板、列表行、按钮的时长和曲线一致，松手后的滑动按手指速度收尾；展开的行、新出现的行和「回到最新」按钮都有过渡。
- 命令的长输出完整保存到文件（每个流最多 64MiB），结果里给出真正的开头和结尾。去掉了命令参数 `max_output_bytes`，设置过它的自动化照常运行。
- 停止一轮不会再开始新的一轮：这一轮里发出、还没被取走的消息留在对话里，随下一条消息一起交给模型。

**修复**
- 不允许覆盖的下载，不再覆盖下载期间新出现的文件；精确编辑不再覆盖读取之后别处对文件的修改。
- 停止自动化时，它正在等待的命令或下载也一起停止；自动化的元素查找步骤被取消或超时后及时停下，输入文字只会进入它看到的那个应用。
- 换模型重新生成的回复，在回答提问或重试时继续使用新模型。
- 因模型输出上限被截断的摘要不再替换对话；单条很长的消息不再让摘要请求过大。
- 只有能编辑的消息才提供编辑。
- 「设置 → 运行」能显示运行缓存的占用；工具截的图一天后删除；清理附件时一并清掉 App 放弃的上传。
- 应用内更新后会释放后台的唤醒锁，手机可以正常休眠。
- 删除 0.1 留在数据目录里的旧输出存储。

## 0.2.0 — a leaner backend / 更精简的后台

### English

**New**
- The package list and package details give each app's name as your launcher shows it, so the agent no longer guesses apps from package names.
- While a turn runs, finished thinking and the tool calls next to it fold into one "N steps done" row, as OpenCode does; the thinking and the tool still in progress stay in view.
- Export diagnostics: from the page shown when the backend does not start, and from Settings → Run. It saves the app and module versions, the backend's status or why it did not start, and the backend's recent log. It holds no keys and no conversation content.
- Settings → Run can reset the backend data (automations and task history); conversations and settings stay.

**Changed**
- Conversation titles come from your first message alone, so an English conversation gets an English title.
- The backend was rewritten as one program with far less code (about 40% less across the product) and no change in what the agent can do. `harnessgeekd` went from 13.5 MB to 7.5 MB and the module from 8.6 MB to 6.1 MB.
- Time zones come from Android's own time zone data, and calendar rules are worked out by the backend itself.
- The agent and automations take turns on the screen in the order they asked for it.

**Fixed**
- When the backend cannot save a change (a full disk, for example), it says so instead of reporting success.
- A stopped command no longer leaves processes behind when the stop arrives at the wrong moment.

**Notes**
- The first start of 0.2.0 moves your automations over from 0.1.x. The task history of 0.1.x is not carried over. Conversations and settings stay as they are.
- From 0.1.1, update in Settings. From 0.1.0, update through your root manager and reboot once.

### 简体中文

**新增**
- 包列表和包详情会给出应用名（和桌面上显示的一样），智能体不用再凭包名猜是哪个应用。
- 运行中，已经结束的思考和相邻的工具调用合成一行「已完成 N 项」（和 OpenCode 一样）；正在进行的思考和工具仍然单独显示。
- 导出诊断信息：后台未能启动的页面和「设置 → 运行」里都有入口。导出 App 和模块版本、后台状态或未能启动的原因、后台最近的日志；不含密钥和对话内容。
- 「设置 → 运行」可以重置后台数据（自动化和任务记录），对话和设置不受影响。

**改进**
- 对话标题只按第一条消息来起，英文对话会得到英文标题。
- 后台重写成一个程序，代码量大幅减少（整个产品约少 40%），智能体能做的事不变。`harnessgeekd` 从 13.5MB 降到 7.5MB，模块从 8.6MB 降到 6.1MB。
- 时区改用 Android 自带的时区数据，日历规则由后台自己计算。
- 智能体和自动化按申请顺序轮流使用屏幕。

**修复**
- 后台存不下改动时（例如存储已满）会报错，不再显示成功。
- 停止命令时，如果正好碰上某个时机，不再留下残余进程。

**说明**
- 0.2.0 第一次启动时会迁入 0.1.x 的自动化；0.1.x 的任务记录不迁入；对话和设置保持不变。
- 从 0.1.1 升级：在设置里更新。从 0.1.0 升级：用 root 管理器更新并重启一次。

## 0.1.1 — in-app updates / 应用内更新

### English

**New**
- Updates from inside the app, with no phone reboot. When a new version is out, a dot appears on Settings in the drawer, and Settings → About offers the update with its changelog. Nothing downloads until you tap it. Before anything is installed, the download is checked against the release's SHA-256, its version and the app's signing certificate. If a conversation, task or automation is running, the update waits for it to finish; "Update now" skips the wait after a confirmation. Your root manager installs the module as usual, then the running module, the app and the backend switch to the new version on the spot and the app opens again. On the test phone this took about 9 seconds.
- Your root manager still offers updates from the module's update link.

**Fixed**
- The conversation and the input move with the keyboard as one piece, without jumps.
- A short conversation sits right above the input instead of at the top of the page, and moves up with the input as the input grows.
- A tap anywhere on the input's band opens the keyboard, and the input capsule is taller.

**Notes**
- Coming from 0.1.0, update through your root manager and reboot once. In-app updates work from 0.1.1 on.
- In-app updates were verified on KernelSU. Magisk and APatch use their own install commands, which have not been run on a device yet.

### 简体中文

**新增**
- 在 App 里更新，不用重启手机。有新版本时，抽屉里「设置」旁会出现小红点，在「设置 → 关于」里可以查看更新内容并更新。点了才开始下载；安装前核对发布包的 SHA-256、版本号和 App 签名证书。有对话、任务或自动化在运行时，会等它们结束再装；「立即更新」确认后可以不等。root 管理器照常安装模块，随后正在运行的模块、App 和后台当场换成新版本，并重新打开 App。在测试机上约 9 秒。
- root 管理器仍会按模块里的更新地址提示新版本。

**修复**
- 对话和输入框随键盘一起移动，不再跳动。
- 较短的对话贴在输入框上方，而不是停在页面顶部；输入框变高时，对话跟着一起上移。
- 点输入框所在横条的任何位置都能弹出键盘，输入框也更高了。

**说明**
- 从 0.1.0 升级，需要在 root 管理器里更新并重启一次；从 0.1.1 起可以在 App 里更新。
- 应用内更新在 KernelSU 上验证过；Magisk 和 APatch 各用自己的安装命令，尚未在真机上跑过。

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
