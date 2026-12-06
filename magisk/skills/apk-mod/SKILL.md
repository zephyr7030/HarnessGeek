---
name: apk-mod
description: Inspect, modify, re-sign and install an APK; what the phone can do on its own and what needs apktool, aapt2, zipalign and apksigner.
---

# Work on an APK

Android ships none of apktool, aapt2, zipalign or apksigner. Find out early which of them you
have (see the system-tools skill: `command -v`, then Termux), and say before you start which
steps you can and cannot do.

## What works with Android's own commands

1. Locate it: `pm path PACKAGE` lists the installed APKs; more than one line means splits, and
   all of them belong together. Copy them into a separate working directory and never change
   the installed files.
2. Read about it: `dumpsys package PACKAGE` gives version, SDK levels, permissions, components
   and signing details; `unzip -l APK` lists its contents; `unzip -p APK PATH` reads one entry.
   `AndroidManifest.xml` and `resources.arsc` inside the APK are binary: do not try to decode
   them by hand.
3. Install a finished APK: `pm install -r APK`, or for splits `pm install-create`,
   `pm install-write` for each part and `pm install-commit`.

## What needs the APK tools

- Decode and rebuild resources or smali: `apktool d` / `apktool b` (apktool needs aapt2 to build).
- Align before signing: `zipalign -p -f 4 IN OUT`, check with `zipalign -c -p 4 OUT`.
- Sign and verify: `apksigner sign --ks KEYSTORE --out SIGNED ALIGNED`, then
  `apksigner verify --verbose --print-certs SIGNED`.

When one of them is missing, stop at that step: say which tool it needs and give the user the
choices (install it in Termux, or do the step on a computer and put the result back on the
phone). Do not download tools on your own.

## Rules

- Change only what the user asked for, on the copy, and build to a new file.
- Use the user's signing key when they have one; otherwise ask before creating a new key, and
  say where it is kept.
- A different signature cannot update the installed app: it must be uninstalled first, which
  deletes its data. Ask with ask_user before that.
- Install only when asked. Afterwards check the installed version and the behaviour the user
  wanted changed.
