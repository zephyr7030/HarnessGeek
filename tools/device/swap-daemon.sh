#!/system/bin/sh
# Replaces the debug module's daemon with /data/local/tmp/hg-test/harnessgeekd and restarts it.
BIN=/data/adb/modules/harnessgeek_debug/bin
NEW=/data/local/tmp/hg-test/harnessgeekd
[ -f "$NEW" ] || { echo "no new daemon"; exit 1; }
cp "$NEW" "$BIN/harnessgeekd.new" || exit 1
chmod 755 "$BIN/harnessgeekd.new"
chcon "$(ls -Z "$BIN/harnessgeekd" | cut -d" " -f1)" "$BIN/harnessgeekd.new" || exit 1
mv "$BIN/harnessgeekd.new" "$BIN/harnessgeekd" || exit 1
PID=$(pidof harnessgeekd)
[ -n "$PID" ] && kill "$PID"
sha256sum "$BIN/harnessgeekd" | cut -c1-16
