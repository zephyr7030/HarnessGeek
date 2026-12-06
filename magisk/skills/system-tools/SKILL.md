---
name: system-tools
description: >
  What to use on this phone instead of ripgrep, jq, 7-Zip, curl or sqlite3, where to find
  busybox and Termux commands, what to do when a tool is missing, and one-line answers to common
  phone questions (app sizes, battery, storage, network, crashes). Load before using any command
  that is not plainly part of Android.
---

# Commands on this phone

HarnessGeek ships no command-line tools. Commands run as root with the system PATH:
toybox (`toybox` prints its applets) and Android's own commands (`dumpsys`, `cmd`, `pm`, `am`,
`settings`, `content`, `getprop`, `logcat`, `ip`, `ping`). Check anything else with
`command -v NAME` before relying on it.

## Busybox from the root manager

The root manager ships a busybox. Call it by full path; it is not on PATH:

    for b in /data/adb/magisk/busybox /data/adb/ksu/bin/busybox /data/adb/ap/bin/busybox; do [ -x "$b" ] && echo "$b"; done

Then run `BUSYBOX APPLET ARGS`; `BUSYBOX --list` names the applets it has.

## Termux, when installed

Termux keeps its commands in `/data/data/com.termux/files/usr/bin`. Check there with `ls` before
saying a tool is missing. Run them with Termux's environment:

    T=/data/data/com.termux/files/usr
    PATH="$T/bin:$PATH" LD_LIBRARY_PATH="$T/lib" HOME=/data/data/com.termux/files/home TMPDIR=/data/local/tmp COMMAND ARGS

Write outputs outside Termux's directories: files created there as root would be root's and
Termux could no longer change them.

## Instead of common tools

| Tool | Use instead |
|---|---|
| ripgrep (`rg`) | `grep -rn PATTERN DIR`; `find DIR -name '*.ext' -exec grep -n PATTERN {} +` to limit file types; `find DIR -name PATTERN` to find files |
| `jq` | read the JSON with the filesystem tool and work it out yourself; for a huge file, cut out the part you need with `grep -o` or `sed -n` first |
| 7-Zip (`7z`) | `unzip -l` / `unzip -o FILE -d DIR`, `tar -xzf`, `gzip -d`; to pack, `tar -czf`. There is no `zip`, `xz`, 7z or rar on stock Android |
| `curl`, `wget` | the `fetch` tool for pages, `filesystem.download` for files; some systems (LineageOS) have `/system/bin/curl` |
| `sqlite3` | some systems (userdebug builds, LineageOS) have `/system/bin/sqlite3`. Otherwise: settings with `settings list/get/put system|secure|global`; contacts, SMS, call log and media through `content query --uri content://...` (for example `content://sms/inbox`, `content://call_log/calls`). An app's private database cannot be read without sqlite3 |

## When a tool is missing

1. Say which step cannot be done and why, in one or two sentences, and what you could still do
   without it.
2. Give the user the choices: install it in Termux (`pkg install ripgrep`, `jq`, `p7zip`, `curl`
   or `sqlite`), install it another way they prefer, or do that step on a computer.
3. Do not download or install executables on your own. If the user asks you to, take an official
   release, check its published checksum, keep it under `/data/local/tmp`, and say where it is.

## Common questions, one command each

Largest apps (APK + data in MB; the system refreshes these figures about daily):

    dumpsys diskstats | awk -F'[][]' '/^Package Names/{n=split($2,p,",")} /^App Sizes/{split($2,a,",")} /^App Data Sizes/{split($2,d,",")} END{for(i=1;i<=n;i++){gsub(/"/,"",p[i]); printf "%d MB %s\n",(a[i]+d[i])/1048576,p[i]}}' | sort -rn | head

Recently installed apps:

    for p in $(pm list packages -3 | cut -d: -f2); do echo "$(dumpsys package "$p" 2>/dev/null | grep -m1 firstInstallTime | cut -d= -f2) $p"; done | sort -r | head

- One app's version, install and update time: `dumpsys package PKG | grep -E 'versionName|firstInstallTime|lastUpdateTime'`
- One app's granted permissions: `dumpsys package PKG | grep 'granted=true'`
- Is an app installed: `pm path PKG` (no output: not installed)
- Free storage: `df -h /data`
- Battery level, charging, temperature (tenths of °C): `dumpsys battery`
- Temperatures: `dumpsys thermalservice | grep -A12 'Current temperatures'`
- Chip: `getprop ro.soc.model; getprop ro.board.platform`
- Wi-Fi name and signal: `cmd wifi status`
- Connectivity: `ping -c 3 223.5.5.5; ping -c 3 www.baidu.com`
- Brightness (0 to 1): `cmd display get-brightness`; set it with `cmd display set-brightness 0.5`
- Do not disturb: `cmd notification set_dnd on` (or `off`, `priority`); the state is `settings get global zen_mode` (0 is off)
- Recent crashes: `logcat -d -b crash -t 50`
- Recent errors: `logcat -d -t 300 '*:E'`
- Processes by memory: `dumpsys meminfo | sed -n '/Total PSS by process/,/Total PSS by OOM/p' | head -20`

App labels (display names) are not available from shell commands: give package names.
