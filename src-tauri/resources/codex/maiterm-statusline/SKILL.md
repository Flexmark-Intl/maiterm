---
name: maiterm-statusline
description: Preview or apply maiTerm’s compact native Codex CLI footer when the user requests it. Use only for Codex status line setup or preview.
---
<!-- managed by maiTerm: Codex status line -->

Only if asked to remove this skill, run the adjacent `setup.py` with
`python3 -I` and `--remove-skill`, then stop. This leaves the chosen footer
in place. A later maiTerm connection can install the skill again.

Run `python3 -I setup.py` using the absolute path to the script beside this file.
Show its example as a preview. The directory, git branch, model with reasoning
effort and percentage of live context come from Codex. Branch is optional
outside git. Cumulative session tokens are omitted.

For a preview, a question or a bare skill mention, stop there. For a session-only
change give the user the printed `/statusline` command to enter in the TUI.
When the user asks to install or apply the preset, run the same script with
`--apply`. This replaces only the current Codex home's `tui.status_line`.
Report the result and the command for immediate use in this session.
If Python 3 or the native writer is unavailable, offer the built-in
`/statusline` picker with these four items in order. Leave other settings alone.
