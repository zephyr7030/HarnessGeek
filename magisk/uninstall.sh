#!/system/bin/sh
MODDIR=${0%/*}
MODID=${MODDIR##*/}

. "$MODDIR/stop.sh"

stop_backend

case "$MODID" in
    harnessgeek|harnessgeek_debug)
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
