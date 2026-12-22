# Portable Challenges Format

`challenges/challenges.json` defines reflection/typing challenges in a platform-independent JSON format so the exact same challenge bank can be reused in Desktop Guardian (Windows/Rust) and future companion apps (e.g., Android).

In Desktop Guardian, `guard-service.exe` embeds `challenges/challenges.json` at compile time via `include_str!`. Editing a loose copy on disk after building does **not** weaken active challenges.

## Schema (`schema_version: 1`)

Top-level object:

| Field | Type | Description |
| --- | --- | --- |
| `schema_version` | integer | Must be `1`. |
| `challenges` | array | Non-empty list of challenge entries. |

Each entry in `challenges`:

| Field | Type | Description |
| --- | --- | --- |
| `id` | string | Unique non-empty identifier (e.g., `"reflection-pause-default"`). |
| `title` | string | Short display title shown above the prompt. |
| `category` | string | Free-form grouping label (e.g., `"reflection"`, `"scripture"`, `"commitment"`). |
| `actions` | array of strings | Privileged actions this entry applies to: `"remove_domain"`, `"pause"`, `"uninstall"`. |
| `case_sensitive` | boolean | If `true`, user input must match letter casing exactly. |
| `normalize_whitespace` | boolean | If `true`, leading/trailing whitespace is trimmed and internal whitespace runs collapse to a single space before comparing. |
| `min_seconds` | integer | Minimum elapsed seconds after issuing the challenge before submission is accepted (enforced server-side and shown as a countdown in UI). |
| `text` | string | Exact passage/sentence the user must type without copy/paste. |
