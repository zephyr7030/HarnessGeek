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
| 模型服务商 | 可以同时配置多个；生效顺序：界面为当前会话选的 > 智能体默认 > 全局默认 |
| 并行 | 多个对话可以同时运行；操作屏幕时排队，同一时刻只有一个对话在操作屏幕 |
| 权限和敏感操作确认 | 不做；保留前端 socket 只认 root 和本应用、密钥只存 root 可读目录 |
| Linux 环境 | 不装；不预装 Python、Node、git、JDK |
| 开源库 | 可以引入 |
| 网络抓包、注入 | 保留（继承自 DroidBridge） |
| 代码仓库 | GitHub 公开仓库 `zephyr7030/HarnessGeek`；模块通过 `updateJson` 检查更新 |

## 3. 功能需求

### 3.1 改文本和 Shell 脚本

- 解释器：系统自带 sh，加上打包的 busybox。
- 文件读、写、精确编辑，搜索内容（ripgrep），查找文件（fd），root 身份执行命令。
- 对话可以绑定一个工作目录，智能体默认在其中工作。
- diff 与撤销：一轮里 `filesystem` 工具第一次修改某个文件前，后台先备份原文件；界面显示这些文件的 diff，
  可一键撤销本轮改动。
- 范围限制：通过命令（`sed -i`、apktool、7zz 等）改动的文件不在 diff 和撤销范围内。

### 3.2 自动化操作

- 沿用 DroidBridge 的自动化：定时、间隔、日历规则、事件触发，步骤含工具调用、条件、循环、延时、状态。
- 新增「智能体」步骤：自动化可以用指定智能体和提示词启动一个对话，结果留在会话列表里，完成时发通知。
  这类运行不能向用户提问。
- 看屏（截图加控件树）、点按、滑动、输入、按键，按文字或控件 id 查找元素。
- 智能体可以直接创建、修改、启停、运行自动化，运行时不需要对话在线。
- 计划：后台用 root 创建受信任虚拟屏，在不占用用户屏幕的情况下操作 App。

### 3.3 修改现有 APK

- 流程：反编译、改 smali 或资源、回编、对齐、签名、安装。
- 工具：apktool、smali/baksmali、apksigner 编译为 dex，由 ART（root 下 `app_process`）运行；aapt2、zipalign 使用 arm64 原生版本。
- 签名：安装时生成 HarnessGeek 自己的签名密钥，也可以换成用户自己的密钥库。
- 安装：root 执行 `pm install`。
- 待验证：上述工具在不装 JDK 的情况下能否在真机上跑通；aapt2 和 zipalign 的 arm64 版本来源与许可证。

### 3.4 长时间任务与通知

- 命令带超时；运行超过一定秒数后，后台自动把它转成后台任务，智能体和界面都能继续看日志、取消。
- 沿用 DroidBridge 的任务机制（后台任务、任务列表、取消）。
- 任务完成、智能体提问、自动化触发的对话结束时发通知；点通知打开对应对话。
- 待验证：通知由后台唤起 App 组件来发，App 未运行时能否可靠送达。

### 3.5 联网

- fetch：抓取网页，HTML 转成 Markdown 交给模型。
- 搜索服务商做成 skill：一个服务商一个 skill（`SKILL.md` 加 curl 调 API 的脚本），用户装哪家用哪家。
- 没装任何搜索 skill 时，用系统浏览器内核兜底：后台请 App 在不可见的 WebView 里打开搜索引擎结果页，
  等页面渲染完再提取结果标题、链接和摘要，默认 Bing（国内可直连）。用真实浏览器内核比直接抓 HTML 更不容易被反爬拦截，
  但页面结构变化仍可能导致提取失效。
- 待验证：App 未在前台时由后台唤起、在不可见 WebView 里完成搜索是否可靠。

### 3.6 工具包

打包进模块 `bin/`，执行命令时加入 PATH，配一个内置 skill 说明用法。

