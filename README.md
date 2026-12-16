<p align="center">
  <img src="design/brand/icon.png" alt="HarnessGeek icon" width="120">
</p>

<h1 align="center">HarnessGeek</h1>

<p align="center">
  <b>A root AI agent for Android, minimal to the point of obsession.</b><br>
  Tiny: idle, it is a single process with negligible power draw.<br>
  Complete: it can always be woken, and runs automations on many kinds of triggers.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
  <img alt="Android 13–17" src="https://img.shields.io/badge/Android-13%E2%80%9317-3DDC84">
  <img alt="arm64-v8a" src="https://img.shields.io/badge/ABI-arm64--v8a-lightgrey">
  <img alt="Magisk, KernelSU, APatch" src="https://img.shields.io/badge/root-Magisk%20%7C%20KernelSU%20%7C%20APatch-orange">
  <a href="https://github.com/zephyr7030/HarnessGeek/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/zephyr7030/HarnessGeek"></a>
  <a href="https://github.com/zephyr7030/HarnessGeek/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/zephyr7030/HarnessGeek/total?label=downloads"></a>
  <a href="https://ko-fi.com/zephyr7030"><img alt="Support on Ko-fi" src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=kofi&logoColor=white"></a>
</p>

<p align="center">
  <b>English</b> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img src="design/brand/poster.en.png" alt="HarnessGeek: the skills page, an agent reading the screen and running root commands, and a conversation that starts another one in the background" width="800">
</p>

## Why HarnessGeek

- **It acts, not just chats.** The whole agent loop runs in a root daemon on the phone. The app is
  only a window onto it: switch apps or lock the screen and the agent keeps working.
- **Root, without permission prompts.** Built for people who root their phones. The agent knows
  which areas are dangerous and decides itself when to ask you first.
- **Built to sit idle.** When nothing runs, one small supervisor waits: 3.4 MB of memory and
  0.4 s of CPU over a 14-hour night on our test phone, with no wake lock. Everything else starts on
  demand and exits when idle.
- **Your models.** OpenAI-compatible services (DeepSeek, OpenAI and others), Anthropic and Gemini, with
  each provider's thinking passed back the way it requires.
- **Open where it counts.** Agents are Markdown files; skills follow the Agent Skills format
  (`SKILL.md`). No Linux chroot, no Python or Node: a native Rust backend.

## What the agent can do

| Tool | What it covers |
|---|---|
| `filesystem` | Files anywhere on the device as root: inspect, read, write and edit (every edit shown to you as a diff), move, copy, delete, download |
| `command` | Shell commands as root; long ones turn into background tasks |
| `visual` | Observe the screen (UI tree and screenshot), tap, long-press, swipe, type, press keys, return to chat |
| `android` | Packages, launching apps and activities, intents, clipboard, notifications |
| `automation` | Automations that run without a conversation (see below) |
| `task_control` | List, inspect and cancel background tasks |
| `network` | Interfaces and routes, connectivity diagnosis (DNS, TCP, TLS, route), packet capture and injection |
| `fetch` · `web_search` | Web pages as Markdown; search through a search skill, or a hidden-WebView Bing fallback |
| `session` | Start other conversations, wait for their result, read, rename, compact, stop or delete them |
| `ask_user` | Ask you a question with options and wait for the answer |
| `skill` | Load a skill when a task needs it |

