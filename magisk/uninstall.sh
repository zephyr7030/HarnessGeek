#!/system/bin/sh
MODDIR=${0%/*}
MODID=${MODDIR##*/}

. "$MODDIR/stop.sh"

# Stop the supervisor first so it cannot respawn the daemon during teardown.
stop_module_binary harnessgeek-supervisor
stop_module_binary harnessgeekd

# Release any kernel wake lock left behind if the daemon was force-stopped.
case "$MODID" in
    harnessgeek|harnessgeek_debug)
        [ -w /sys/power/wake_unlock ] && printf 'harnessgeek_%s\n' "$MODID" > /sys/power/wake_unlock 2>/dev/null
        rm -rf "/data/adb/harnessgeek/$MODID"
        ;;
esac
PACKAGE=$(cat "$MODDIR/frontend.package" 2>/dev/null)
if [ -n "$PACKAGE" ]; then
    (
        (
            until [ "$(getprop sys.boot_completed)" = "1" ]; do sleep 2; done
            exec pm uninstall "$PACKAGE"
        ) </dev/null >/dev/null 2>&1 &
    )
fi
