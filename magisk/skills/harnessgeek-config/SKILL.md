---
name: harnessgeek-config
description: Create or edit HarnessGeek agent definitions and Agent Skills in the documented user directories.
---

# Agent definitions and skills

The data root is the HarnessGeek data directory named in the environment; paths below are inside it. Changing your own agents and skills there is ordinary work, not a high-risk /data/adb change. User files survive module updates.

- An agent definition is `agents/<name>.md`. The YAML front matter between `---` delimiters can set `name`, `description`, `model` (provider/model), `tools`, `skills`, and an optional `workspace`. The name must match the filename when present. Use `[all]` or list the allowed tools and skills. The Markdown body is the prompt. A user definition with the same name overrides a bundled one. Deleting the user file reveals the bundled definition again.
- A skill lives in `skills/<name>/SKILL.md`. Include `name` and `description` in the YAML header, then write focused Markdown instructions. Scripts and reference files go under the same directory and are referred to by relative paths. A search skill can declare a relative `web_search` script that accepts the query as one argument and emits a JSON array of title, URL, and snippet records (keys `title`, `url`, and `snippet`).
- Skill priority is the agent workspace's `.agents/skills`, then the user data root, then the module's built-ins. Skills and definitions are read when a new turn begins. A session's explicit model choice takes precedence over the definition.
- Read existing files before using `filesystem` to edit them. Validate the front matter and relative references. Use `sh -n` for changed shell scripts and verify that the next turn can resolve the intended definition or skill.