| 工具 | 用途 | 来源 | 许可 |
|---|---|---|---|
| busybox | 补齐 toybox 缺的命令 | meefik 安卓版 | GPL-2.0 |
| 7-Zip | 压缩解压 | 官方 linux-arm64 | LGPL-2.1 + unRAR 限制 |
| ripgrep | 搜索内容 | aarch64 musl 静态版 | Unlicense/MIT |
| fd | 查找文件 | aarch64 musl 静态版 | MIT/Apache-2.0 |
| jq | 处理 JSON | 官方 linux-arm64 | MIT |
| curl | 网络请求 | NDK 从源码编译（使用系统域名解析） | curl 许可 |
| aria2 | 多线程下载 | 官方 aarch64-linux-android | GPL-2.0 |
| sqlite3 | 读写数据库 | NDK 从源码编译 | 公有领域 |
| apktool、smali、baksmali、apksigner | 改 APK | 编译为 dex | Apache-2.0 / BSD |
| aapt2、zipalign | 改 APK | arm64 原生版，待定 | 待核实 |

- GPL 二进制随模块分发，需在 `THIRD_PARTY_NOTICES.txt` 写明来源并提供源码获取方式。

## 4. 界面需求

精简程度对标 DeepSeek 官方手机客户端，但对话操作要齐全。

- 输入区：深度思考开关、切换模型、切换智能体、图片附件（当前模型不支持看图时置灰）、文件附件。
- 生成中：流式输出、思考过程折叠、工具调用收成一行可展开、停止、中途插话（当前步骤完成后插入）。
- 每条消息：复制、重新生成（可换模型）、编辑后重发、导出为 Markdown。
- 智能体提问：对话中弹出问题和选项按钮，也可以直接打字回答。
- 会话：抽屉式列表（显示运行中、等待回答状态），新建、重命名、删除、搜索、手动压缩。
- 设置：
  - 模型服务商：协议（OpenAI / Anthropic）、地址、密钥、模型列表；每个模型标明是否支持看图、深度思考如何开启。
  - 全局默认模型、生成摘要用的模型。
  - 上下文压缩阈值（清理旧工具结果、兜底摘要，见 agent.md §6）。
  - 旧截图保留天数（默认 7 天，到期从会话原文中删除截图，文字记录保留）。
  - 智能体列表、skill 列表。
- 不做：语音输入、点赞点踩、对话分支树（编辑重发覆盖后续内容）。

## 5. 真机验证

### 5.1 已验证（2026-11-29，测试机 PJE110，Android 17，KernelSU，SELinux enforcing）

- **apktool 3.0.3 可由 ART 运行**：jar 用 SDK 的 d8 转成 dex，和 jar 里的资源（`prebuilt/android-framework.jar` 等）
  打成一个 jar，`app_process` 启动。16MB 的 APK 反编译用时约 5 秒，smali、资源、清单齐全。
  必须加 `-Dos.name=Linux -Dsun.arch.data.model=64`（ART 下这两个属性为空，apktool 启动即崩溃），
  并设置 `HOME`、`-Duser.home`、`-Djava.io.tmpdir` 指向可写目录。
- **apksigner 可由 ART 运行**：校验和签名都正常，重签后 v2、v3 签名校验通过。
  使用 PKCS12 密钥库时必须加 `--ks-type PKCS12`（安卓默认密钥库类型与桌面 JDK 不同）。
- **musl 静态 curl 不能直接用**：安卓没有 `/etc/resolv.conf`，直接运行报「Could not resolve host」；
  在提供了 `resolv.conf` 的隔离环境里请求成功。

### 5.2 由验证得出的调整

- curl 改为用 NDK 编译、链接安卓系统 C 库，直接使用系统的域名解析（跟随私人 DNS、VPN 等系统设置），
  不再用 musl 静态版；与 sqlite3 同样处理。
- 回编 APK（`apktool b`）需要 arm64 原生 aapt2，本次未测；aapt2、zipalign 的来源（自行用 NDK 编译或可信的现成构建）待定。
- 教训：在这台设备上 `unshare -m` 不会自动把挂载设为私有，`/system` 是共享传播，隔离环境里的挂载会泄漏到全局。
  任何需要挂载隔离的实现，进入新命名空间后必须先执行 `mount --make-rprivate /`。

