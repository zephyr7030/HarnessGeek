# HarnessGeek

A root-only on-device AI agent for Android, shipped as a Magisk / KernelSU / APatch module. The
backend was copied from DroidBridge (private `f52fbe7`, release 0.5.9) and evolves here on its own;
DroidBridge fixes are not synced automatically.

## Product decisions (owner, 2026-11-29)

- The agent loop runs in the root backend; the App is a minimal chat view at the level of the
  official DeepSeek mobile app.
- Only agents and skills are user-customizable. No third-party MCP client, no MCP port, no ChatGPT
  tunnel.
- Model protocols: OpenAI and Anthropic.
- No permission or sensitive-operation confirmation layer. The frontend socket's root/package peer
  checks and root-only secret storage stay.
- Not mutually exclusive with DroidBridge or similar tools; every runtime-visible name differs
  (package `com.harnessgeek`, module id `harnessgeek`, data dir `/data/adb/harnessgeek/`).
- Bundle common open-source tools (7-Zip, ripgrep, fd, jq, curl, aria2, busybox, sqlite3) for the
  agent; GPL binaries need notices and source offers.
- Background app operation is planned as a root trusted VirtualDisplay in the backend.

## Rules

- YAGNI. Reuse a correct existing implementation; prefer standard library and platform capability.
- Product, UI, permission, dependency, persistence and public-behavior choices belong to the owner:
  present them as plain options before building.
- Verify the narrowest surface first, then wider checks. Report only verified facts.
- Respond in Chinese.
