cd /data/local/tmp/hg-test || exit 1
failed=0
for t in "$@"; do
    echo "== $t"
    ./"$t" --test-threads=1 > "$t.log" 2>&1 || failed=1
    grep -E 'test result|FAILED|panicked|^test .* \.\.\. (FAILED|ignored)' "$t.log" | head -20
    rm -f "$t.log"
done
exit "$failed"
