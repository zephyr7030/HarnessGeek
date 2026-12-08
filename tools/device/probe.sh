#!/system/bin/sh
# probe.sh <script.jsonl>: runs link_probe as the debug App against a freshly restarted daemon.
PKG=com.harnessgeek.debug
D=/data/data/$PKG/files/hg-probe
T=/data/local/tmp/hg-test
am force-stop $PKG
mkdir -p $D
cp $T/link_probe $T/$1 $D/
chown -R "$(stat -c %u:%g /data/data/$PKG)" $D
chcon -R u:object_r:app_data_file:s0:c228,c256,c512,c768 $D
chmod 700 $D/link_probe
su "$(stat -c %u /data/data/$PKG)" -c "$D/link_probe harnessgeek.com.harnessgeek.debug.u0.v1 $PKG $D/$1" > $T/out-$1.txt 2>&1 &
PROBE=$!
for i in $(seq 1 120); do
    kill -0 $PROBE 2>/dev/null || break
    sleep 1
done
kill $PROBE 2>/dev/null
rm -rf $D
wc -l $T/out-$1.txt
