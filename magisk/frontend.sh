#!/system/bin/sh
# Installs the frontend App this module carries, unless exactly that version is installed already,
# and ensures its notification permission is granted.
MODDIR=${0%/*}
APK="$MODDIR/frontend.apk"
[ -f "$APK" ] || exit 0
PACKAGE=$(cat "$MODDIR/frontend.package") || exit 1
WANTED=$(sed -n 's/^versionCode=//p' "$MODDIR/module.prop")
ESCAPED_PACKAGE=$(printf '%s\n' "$PACKAGE" | sed 's/\./\\./g')
INSTALLED=$(pm list packages --show-versioncode "$PACKAGE" 2>/dev/null | sed -n "s/^package:$ESCAPED_PACKAGE versionCode:\([0-9]*\)\$/\1/p")
if [ -z "$WANTED" ] || [ "$INSTALLED" != "$WANTED" ]; then
    # Stream directly to pm install so parallel module boots never collide in /data/local/tmp.
    SIZE=$(wc -c < "$APK" | tr -d '[:space:]')
    pm install -r -S "$SIZE" < "$APK" >/dev/null 2>&1 || exit $?
fi
exec "$MODDIR/bin/harnessgeekd" --grant-frontend-notifications
