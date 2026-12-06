#!/system/bin/sh
MODDIR=${0%/*}
# A module installed where Android could not install packages leaves its frontend to the first
# boot that can. The intermediate shell exits before exec so init reaps the installer.
(
    (
        until [ "$(getprop sys.boot_completed)" = "1" ]; do sleep 2; done
        exec sh "$MODDIR/frontend.sh"
    ) >/dev/null 2>&1 &
)
exec "$MODDIR/bin/harnessgeek-supervisor" >/dev/null 2>&1
