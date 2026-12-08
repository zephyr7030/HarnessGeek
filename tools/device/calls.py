"""Writes a probe script: one `submit` per tool call, each with a fresh request id."""
import json
import sys
import uuid

ROOT = "/data/local/tmp/hg-e2e"


def P(path):
    return {"type": "path", "value": ROOT + path}


CALLS = {
    "android": [
        ("package", {"operation": "list", "limit": 5}),
        ("package", {"operation": "list", "include_system": True, "limit": 3}),
        ("package", {"operation": "inspect", "package_name": "com.harnessgeek.debug"}),
        ("package", {"operation": "inspect", "package_name": "com.example.none"}),
        ("package", {"operation": "inspect", "package_name": "bad name!"}),
        ("package", {"operation": "list", "limit": 0}),
        ("package", {"operation": "list", "bogus": 1}),
        ("nope", {"operation": "list"}),
        ("launch", {"operation": "package", "package_name": "com.example.none"}),
        ("launch", {"operation": "component", "package_name": "com.android.settings", "class_name": "com.android.settings.Settings"}),
        ("intent", {"operation": "view", "data_uri": "https://example.com", "package_name": "com.example.none"}),
        ("intent", {"operation": "view", "data_uri": "not a uri"}),
        ("clipboard", {"operation": "write", "text": "hg-e2e"}),
        ("clipboard", {"operation": "read"}),
        ("clipboard", {"operation": "clear"}),
        ("clipboard", {"operation": "read"}),
        ("notification", {"operation": "list", "limit": 2}),
        ("notification", {"operation": "get", "notification_ref": "bogus"}),
        ("package", {"operation": "force_stop", "package_name": "com.android.settings"}),
    ],
    "filesystem": [
        ("manage", {"operation": "delete", "recursive": True, "target": P("")}),
        ("manage", {"operation": "mkdir", "parents": True, "target": P("/a/b")}),
        ("manage", {"operation": "mkdir", "target": P("/a")}),
        ("write", {"mode": "create", "target": P("/a/one.txt"), "content": "hello\nworld\n"}),
        ("write", {"mode": "create", "target": P("/a/one.txt"), "content": "again"}),
        ("write", {"mode": "replace", "target": P("/a/one.txt"), "content": "line1\nline2\nline3\n"}),
        ("write", {"mode": "edit", "target": P("/a/one.txt"), "replacements": [{"old": "line2", "new": "LINE2"}]}),
        ("write", {"mode": "edit", "target": P("/a/one.txt"), "replacements": [{"old": "absent", "new": "x"}]}),
        ("write", {"mode": "create", "target": P("/a/bin.dat"), "content": "AAEC/w==", "encoding": "base64"}),
        ("read", {"target": P("/a/one.txt")}),
        ("read", {"target": P("/a/one.txt"), "offset": 3, "max_bytes": 4}),
        ("read", {"target": P("/a/bin.dat"), "encoding": "base64"}),
        ("read", {"target": P("/a/missing.txt")}),
        ("read", {"target": P("/a")}),
        ("inspect", {"target": P(""), "recursive": True}),
        ("inspect", {"target": P("/a/one.txt")}),
        ("manage", {"operation": "copy", "source": P("/a/one.txt"), "destination": P("/a/two.txt")}),
        ("manage", {"operation": "copy", "source": P("/a"), "destination": P("/c"), "recursive": True}),
        ("manage", {"operation": "move", "source": P("/a/two.txt"), "destination": P("/a/three.txt")}),
        ("manage", {"operation": "move", "source": P("/a/three.txt"), "destination": P("/a/one.txt")}),
        ("inspect", {"target": P(""), "recursive": True, "max_entries": 2}),
        ("manage", {"operation": "delete", "target": P("/a")}),
        ("manage", {"operation": "delete", "recursive": True, "target": P("/c")}),
        ("inspect", {"target": {"type": "content_uri", "value": "content://hg.none/x"}}),
        ("inspect", {"target": {"type": "path", "value": "relative/path"}}),
        ("download", {"url": "https://raw.githubusercontent.com/zephyr7030/HarnessGeek/main/magisk/update.json", "destination": P("/u.json")}),
        ("read", {"target": P("/u.json")}),
        ("download", {"url": "https://raw.githubusercontent.com/zephyr7030/HarnessGeek/main/magisk/update.json", "destination": P("/u.json")}),
        ("manage", {"operation": "delete", "recursive": True, "target": P("")}),
    ],
    "notify": [
        ("notification", {"operation": "list", "limit": 1}),
        ("notification", {"operation": "get", "notification_ref": "$last:/envelope_result/notifications/0/notification_ref"}),
        ("notification", {"operation": "invoke_action", "notification_ref": "$last:/envelope_result/notification/notification_ref", "action_index": 40}),
        ("notification", {"operation": "list", "limit": 1}),
        ("notification", {"operation": "dismiss", "notification_ref": "$last:/envelope_result/notifications/0/notification_ref"}),
        ("notification", {"operation": "get", "notification_ref": "$last:/envelope_result/notification_ref"}),
    ],
}

tool = sys.argv[1]
tool_name = {"notify": "android"}.get(tool, tool)
for action, value in CALLS[tool]:
    envelope = {
        "protocol_version": 1,
        "request_id": str(uuid.uuid4()),
        "payload": {"tool": tool_name, "action": action, "input": value},
    }
    line = json.dumps({"operation": "submit", "payload": {"envelope": envelope}})
    print(line.replace("/envelope_result/", "/result/"))
