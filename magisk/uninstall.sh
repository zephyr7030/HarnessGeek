#!/system/bin/sh
MODDIR=${0%/*}
MODID=${MODDIR##*/}

stop_module_binary() {
    name="$1"
    target="$MODDIR/bin/$name"
    matched=""
    for pid in $(pidof "$name" 2>/dev/null); do
        exe=$(readlink "/proc/$pid/exe" 2>/dev/null)
        case "$exe" in
            "$target"|"$target (deleted)")
                kill "$pid" 2>/dev/null
                matched="$matched $pid"
                ;;
        esac
    done
    [ -n "$matched" ] || return 0
    tries=0
    while [ "$tries" -lt 20 ]; do
        alive=""
        for pid in $matched; do
            [ -d "/proc/$pid" ] && alive="$alive $pid"
        done
        [ -n "$alive" ] || return 0
        sleep 0.1
        tries=$((tries + 1))
    done
    for pid in $matched; do
        [ -d "/proc/$pid" ] && kill -9 "$pid" 2>/dev/null
    done
}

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
