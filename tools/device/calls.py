"""Writes a probe script: one `submit` per tool call, each with a fresh request id."""
import json
import sys
import uuid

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
