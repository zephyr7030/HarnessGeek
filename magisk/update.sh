#!/system/bin/sh
# Brings a verified update live without a reboot (architecture.md §9.1). The daemon starts it in a
# session of its own: sh update.sh <zip> <relaunch 0|1> <result file>.
# The root manager installs the zip as it installs any module update and stages the module for
# the next boot. This module's files are then replaced from that stage, the App is installed from
# them, and the backend starts again, then the App if it was in front. A reboot before the end
# finishes the update from the stage.
MODDIR=${0%/*}
MODID=${MODDIR##*/}
ZIP=$1
RELAUNCH=$2
RESULT=$3
STAGE=/data/adb/modules_update/$MODID
STOPPED=0

start_backend() {
    setsid sh "$MODDIR/service.sh" </dev/null >/dev/null 2>&1 &
}

fail() {
    printf 'failed: %s\n' "$1" > "$RESULT"
    # A backend stopped for the update is started again, as whatever the module now holds.
    [ "$STOPPED" = 1 ] && start_backend
    exit 1
}

case "$(cat "$MODDIR/root-provider" 2>/dev/null)" in
    kernelsu) MANAGER="/data/adb/ksud module install" ;;
    apatch) MANAGER="/data/adb/apd module install" ;;
    magisk)
        MAGISK=$(command -v magisk)
        for candidate in /debug_ramdisk/magisk /sbin/magisk; do
            [ -n "$MAGISK" ] || { [ -x "$candidate" ] && MAGISK=$candidate; }
        done
        [ -n "$MAGISK" ] || fail "magisk is not found"
        MANAGER="$MAGISK --install-module"
        ;;
    *) fail "the root manager is unknown" ;;
esac

rm -rf "$STAGE"
# The App is installed below, from the module itself; the installer leaves it alone.
HARNESSGEEK_UPDATE=1 $MANAGER "$ZIP" || fail "the root manager could not install the update"
[ -f "$STAGE/module.prop" ] || fail "the root manager staged no module"
rm -f "$ZIP"

. "$MODDIR/stop.sh"
STOPPED=1
stop_backend

# Each entry of the stage replaces this module's entry of that name; what the new version no
# longer has goes. The root manager's own marks and the helper's run/ stay.
for entry in "$MODDIR"/*; do
    name=${entry##*/}
    case "$name" in
        disable|remove|update|skip_mount|run|.new-*) continue ;;
    esac
    [ -e "$STAGE/$name" ] || rm -rf "$entry" || fail "cannot remove $name"
done
for entry in "$STAGE"/*; do
    name=${entry##*/}
    case "$name" in
        disable|remove|update|skip_mount) continue ;;
    esac
    rm -rf "${MODDIR:?}/.new-$name" \
        && /system/bin/cp -dR --preserve=a "$entry" "$MODDIR/.new-$name" \
        && rm -rf "${MODDIR:?}/$name" \
        && mv "$MODDIR/.new-$name" "$MODDIR/$name" \
        || { rm -rf "${MODDIR:?}/.new-$name"; fail "cannot copy $name"; }
done

# As at boot, with no output: pm hands its streams to the system, which may not use this log.
sh "$MODDIR/frontend.sh" </dev/null >/dev/null 2>&1 || fail "cannot install the app"
start_backend
printf 'ok\n' > "$RESULT"
if [ "$RELAUNCH" = 1 ]; then
    PACKAGE=$(cat "$MODDIR/frontend.package")
    ACTIVITY=$(cmd package resolve-activity --brief -a android.intent.action.MAIN \
        -c android.intent.category.LAUNCHER "$PACKAGE" 2>/dev/null | tail -n 1)
    case "$ACTIVITY" in
        "$PACKAGE"/*) am start -n "$ACTIVITY" >/dev/null 2>&1 ;;
    esac
fi
