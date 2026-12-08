cd /data/local/tmp/hg-test || exit 1
for t in "$@"; do
    echo "== $t"
    ./"$t" --test-threads=1 2>&1 | grep -E 'test result|FAILED|panicked|^test .* \.\.\. (FAILED|ignored)' | head -20
done
