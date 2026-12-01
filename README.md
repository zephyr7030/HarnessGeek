# HarnessGeek

**A root AI agent that lives on your Android phone.** It edits your scripts, drives your apps and patches APKs — running as root, in the background, with a chat UI as minimal as the DeepSeek app.

[简体中文](README.zh-CN.md)

> **Status: early development.** The agent core (model clients, session store, turn loop) is in place; daemon integration and the new UI are in progress. There is no release yet — star or watch the repo to follow along.

## Why

Phone AI apps can chat. HarnessGeek can *act*: it is a Magisk / KernelSU / APatch module whose root daemon runs the whole agent loop. The app is only a window onto it — kill the app and your agent keeps working.

- **Root, no permission prompts.** Built for people who root their phones. The agent runs as root and has no confirmation layer; it is told which areas are dangerous and decides itself when to ask you.
- **Runs in the background.** Long commands turn into background tasks, several conversations run in parallel, automations can start an agent run on a schedule or event, and screen operations queue up instead of fighting.
- **Your models.** OpenAI-compatible APIs (DeepSeek, OpenAI and others) and Anthropic. Thinking/reasoning is passed back the way each provider requires.
- **Customizable where it counts.** Agents are Markdown files with a front matter; skills follow the Agent Skills format (`SKILL.md`). Nothing else to configure.
- **Lean.** No Linux chroot, no Python or Node. Only a supervisor stays resident; everything else starts on demand.

## What it does

| | |
|---|---|
| **Scripts & text** | Read, write and precisely edit files anywhere on the device; every edit is recorded as a diff you can review. Shell and Magisk-module aware. |
| **Phone automation** | Observe the screen (UI tree + screenshot), tap, swipe, type, press keys, launch apps and intents; create and run automations with timers, calendar rules and event triggers. |
| **APK patching** | Decompile, edit smali or resources, rebuild, align, sign and install — on the phone, with no JDK. |
| **Web** | `fetch` turns pages into Markdown; search providers are skills, with an invisible-WebView Bing fallback. |
| **Network** | Inspect, diagnose, capture and inject packets. |

Bundled toolkit: busybox, 7-Zip, ripgrep, jq, curl, sqlite3, apktool (with smali/baksmali), apksigner, aapt2, zipalign.

## How it works

```
Magisk / KernelSU / APatch module
├─ supervisor (root, resident, only waits)
│    └─ starts on demand ─▶ harnessgeekd (root daemon, owns all state, exits when idle)
│                            ├─ agent: model clients, turn loop, context, sessions, diffs
│                            ├─ runtime tools: filesystem, command, visual, android,
│                            │                 automation, tasks, network
│                            └─ toolkit processes
│                                      ▲ abstract socket, both sides authenticate the peer
└─ App: chat UI only — shows and sends, holds no state
```

The design documents are in [`docs/`](docs): [requirements](docs/requirements.md), [the agent's view](docs/agent.md), [architecture](docs/architecture.md), [UI](docs/ui.md) (in Chinese).

## Requirements

- Rooted Android 13–17 (API 33–37), arm64-v8a
- Magisk, KernelSU or APatch
- An API key for an OpenAI-compatible service or Anthropic

## Building

```sh
# Rust backend (needs the Android NDK and cargo-ndk)
cd rust && cargo ndk -t arm64-v8a --platform 33 build --release
# App and module
./gradlew assembleStableMagiskModule
```

## Relationship to DroidBridge

HarnessGeek's backend started as a copy of [DroidBridge](https://github.com/zephyr7030/DroidBridge)'s root runtime and evolves on its own. The two do not conflict and can be installed side by side.

## License

[Apache-2.0](LICENSE). Bundled third-party tools keep their own licenses; see [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

If HarnessGeek is useful to you, you can [buy the developer a coffee on Ko-fi](https://ko-fi.com/zephyr7030).
