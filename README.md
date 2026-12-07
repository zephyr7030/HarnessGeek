# HarnessGeek

**A root AI agent that lives on your Android phone.** It edits your scripts, drives your apps and works on APKs — running as root, in the background, with a chat UI as minimal as the DeepSeek app.

[简体中文](README.zh-CN.md)

> **Status: 0.1.0, first release.** See the [changelog](CHANGELOG.md) for what is in it and what is still missing.

<p align="center"><img src="design/brand/poster.en.png" alt="HarnessGeek poster: the skills page, an agent reading the screen and running root commands, and a conversation that starts another conversation in the background" width="600"></p>

## Why

Phone AI apps can chat. HarnessGeek can *act*: it is a Magisk / KernelSU / APatch module whose root daemon runs the whole agent loop. The app is only a window onto it — leave the app or lock the screen and your agent keeps working.

- **Root, no permission prompts.** Built for people who root their phones. The agent runs as root and has no confirmation layer; it is told which areas are dangerous and decides itself when to ask you.
- **Runs in the background.** Long commands turn into background tasks, several conversations run in parallel and can start each other, automations start an agent run on a schedule or an event, and screen operations queue up instead of fighting.
- **Your models.** OpenAI-compatible APIs (DeepSeek, OpenAI and others) and Anthropic. Thinking/reasoning is passed back the way each provider requires.
- **Customizable where it counts.** Agents are Markdown files with a front matter; skills follow the Agent Skills format (`SKILL.md`). Nothing else to configure.
- **Lean.** No Linux chroot, no Python or Node. When idle, only a small supervisor stays and waits, with no wake lock; everything else starts on demand.

## What it does

| | |
|---|---|
| **Scripts & text** | Read, write and precisely edit files anywhere on the device; every edit is shown to you as a diff. Shell and Magisk-module aware. |
| **Phone automation** | Observe the screen (UI tree + screenshot), tap, swipe, type, press keys, launch apps and intents; create and run automations with timers, calendar rules and event triggers. |
| **APKs** | Find, inspect and install APKs with Android's own tools; for decompiling, rebuilding and signing it uses apktool, aapt2, zipalign and apksigner when the phone has them (for example from Termux) and says what is missing when it does not. |
| **Web** | `fetch` turns pages into Markdown; search providers are skills, with an invisible-WebView Bing fallback. |
| **Network** | Interfaces and routes, connectivity diagnosis (DNS, TCP, TLS, route), packet capture and injection. |

No toolkit is bundled: the agent uses the commands the phone already has (toybox, Android's own commands, your root manager's busybox), and a built-in skill tells it what to use instead of ripgrep, jq, 7-Zip, curl or sqlite3, and what to do when a tool is missing.

## Install

You need:

- a rooted phone on Android 13–17 (API 33–37), arm64-v8a;
- Magisk, KernelSU or APatch;
- an API key for an OpenAI-compatible service or Anthropic.

Then:

1. Download `harnessgeek-stable-magisk.zip` from the [latest release](https://github.com/zephyr7030/HarnessGeek/releases/latest).
2. Install it as a module in Magisk, KernelSU or APatch, and reboot. The module installs the app (**HG** on the home screen) itself.
3. Open the app, add a model provider in Settings, and start a conversation.

Your root manager offers updates from the module's update link. Removing the module removes the app and all HarnessGeek data under `/data/adb/harnessgeek/`.

**Be careful what you ask for.** The agent runs as root without asking for each step. It is told which areas are dangerous (flashing, system partitions, `/data/adb`, `/data/system`, bulk deletion and so on) and decides there whether to ask you first, but a model can still be wrong. Keep backups of what you cannot lose.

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

The design documents are in [`docs/`](docs): [requirements](docs/requirements.md), [the agent's view](docs/agent.md), [architecture](docs/architecture.md), [UI](docs/ui.md) (in Chinese).

## Building

Needs JDK 17+, the Android SDK with NDK 29.0.14206865, Rust (the toolchain is pinned in `rust/rust-toolchain.toml`) with `cargo-ndk`, Node 24 and Python 3. Gradle builds the Rust backend and the chat page itself:

```sh
./gradlew assembleStableMagiskModule
```

The module is written to `app/build/outputs/magisk/`.

## Relationship to DroidBridge

HarnessGeek's backend started as a copy of [DroidBridge](https://github.com/zephyr7030/DroidBridge)'s root runtime and evolves on its own. The two do not conflict and can be installed side by side.

## License

[Apache-2.0](LICENSE). Third-party components keep their own licenses; see [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt), and `THIRD_PARTY_LICENSES.txt` inside the module for the full texts.

If HarnessGeek is useful to you, you can [buy the developer a coffee on Ko-fi](https://ko-fi.com/zephyr7030).
