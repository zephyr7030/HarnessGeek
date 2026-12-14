# Sourced by uninstall.sh and update.sh, with MODDIR set.

# Stops the supervisor, so that it cannot start the daemon again, then the daemon. A daemon
# stopped by a signal leaves its kernel wake lock held, so it is released here.
stop_backend() {
    stop_module_binary harnessgeek-supervisor
    stop_module_binary harnessgeekd
    [ -w /sys/power/wake_unlock ] && printf 'harnessgeek_%s\n' "${MODDIR##*/}" > /sys/power/wake_unlock 2>/dev/null
    return 0
}

# Stops one of this module's binaries, matched by the executable it runs, and waits up to two
# seconds before killing it.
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
