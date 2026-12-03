---
name: automation
description: Create and verify HarnessGeek automations with triggers, conditions, screen selectors, and supported steps.
---

# Automation workflow

1. Read the automation tool schema and use `automation.list` and `automation.get` to inspect existing entries. For a change, use the returned revision with `automation.save`; after a conflict, read again before applying the change.
2. Choose the trigger for the actual event, such as a schedule or network change. Add conditions only when they express a requirement. Keep step order explicit, and choose the failure behavior that matches the user's goal.
3. For screen steps, observe the target screen first and use a stable resource id, text, or description from the result. Declare what to do if the target is missing or ambiguous. Verify the outcome that the next step depends on.
4. To launch a conversation, use an `agent` step with the agent name in `agent` and the instruction in `prompt`. The automation continues once the conversation is admitted. Automated runs cannot ask the user questions. Give them enough information to finish unattended and a clear condition to stop if they cannot proceed.
5. Read back the saved definition and enabled state. Run it when authorized, follow its task to completion with `task_control`, and verify the intended outcome. Handle an actual failed step before rerunning, especially when earlier steps have side effects.
