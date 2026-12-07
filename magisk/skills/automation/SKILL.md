---
name: automation
description: Create and verify HarnessGeek automations with triggers, conditions, screen selectors, and supported steps.
---

# Automation workflow

1. Get the input schemas with `automation` action `describe` (input `{"action": "save"}` for one), and use `automation.list` and `automation.get` to inspect existing entries. For a change, use the returned revision with `automation.save`; after a conflict, read again before applying the change.
2. Choose the trigger for the actual event, such as a schedule or network change. Add conditions only when they express a requirement. Keep step order explicit, and choose the failure behavior that matches the user's goal.
3. For screen steps, observe the target screen first and use a stable resource id, text, or description from the result. Declare what to do if the target is missing or ambiguous. Verify the outcome that the next step depends on.
4. To launch a conversation, use an `agent` step with the agent name in `agent` and the instruction in `prompt`. The automation continues once the conversation is admitted. Automated runs cannot ask the user questions. Give them enough information to finish unattended and a clear condition to stop if they cannot proceed.
5. Read back the saved definition and enabled state. Run it when authorized, follow its task to completion with `task_control`, and verify the intended outcome. Handle an actual failed step before rerunning, especially when earlier steps have side effects.

## Triggers

- `at`: one instant, RFC 3339 with an offset, for example `2026-12-08T07:30:00+08:00`.
- `interval`: `every_ms` from 60000 (one minute) to 2592000000 (30 days).
- `rrule`: exactly two lines, a local `DTSTART` without offset and the rule, with an IANA `timezone` such as `Asia/Shanghai`; for every day at 07:30: `"DTSTART:20261208T073000\nRRULE:FREQ=DAILY"`. A bare `FREQ=...` is refused.
- `event`: only two names exist; any other is refused as "not registered".
  - `runtime.ready`: the backend has started (after boot or a restart).
  - `network.default_changed`: the default network changed. `match` can test `network_id`, the interface name (`wlan0` is usually Wi-Fi, `rmnet_data0` or similar mobile data); leave `match` out to run on every change. `transport` is not reported on phones, so do not match on it.

Nothing fires on charging, screen on or off, an app opening, a notification, or a location. For those, use an `interval` trigger whose first step checks the state with a command (for example `dumpsys battery | grep -qE '(AC|USB|Wireless) powered: true'` for charging) and stops when it does not hold; say to the user that it is checked periodically, not instantly.
