"""Compares two probe outputs response by response, ignoring values that change between runs."""
import json
import sys

VOLATILE = {"request_id", "notification_ref", "expires_at", "id", "modified_at", "task_id", "image_ref", "observation_id", "observed_at", "duration_ms", "packet_file", "created_at", "started_at", "ended_at", "capture_id", "destination", "timestamp", "automation_id", "execution_id", "updated_at", "triggered_at", "lease_id"}


def responses(path):
    out = []
    for line in open(path, encoding="utf-8"):
        if line.startswith('<< {"id"'):
            frame = json.loads(line[3:])
            if frame.get("kind") == "response":
                out.append(frame["payload"])
    return out


def scrub(value):
    if isinstance(value, dict):
        return {k: scrub(v) for k, v in value.items() if k not in VOLATILE}
    if isinstance(value, list):
        return [scrub(v) for v in value]
    return value


old, new = responses(sys.argv[1]), responses(sys.argv[2])
print(f"{len(old)} old, {len(new)} new responses")
differing = 0
for index in range(max(len(old), len(new))):
    if index >= len(old) or index >= len(new):
        print(f"--- #{index + 1} missing from the {'old' if index >= len(old) else 'new'} output")
        differing += 1
        continue
    a, b = scrub(old[index]), scrub(new[index])
    if a != b:
        differing += 1
        print(f"--- #{index + 1}")
        print("old:", json.dumps(a, ensure_ascii=False)[:600])
        print("new:", json.dumps(b, ensure_ascii=False)[:600])
print(f"{differing} differing")
sys.exit(1 if differing else 0)