No toolkit is bundled: the agent uses the commands the phone already has (toybox, Android's own
commands, your root manager's busybox), and the built-in `system-tools` skill tells it what to use
instead of ripgrep, jq, 7-Zip, curl or sqlite3, and what to do when a tool is missing.

## Automation

Ask once and the phone keeps doing it. Automations are saved on the device and run without an open
conversation.

| | |
|---|---|
| **Triggers** | a point in time · every N minutes (1 minute to 30 days) · calendar rules (RRULE, with a time zone) · events: backend started, default network changed |
| **Steps** | tool calls · conditions · loops · delays · an `agent` step that starts a whole agent conversation |
| **Runs** | each run is a background task you can list, inspect and cancel; the supervisor wakes the phone for due runs |

## Built-in skills

| Skill | For |
|---|---|
| `system-tools` | What to use on this phone instead of common desktop tools, and one-line answers to common phone questions |
| `ui-operation` | Operating an app's screen and checking that it changed as intended |
| `automation` | Building and verifying automations |
| `magisk-module` | Inspecting and editing Magisk-compatible modules |
| `apk-mod` | Inspecting, modifying, re-signing and installing APKs |
| `harnessgeek-config` | Writing your own agents and skills |

## Requirements

- A rooted phone on Android 13 to 17 (API 33–37), **arm64-v8a**.
- [Magisk](https://github.com/topjohnwu/Magisk), [KernelSU](https://github.com/tiann/KernelSU) or
  [APatch](https://github.com/bmax121/APatch).
- An API key for an OpenAI-compatible service, Anthropic or Gemini.

## Install

1. Download `harnessgeek-stable-magisk.zip` from the
   [latest release](https://github.com/zephyr7030/HarnessGeek/releases/latest).
2. Install it as a module in Magisk, KernelSU or APatch, and reboot. The module installs the app
   (**HG** on the home screen) itself.
3. Open the app, add a model provider in Settings, and start a conversation.

From 0.1.1 on, Settings offers new versions and installs them without a reboot; your root manager
also offers them from the module's update link. Removing the module removes the app and all
HarnessGeek data under `/data/adb/harnessgeek/`.

## Screenshots

| Skills | Screen diagnosis | Background sessions |
|---|---|---|
| <img src="design/brand/shots/en/skills.png" width="240"> | <img src="design/brand/shots/en/steps.png" width="240"> | <img src="design/brand/shots/en/spawn.png" width="240"> |

## Security and privacy

- **The agent runs as root and does not ask before each step.** It is told which areas are
  dangerous (flashing, system partitions, `/data/adb`, `/data/system`, bulk deletion and so on) and
  decides there whether to ask you first, but a model can still be wrong. Keep backups of what you
  cannot lose.
- HarnessGeek has no server of its own and sends no telemetry. It talks only to the model providers
  you add, the pages the agent fetches, and Bing when it searches without a search skill.
- Model requests use TLS with a built-in WebPKI root store. API keys stay in HarnessGeek's data
  directory, readable by root only.
- The app and the daemon talk over an abstract socket on which each side authenticates the other.

## How it works

```
Magisk / KernelSU / APatch module
├─ supervisor (root, resident, only waits)
│    └─ starts on demand ─▶ harnessgeekd (root daemon, owns all state, exits when idle)
│                            ├─ agent: model clients, turn loop, context, sessions, diffs
│                            └─ runtime tools: filesystem, command, visual, android,
│                                              automation, tasks, network
│                                      ▲ abstract socket, both sides authenticate the peer
└─ App: chat UI only — shows and sends, holds no state
```

The design documents are in [`docs/`](docs): [requirements](docs/requirements.md),
[the agent's view](docs/agent.md), [architecture](docs/architecture.md), [UI](docs/ui.md) (in Chinese).

## Build from source

Needs JDK 17+, the Android SDK with NDK 29.0.14206865, Rust (pinned in `rust/rust-toolchain.toml`)
with `cargo-ndk`, Node 24 and Python 3. Gradle builds the Rust backend and the chat page itself:

```sh
./gradlew assembleStableMagiskModule
```

The module is written to `app/build/outputs/magisk/`.

## Relationship to DroidBridge

HarnessGeek's backend started as a copy of [DroidBridge](https://github.com/zephyr7030/DroidBridge)'s
root runtime and evolves on its own. DroidBridge lets agents elsewhere (ChatGPT, agents on a
computer) operate the phone; HarnessGeek is the agent itself, on the phone. The two can be installed
side by side.

## Support the project

HarnessGeek is built and maintained in spare time. If it is useful to you, you can support it on
[Ko-fi](https://ko-fi.com/zephyr7030). Bugs and device reports are welcome as
[GitHub issues](https://github.com/zephyr7030/HarnessGeek/issues).

## License

HarnessGeek is licensed under the [Apache License 2.0](LICENSE). Third-party components keep their
own licenses; see [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt), and `THIRD_PARTY_LICENSES.txt`
inside the module for the full texts.

HarnessGeek is an independent project and is not affiliated with or endorsed by DeepSeek, OpenAI,
Anthropic, Magisk, KernelSU or APatch. Product names are trademarks of their respective owners.
