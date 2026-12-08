# Device checks for the 0.2.0 rewrite

Run against the debug module on a rooted test phone; push everything to `/data/local/tmp/hg-test/`
from PowerShell (Git Bash rewrites `/data/...` paths).

- `calls.py <set>` writes a probe script: one `submit` per tool call, fresh request ids. A string
  `"$last:<JSON pointer>"` takes a value from the previous response.
- `probe.sh <script>` runs `link_probe` (`rust/crates/daemon/examples`) as the debug App against the
  daemon and writes `out-<script>.txt`.
- `swap-daemon.sh` replaces the module's `harnessgeekd` with `hg-test/harnessgeekd` and restarts it.
  Build that daemon with `CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
  cargo ndk -t arm64-v8a --platform 33 build --release -p daemon --features daemon/debug-module --bin harnessgeekd`.
- `diff.py <old> <new>` compares two outputs response by response, ignoring ids and expiry times.
- `run-tests.sh <binary>...` runs test binaries built with `cargo ndk ... test --no-run`.
