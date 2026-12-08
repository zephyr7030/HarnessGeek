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
    "visual": [
        ("interact", {"operation": "key", "key_code": 3}),
        ("observe", {"include_image": True, "include_nodes": True, "max_nodes": 40}),
        ("view", {"image_ref": "$last:/envelope_result/image_ref", "region": {"x": 0, "y": 0, "width": 200, "height": 100}}),
        ("observe", {"include_image": False, "include_nodes": True, "max_nodes": 1}),
        ("interact", {"operation": "key", "key_code": 3, "observation_id": "$last:/envelope_result/observation_id"}),
        ("observe", {"include_image": False, "include_nodes": False}),
        ("interact", {"operation": "swipe", "observation_id": "$last:/envelope_result/observation_id", "from_x": 600, "from_y": 1500, "to_x": 600, "to_y": 1400, "duration_ms": 200}),
        ("observe", {"include_image": False, "include_nodes": True, "max_nodes": 500}),
        ("interact", {"operation": "tap", "observation_id": "$last:/envelope_result/observation_id", "x": 5, "y": 1300}),
        ("interact", {"operation": "tap", "observation_id": "00000000-0000-4000-8000-000000000000", "x": 5, "y": 5}),
        ("interact", {"operation": "tap", "observation_id": "bogus", "x": 5, "y": 5}),
        ("observe", {"include_image": False, "include_nodes": True, "max_nodes": 0}),
        ("view", {"path": "/data/local/tmp/hg-test/shot.png"}),
        ("view", {"path": "/data/local/tmp/hg-test/missing.png"}),
        ("view", {"content_uri": "content://hg.none/x"}),
        ("view", {"path": "/a", "image_ref": "x"}),
        ("interact", {"operation": "swipe", "observation_id": "00000000-0000-4000-8000-000000000000", "from_x": 1, "from_y": 1, "to_x": 2, "to_y": 2, "duration_ms": 0}),
    ],
    "network": [
        ("inspect", {"scope": "interfaces", "max_entries": 3}),
        ("inspect", {"scope": "routes", "max_entries": 3}),
        ("inspect", {"scope": "dns", "max_entries": 3}),
        ("inspect", {"scope": "sockets", "max_entries": 2}),
        ("inspect", {"scope": "all", "max_entries": 2}),
        ("inspect", {"scope": "all", "max_entries": 0}),
        ("diagnose", {"test": "connectivity"}),
        ("diagnose", {"test": "dns", "name": "example.com"}),
        ("diagnose", {"test": "dns", "name": "no-such-host.invalid", "record_type": "AAAA"}),
        ("diagnose", {"test": "tcp", "host": "127.0.0.1", "port": 1, "timeout_ms": 2000}),
        ("diagnose", {"test": "tcp", "host": "example.com", "port": 443, "timeout_ms": 5000}),
        ("diagnose", {"test": "tls", "host": "example.com", "timeout_ms": 5000}),
        ("diagnose", {"test": "route", "destination_ip": "8.8.8.8"}),
        ("diagnose", {"test": "route", "destination_ip": "not-an-ip"}),
        ("packet", {"operation": "build", "ethernet": {"src_mac": "02:00:00:00:00:01", "dst_mac": "02:00:00:00:00:02"}, "network": {"type": "ipv4", "src": "10.0.0.1", "dst": "10.0.0.2", "ttl": 9}, "transport": {"type": "tcp", "src_port": 1234, "dst_port": 80, "flags": ["syn"], "sequence": 7}, "payload_base64": "aGk="}),
        ("packet", {"operation": "decode", "packet_file": "$last:/envelope_result/packet_file"}),
        ("packet", {"operation": "build", "network": {"type": "ipv6", "src": "fe80::1", "dst": "fe80::2"}, "transport": {"type": "udp", "src_port": 1, "dst_port": 2}}),
        ("packet", {"operation": "build", "network": {"type": "ipv4", "src": "10.0.0.1", "dst": "10.0.0.2"}, "transport": {"type": "icmp", "icmp_type": 8, "code": 0}}),
        ("packet", {"operation": "decode", "packet_file": "$last:/envelope_result/packet_file"}),
        ("packet", {"operation": "decode", "raw_base64": "RQAAHAAAQABAAQAACgAAAQoAAAIIAPf/AAAAAA=="}),
        ("packet", {"operation": "decode", "raw_base64": "AA=="}),
        ("packet", {"operation": "build", "network": {"type": "ipv4", "src": "x", "dst": "10.0.0.2"}, "transport": {"type": "udp", "src_port": 1, "dst_port": 2}}),
        ("packet", {"operation": "inject", "interface": "lo", "packet": {"raw_base64": "RQAAHAAAQABAAQAACgAAAQoAAAIIAPf/AAAAAA=="}}),
        ("packet", {"operation": "inject", "interface": "nope0", "packet": {"raw_base64": "RQAAHAAAQABAAQAACgAAAQoAAAIIAPf/AAAAAA=="}}),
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
