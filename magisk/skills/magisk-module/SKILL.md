---
name: magisk-module
description: Inspect or edit an authorized Magisk-compatible module and check its layout, scripts, and installation behavior.
---

# Module maintenance

- Read the existing `module.prop`, entry scripts, and install layout first. Preserve the module id and versioning source. System overlays belong under the module's `system/` tree. Use paths relative to the module from its own scripts, for example `MODDIR=${0%/*}` in a boot script.
- `customize.sh` runs during module installation. Use it for installation-time decisions and supported permission helpers. `service.sh` runs during the late-start boot stage. Keep the work appropriate to that stage and avoid holding up unrelated boot work.
- Use POSIX sh that both Android's mksh and BusyBox ash run (Magisk runs installer scripts in BusyBox ash; other managers and boot stages may use mksh). Quote paths, avoid Bash arrays and process substitution, and use explicit exit checks for writes and commands whose result matters. Run `sh -n` on changed scripts and verify the archive includes the intended files at its root.
- Keep ownership, modes, and SELinux labels appropriate to the existing module and files. Treat changes to the live module directory and its startup scripts as high-risk under the base instructions.
- Explain which changes require a reboot. Install or reboot only as requested. After boot, check module activation, service state, and the behavior that changed.

See the [Magisk developer guide](https://topjohnwu.github.io/Magisk/guides.html) for the complete installer and boot conventions.