### 5.3 待验证

- aapt2、zipalign arm64 版本与 `apktool b` 回编。
- 后台唤起 App 发通知、在不可见 WebView 里搜索，App 不在前台时是否可靠（需要 App 原型）。
- DeepSeek 在用摘要替换旧轮次后（旧的带 `reasoning_content` 的消息整条移除）是否仍接受请求（需要 API Key），见 agent.md §6。
- R8 压缩后 App 运行是否正常（反射、序列化相关的保留规则）。

## 6. 产品包大小评估（2026-11-29）

「实测」为本仓库当前代码的构建结果；「估计」由各项目发布包的压缩大小推算，未实际打包。

### 6.1 当前代码（从 DroidBridge 继承，未优化）

| 部分 | 解压后 | 模块包内 | 来源 |
|---|---|---|---|
| 后台（harnessgeekd 21.0MB、supervisor 2.0MB、exec-guard 0.6MB、framework 辅助 0.1MB） | 23.7MB | 7.1MB | 实测 |
| App（未开 R8，dex 占 25.6MB） | 26.5MB | 约 26MB | 实测 |
| 合计 | 约 50MB | 约 33MB | 与 DroidBridge 0.5.9 模块包 32.8MB 一致 |

### 6.2 两项构建优化（实测）

| 优化 | 效果 |
|---|---|
| App 开启 R8（`isMinifyEnabled`、`isShrinkResources`） | APK 26.5MB → 3.8MB；只验证了构建通过，运行是否正常待验证 |
| Rust 发布配置加 `strip = "symbols"`、`lto = "fat"`、`codegen-units = 1` | 后台 23.5MB → 12.0MB，压缩后约 5.3MB |

后续删掉 MCP 端口、ChatGPT 通道会让后台再小一些，新增的智能体循环、模型客户端会让它变大，两者大致相抵。

### 6.3 工具包（估计）

| 工具 | 解压后 | 包内 | 依据 |
|---|---|---|---|
| busybox | 约 1.6MB | 约 0.8MB | 估计 |
| 7-Zip | 约 2.9MB | 约 1.4MB | 官方 tar.xz 1.3MB |
| ripgrep | 约 5.5MB | 约 2.0MB | 官方 tar.gz 2.0MB |
| fd | 约 4MB | 约 1.6MB | 官方 tar.gz 1.6MB |
| jq | 1.8MB | 约 0.8MB | 官方二进制 1.8MB |
| curl（NDK 编译，自带 TLS） | 约 2–5MB | 约 1–2MB | 估计；静态 musl 版为 10MB |
| aria2 | 约 6MB | 约 2.5MB | 官方安卓版 zip 2.5MB |
| sqlite3 | 约 1.5MB | 约 0.7MB | 估计 |
| apktool（ART 版 jar） | 5.3MB | 5.3MB | 实测；其中内置的 `android-framework.jar` 占 4.5MB |
| apksigner（dex） | 0.8MB | 约 0.4MB | 实测 |
| aapt2、zipalign | 约 5MB | 约 2MB | 估计，来源未定 |
| 合计 | 约 37–40MB | 约 18–19MB | |

可选瘦身：apktool 改用手机自带的 `/system/framework/framework-res.apk` 作为框架资源，去掉内置的 4.5MB
（待验证）；fd 可由 `rg --files` 和 busybox `find` 代替，aria2 可由 curl 和 `filesystem.download` 代替。

### 6.4 合计（做完 6.2 两项优化）

| | 模块包 | 安装后占用 |
|---|---|---|
| 后台 + App | 约 9MB | 约 16MB |
| 加完整工具包 | 约 27–28MB | 约 53–56MB |
| 加工具包并做完 6.3 的瘦身 | 约 20MB | 约 42MB |

安装后占用不含 App 首次运行后 ART 编译产生的文件和会话数据。
