# HarnessGeek 需求

状态：需求收集中。流程是先把需求提全，再删减调整，定好最终架构后开工。本文只记录需求，不代表实现顺序。
智能体视角的方案见 [agent.md](agent.md)。

## 1. 定位

- 一个只给 root 用户用的手机端 AI 智能体，以 Magisk / KernelSU / APatch 模块形式安装。
- 后端从 DroidBridge 0.5.9 复制而来，之后在本仓库独立演进；界面精简到 DeepSeek 官方手机客户端的程度。
- 主要用途：在手机上改文本和 Shell 脚本（含 Magisk 模块）、自动化操作手机、修改现有 APK。
- 与 DroidBridge 及其他同类工具不互斥，由用户自己选择。

## 2. 已定的边界

| 项目 | 决定 |
|---|---|
| 智能体循环 | 跑在 root 后台，App 只负责显示 |
| 可自定义项 | 只开放智能体和 skill |
| 第三方 MCP | 不支持；不开 MCP 端口，不要 ChatGPT 通道 |
| 模型协议 | OpenAI（Chat Completions，兼容 DeepSeek 等第三方）和 Anthropic |
| 权限和敏感操作确认 | 不做；保留前端 socket 只认 root 和本应用、密钥只存 root 可读目录 |
| Linux 环境 | 不装；不预装 Python、Node、git、JDK |
| 开源库 | 可以引入 |

## 3. 功能需求

### 3.1 改文本和 Shell 脚本

- 解释器：系统自带 sh，加上打包的 busybox。
- 文件读、写、精确编辑，搜索内容（ripgrep），查找文件（fd），root 身份执行命令。
- 对话可以绑定一个工作目录，智能体默认在其中工作。
- 智能体改过的文件在对话里显示为 diff。
- 每轮对话前，后台对将被修改的文件做快照，可一键撤销本轮改动（没有 git，由后台自己实现）。

### 3.2 自动化操作

- 沿用 DroidBridge 的自动化：定时、间隔、日历规则、事件触发，步骤含工具调用、条件、循环、延时、状态。
- 看屏（截图加控件树）、点按、滑动、输入、按键，按文字或控件 id 查找元素。
- 智能体可以直接创建、修改、启停、运行自动化，运行时不需要智能体或对话在线。
- 计划：后台用 root 创建受信任虚拟屏，在不占用用户屏幕的情况下操作 App。

### 3.3 修改现有 APK

- 流程：反编译、改 smali 或资源、回编、对齐、签名、安装。
- 工具：apktool、smali/baksmali、apksigner 编译为 dex，由 ART（root 下 `app_process`）运行；aapt2、zipalign 使用 arm64 原生版本。
- 签名：安装时生成 HarnessGeek 自己的签名密钥，也可以换成用户自己的密钥库。
- 安装：root 执行 `pm install`。
- 待验证：上述工具在不装 JDK 的情况下能否在真机上跑通；aapt2 和 zipalign 的 arm64 版本来源与许可证。

### 3.4 长时间任务

- 反编译、回编、下载等耗时操作在后台运行，实时显示日志，可以取消，完成后发通知。
- 沿用 DroidBridge 的任务机制（命令转为后台任务、任务列表、取消）。

### 3.5 联网

- fetch：抓取网页，HTML 转成 Markdown 交给模型。
- 搜索服务商做成 skill：一个服务商一个 skill（`SKILL.md` 加 curl 调 API 的脚本），用户装哪家用哪家。
- 没装任何搜索 skill 时，内置网页搜索兜底：抓取搜索引擎结果页解析，默认 Bing（国内可直连）。风险：页面结构变化或反爬会导致失效。

### 3.6 工具包

打包进模块 `bin/`，执行命令时加入 PATH，配一个内置 skill 说明用法。

| 工具 | 用途 | 来源 | 许可 |
|---|---|---|---|
| busybox | 补齐 toybox 缺的命令 | meefik 安卓版 | GPL-2.0 |
| 7-Zip | 压缩解压 | 官方 linux-arm64 | LGPL-2.1 + unRAR 限制 |
| ripgrep | 搜索内容 | aarch64 musl 静态版 | Unlicense/MIT |
| fd | 查找文件 | aarch64 musl 静态版 | MIT/Apache-2.0 |
| jq | 处理 JSON | 官方 linux-arm64 | MIT |
| curl | 网络请求 | stunnel/static-curl musl 版 | curl 许可 |
| aria2 | 多线程下载 | 官方 aarch64-linux-android | GPL-2.0 |
| sqlite3 | 读写数据库 | NDK 从源码编译 | 公有领域 |
| apktool、smali、baksmali、apksigner | 改 APK | 编译为 dex | Apache-2.0 / BSD |
| aapt2、zipalign | 改 APK | arm64 原生版，待定 | 待核实 |

- 待验证：musl 静态 curl 在安卓上读不到 `/etc/resolv.conf`，需由模块补上或调用时指定 DNS。
- GPL 二进制随模块分发，需在 `THIRD_PARTY_NOTICES.txt` 写明来源并提供源码获取方式。

## 4. 界面需求

精简程度对标 DeepSeek 官方手机客户端，但对话操作要齐全。

- 输入区：深度思考开关、切换模型、切换智能体、图片附件、文件附件。
- 生成中：流式输出、思考过程折叠、工具调用收成一行可展开、停止、中途插话（当前步骤完成后插入）。
- 每条消息：复制、重新生成（可换模型）、编辑后重发、导出为 Markdown。
- 智能体提问：对话中弹出问题和选项按钮，也可以直接打字回答。
- 会话：抽屉式列表，新建、重命名、删除、搜索。
- 设置：模型服务商（地址、密钥、模型）、智能体列表、skill 列表。
- 不做：语音输入、点赞点踩、对话分支树（编辑重发覆盖后续内容）。

## 5. 待定

- 模型服务商配置：是否支持多个服务商同时存在、按智能体指定模型。
- 上下文超长时的策略：截断旧工具结果，还是自动压缩成摘要。
- 内置 Bing 兜底的具体解析方式与失效时的表现。
- DroidBridge 继承来的网络抓包、注入是否保留。
- GitHub 仓库公开还是私有。
