"""Capture and read Perfetto traces of HarnessGeek on the test phone (HANDOFF §3.8).

Traces go to build/perf/ on the computer; the copy on the phone is removed after pulling.
trace_processor_shell is expected at build/perf-tools/ (Perfetto v54, matching the phone).

  python tools/perf/perf.py trace app NAME --seconds 30 [--scenario coldstart --runs 5]
  python tools/perf/perf.py query build/perf/NAME.pftrace tools/perf/queries/processes.sql
"""

import argparse
from pathlib import Path
import re
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
PERF = Path(__file__).resolve().parent
OUT = ROOT / "build" / "perf"
TRACE_PROCESSOR = ROOT / "build" / "perf-tools" / "trace_processor_shell.exe"
DEVICE_DIR = "/data/misc/perfetto-traces"
ACTIVITY = "com.harnessgeek.app.MainActivity"


def adb(serial, *args, input_text=None, check=True):
    return subprocess.run(
        ["adb", "-s", serial, *args], input=input_text, capture_output=True, text=True, check=check,
    ).stdout


def coldstart(serial, package, runs):
    """`am start -W` after a force stop, `runs` times; the backend is left as it is."""
    totals = []
    for _ in range(runs):
        adb(serial, "shell", "am", "force-stop", package)
        time.sleep(2)
        out = adb(serial, "shell", "am", "start", "-W", "-n", f"{package}/{ACTIVITY}")
        total = re.search(r"TotalTime: (\d+)", out)
        print(out.strip().replace("\n", " | "))
        if total:
            totals.append(int(total.group(1)))
        time.sleep(4)
    if totals:
        print(f"coldstart TotalTime ms: {totals} median {statistics.median(totals)}")


def trace(args):
    config = (PERF / f"{args.config}.pbtxt").read_text(encoding="utf-8")
    config = config.replace("DURATION_MS", str(args.seconds * 1000)).replace("APP_PACKAGE", args.package)
    remote = f"{DEVICE_DIR}/harnessgeek-{args.name}.pftrace"
    adb(args.serial, "shell", "rm", "-f", remote)
    pid = adb(args.serial, "shell", "perfetto", "--txt", "-c", "-", "-o", remote, "--background",
              input_text=config).strip().splitlines()[-1]
    if not pid.isdigit():
        sys.exit(f"perfetto did not start: {pid}")
    started = time.monotonic()
    time.sleep(2)
    if args.scenario == "coldstart":
        coldstart(args.serial, args.package, args.runs)
    left = args.seconds + 5 - (time.monotonic() - started)
    if left > 0:
        print(f"waiting {left:.0f}s for the trace to end")
        time.sleep(left)
    while adb(args.serial, "shell", f"kill -0 {pid} 2>/dev/null && echo running", check=False).strip():
        time.sleep(1)
    OUT.mkdir(parents=True, exist_ok=True)
    local = OUT / f"{args.name}.pftrace"
    adb(args.serial, "pull", remote, str(local))
    adb(args.serial, "shell", "rm", "-f", remote)
    print(f"{local} {local.stat().st_size} bytes")


def query(args):
    for sql in args.sql:
        print(f"== {sql}")
        result = subprocess.run(
            [str(TRACE_PROCESSOR), "-q", str(sql), str(args.trace)],
            capture_output=True, text=True,
        )
        print(result.stdout.strip() or result.stderr.strip())


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--serial", default="2bfef776")
    parser.add_argument("--package", default="com.harnessgeek.debug")
    commands = parser.add_subparsers(dest="command", required=True)
    capture = commands.add_parser("trace")
    capture.add_argument("config", choices=["app", "power"])
    capture.add_argument("name")
    capture.add_argument("--seconds", type=int, default=30)
    capture.add_argument("--scenario", choices=["none", "coldstart"], default="none")
    capture.add_argument("--runs", type=int, default=5)
    capture.set_defaults(run=trace)
    read = commands.add_parser("query")
    read.add_argument("trace", type=Path)
    read.add_argument("sql", type=Path, nargs="+")
    read.set_defaults(run=query)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
