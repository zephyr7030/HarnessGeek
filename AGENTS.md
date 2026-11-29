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
- Bundle common open-source tools for the agent: busybox, 7-Zip, ripgrep, fd, jq, curl, aria2,
  sqlite3, and for APK modification apktool, smali/baksmali, apksigner (as dex run by ART), aapt2
  and zipalign; GPL binaries need notices and source offers.
- Several conversations may run at once; screen operations are queued so only one conversation
  operates the screen at a time.
- Requirements and the agent plan live in `docs/requirements.md` and `docs/agent.md`; they are drafts
  until the owner fixes the architecture.
- Background app operation is planned as a root trusted VirtualDisplay in the backend.

## Rules

- YAGNI. Reuse a correct existing implementation; prefer standard library and platform capability.
- Product, UI, permission, dependency, persistence and public-behavior choices belong to the owner:
  present them as plain options before building.
- Verify the narrowest surface first, then wider checks. Report only verified facts.
- Respond in Chinese.
