//! Is there anything typed in the agent's input box? Read off the live screen.
//!
//! Follow-ups (docs/follow-ups.md §6.1) must never paste over a human's half-written prompt: a
//! paste plus CR would submit their draft with the follow-up glued on. Typing into an agent's
//! input fires no hook, so nothing reports a draft. Guessing it from keystroke timestamps was
//! tried twice and failed both ways — it held a relaunched agent's follow-ups forever, then let
//! type-ahead during boot through. The screen is the evidence: this reads the box itself.
//! (Timestamps still guard around this read in `followUps.svelte.ts` — typing in progress, and a
//! key after the gate — and decide where this answers `Unknown`.)
//!
//! Claude Code's layout, from real 2.1.285/2.1.286 screens (see the tests): the input box is a
//! `❯` line with a horizontal rule directly above it, its text running on until the rule
//! below. Submitted prompts in the history above ALSO start with `❯`, but never sit directly
//! under a rule; the trust and permission dialogs use `❯` as a selection cursor, likewise not
//! under a rule. The rule above carries the session's name once it has one (`is_top_rule`). So:
//! the bottom-most `❯` line whose previous line is a rule.
//!
//! Anything else is `Unknown`, and the caller falls back to its weaker evidence. Callers pass
//! text with DIM cells blanked (`screen_text_undimmed`): an empty box can show a dimmed
//! placeholder suggestion, which is not a draft.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputBox {
    Empty,
    HasText,
    /// Not a layout this recognises — another runtime, a dialog, a screen mid-redraw.
    Unknown,
}

const CLAUDE_PROMPT: char = '\u{276F}'; // ❯
const AGY_PROMPT: char = '>';

/// Text an agent puts in its empty input box at full brightness.
/// - Claude Code 2.1.303: "Press up to edit queued messages" while a mid-turn message is queued.
/// - Antigravity CLI (`agy`): mode hints shown in an empty box before typing.
const PLACEHOLDERS: &[&str] = &[
    "Press up to edit queued messages",
    "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
    "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
    "Accept edits: file edits auto-approved (shift+tab to cycle)",
    "Plan mode: research & plan only (shift+tab to cycle)",
    "Plan mode: read-only planning (shift+tab to cycle)",
    "Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
];

/// A box rule: `─` from COLUMN 0. Never trimmed — Claude indents every line of a draft by two
/// columns, so a `──` line the human typed or pasted sits at column 2 and must not pass for the
/// box's own rule. Trimming first is what let a pasted screen tail read as an empty box.
fn is_rule(line: &str) -> bool {
    let t = line.trim_end();
    t.starts_with('─') && t.chars().count() >= 10 && t.chars().all(|c| c == '─')
}

/// The rule above the box: a plain one, or with the session's name set into it near its right end
/// (`──── MCP server ─`), which Claude Code draws once a session is named. Only that rule carries
/// a name, so the closing one must still be plain. From column 0 for the same reason as `is_rule`.
fn is_top_rule(line: &str) -> bool {
    let t = line.trim_end();
    is_rule(t) || t.starts_with("──") && t.ends_with(" ─") && t.chars().count() >= 10
}

/// The box's own prompt line: `❯` (Claude) or `>` (Antigravity `agy`) at COLUMN 0, for the same
/// reason. A prompt char inside a draft is indented; dialog cursors do not sit directly under a
/// rule and above a closing rule.
fn is_box_prompt(line: &str) -> bool {
    line.starts_with(CLAUDE_PROMPT) || line.starts_with(AGY_PROMPT)
}

fn strip_box_prompt(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix(CLAUDE_PROMPT) {
        rest
    } else if let Some(rest) = line.strip_prefix(AGY_PROMPT) {
        rest
    } else {
        line
    }
}

fn screen_rows(screen: &str) -> Vec<&str> {
    screen.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// Locate the input box's row range `(prompt_row, closing_rule_row)` on `rows`: the bottom-most
/// prompt line directly under a rule, down to the next rule. No closing rule means the screen
/// isn't the layout this knows (or is mid-redraw): don't claim either way.
fn box_bounds(rows: &[&str]) -> Option<(usize, usize)> {
    let start = (1..rows.len()).rev().find(|&i| is_box_prompt(rows[i]) && is_top_rule(rows[i - 1]))?;
    let end = (start + 1..rows.len()).find(|&i| is_rule(rows[i]))?;
    Some((start, end))
}

/// Strip the prompt column on row `start` from an undimmed screen line. When `❯` / `>` was drawn
/// with `Flags::DIM`, `screen_text_undimmed` blanked column 0 to `' '` (or trimmed an otherwise
/// empty line to `""`), so a leading space is column 0's blanked prompt glyph.
fn strip_undimmed_box_prompt(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix(CLAUDE_PROMPT) {
        rest
    } else if let Some(rest) = line.strip_prefix(AGY_PROMPT) {
        rest
    } else if let Some(rest) = line.strip_prefix(' ') {
        rest
    } else {
        line
    }
}

/// The box's lines, the prompt marker stripped from the first: `None` when the screen isn't the
/// layout this knows.
fn box_lines(screen: &str) -> Option<Vec<&str>> {
    let rows = screen_rows(screen);
    let (start, end) = box_bounds(&rows)?;
    let mut out = Vec::with_capacity(end - start);
    out.push(strip_box_prompt(rows[start]));
    out.extend_from_slice(&rows[start + 1..end]);
    Some(out)
}

/// True when the non-empty text inside a box matches a known empty-box placeholder — either
/// verbatim (after rejoining lines wrapped across a narrow split pane) or as a truncated prefix
/// of a long Antigravity mode hint (at least 16 chars so a short human draft like "Auto" never
/// matches).
fn is_placeholder_text(lines: &[&str]) -> bool {
    let joined: String = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        return false;
    }
    PLACEHOLDERS.iter().any(|&p| {
        p == joined || (joined.len() >= 16 && p.starts_with(joined.as_str()))
    })
}

pub fn parse(screen: &str) -> InputBox {
    let Some(lines) = box_lines(screen) else { return InputBox::Unknown };
    // Known agent hints in an EMPTY box, should one arrive undimmed (including wrapped/truncated
    // Antigravity mode hints in narrow split panes).
    if is_placeholder_text(&lines) {
        return InputBox::Empty;
    }
    if lines.iter().any(|l| !l.trim().is_empty()) { InputBox::HasText } else { InputBox::Empty }
}

/// `parse` on the undimmed screen, knowing what the full screen shows.
///
/// The box's frame (top rule, prompt glyph, closing rule) is located on `full`, not `undimmed`:
/// Claude Code / Ink can draw the horizontal rules (`─`) and/or `❯` with `Flags::DIM` (e.g.
/// `borderDimColor`, unfocused `\x1b[O` when opening a corner card, or mid-turn busy state), and
/// `screen_text_undimmed` blanks every `DIM` cell to a space. Only the interior of the box is
/// read from `undimmed`, so dimmed placeholder text still reads empty without hiding the box
/// frame itself.
///
/// Claude/Antigravity also draw a hint with its first letter inverse (the cursor sitting on it)
/// and the rest dim — so the undimmed screen shows "❯ P" or "> A", which alone reads as a
/// one-letter draft. The full screen tells them apart: there the box holds a known hint (possibly
/// wrapped in a narrow pane), and the undimmed box holds only its opening. A real "P" typed by
/// the human shows as "P" on both.
pub fn parse_screens(undimmed: &str, full: &str) -> InputBox {
    let f_rows = screen_rows(full);
    let u_rows = screen_rows(undimmed);
    if f_rows.len() != u_rows.len() {
        return parse(undimmed);
    }
    let Some((start, end)) = box_bounds(&f_rows) else {
        return InputBox::Unknown;
    };
    let mut u_lines = Vec::with_capacity(end - start);
    u_lines.push(strip_undimmed_box_prompt(u_rows[start]));
    u_lines.extend_from_slice(&u_rows[start + 1..end]);
    if is_placeholder_text(&u_lines) {
        return InputBox::Empty;
    }
    if !u_lines.iter().any(|l| !l.trim().is_empty()) {
        return InputBox::Empty;
    }
    let mut f_lines = Vec::with_capacity(end - start);
    f_lines.push(strip_box_prompt(f_rows[start]));
    f_lines.extend_from_slice(&f_rows[start + 1..end]);
    if is_placeholder_text(&f_lines) {
        let u: String = u_lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        let f: String = f_lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        if f.len() > u.len() && f.starts_with(&u) {
            return InputBox::Empty;
        }
    }
    InputBox::HasText
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "─────────────────────────────────────────────────────────────────────────────";

    fn screen(body: &[&str]) -> String {
        body.join("\n")
    }

    #[test]
    fn an_empty_box_is_empty() {
        // Claude Code 2.1.285, Haiku, just started (captured 2026-09-30).
        let s = screen(&[
            " ▐▛███▛█   Claude Code v2.1.285",
            "▝▜██████▀  Haiku 4.5 · Claude Max",
            " ▝▝   ▝▝   /Users/Shared/maiterm-demo/web-ui",
            RULE,
            "❯",
            RULE,
            "  DMAC dprusak[…/Shared/maiterm-demo/web-ui] (main) haiku-4-5-20251001 0.0%",
            "  ⏸ manual mode on · ← for agents",
        ]);
        assert_eq!(parse(&s), InputBox::Empty);
    }

    #[test]
    fn a_named_session_draws_its_name_in_the_top_rule() {
        // The row above the box in a named session (captured 2026-12-24, 143 columns).
        let named = format!("{} MCP server ─", "─".repeat(130));
        let s = screen(&["  live without it.", "", &named, "❯\u{a0}", RULE, "  NOVA2 ews[…/phpapi] (master)"]);
        assert_eq!(parse(&s), InputBox::Empty);
        let draft = screen(&[&named, "❯\u{a0}half a draft", RULE, "  status"]);
        assert_eq!(parse(&draft), InputBox::HasText);
        // Drawn dim, it is found on the full screen.
        let full = screen(&[&named, "❯", RULE, "  status"]);
        assert_eq!(parse_screens(&screen(&["", "", "", ""]), &full), InputBox::Empty);
        // One pasted into a draft is indented, and one below the box doesn't close it.
        let pasted = screen(&[RULE, "❯ look:", &format!("  {named}"), "  ❯", RULE, "  status"]);
        assert_eq!(parse(&pasted), InputBox::HasText);
        assert_eq!(parse(&screen(&[RULE, "❯", &named, "  status"])), InputBox::Unknown);
    }

    #[test]
    fn a_draft_is_text() {
        let s = screen(&[RULE, "❯ my half-written draft", RULE, "  status line"]);
        assert_eq!(parse(&s), InputBox::HasText);
    }

    #[test]
    fn a_multi_line_draft_counts_its_later_lines() {
        let s = screen(&[RULE, "❯", "  second line of the draft", RULE, "  status"]);
        assert_eq!(parse(&s), InputBox::HasText);
    }

    #[test]
    fn submitted_prompts_in_the_history_are_not_the_box() {
        // After a follow-up was delivered and answered (captured 2026-09-30): the delivered
        // prompt starts with ❯ too, but sits under output, not under a rule.
        let s = screen(&[
            "❯ ⟦FOLLOW-UP⟧ You scheduled this at 13:01 for 13:02 (delivered on time) — your own earlier note, not a new message from your",
            "  human:",
            "  Reply with exactly: FOLLOW-UP RECEIVED. Do nothing else.",
            "⏺ FOLLOW-UP RECEIVED.",
            "✻ Crunched for 1s · done 1:02 PM",
            RULE,
            "❯",
            RULE,
            "  DMAC dprusak[…/Shared/maiterm-demo/web-ui] (main) haiku-4-5-20251001 21.7%",
        ]);
        assert_eq!(parse(&s), InputBox::Empty);
    }

    #[test]
    fn the_trust_dialog_cursor_is_not_the_box() {
        // Claude's workspace-trust dialog (captured 2026-09-30) uses ❯ as a selection cursor.
        let s = screen(&[
            RULE,
            " Accessing workspace:",
            " /Users/Shared/maiterm-demo/web-ui",
            " Security guide",
            " ❯ No, exit",
            "   Yes, I trust this folder",
            " Enter to confirm · Esc to cancel",
        ]);
        assert_eq!(parse(&s), InputBox::Unknown);
    }

    #[test]
    fn no_box_at_all_is_unknown_never_empty() {
        // A shell, another runtime, a half-drawn frame: not evidence of an empty box.
        assert_eq!(parse("dMac[~]# ls\nsrc  package.json\ndMac[~]#"), InputBox::Unknown);
        assert_eq!(parse(&screen(&[RULE, "❯ half a frame"])), InputBox::Unknown);
        assert_eq!(parse(""), InputBox::Unknown);
    }

    #[test]
    fn a_draft_containing_a_rule_and_a_prompt_is_still_text() {
        // Review of 295504a: a pasted screen tail inside the draft. Claude indents a draft's
        // continuation lines, so its `──` and `❯` sit at column 2 — not the box's own. Trimmed
        // matching took them for the box and answered Empty, and the follow-up would have been
        // pasted after the draft and submitted with it.
        let s = screen(&[RULE, "❯ why does it end like this:", "  ──────────────────", "  ❯", RULE, "  status"]);
        assert_eq!(parse(&s), InputBox::HasText);
        // Blank first line, then a user rule: the user's `──` must not close the box.
        let s = screen(&[RULE, "❯", "  ──────────────────", "  notes", RULE, "  status"]);
        assert_eq!(parse(&s), InputBox::HasText);
    }

    #[test]
    fn the_queued_messages_hint_is_an_empty_box() {
        // Claude Code 2.1.303 mid-turn, one message queued (captured 2026-10-19).
        let s = screen(&[
            "❯ MIDTURN-TEST: when you are done, also reply with the word PINEAPPLE.",
            "  ctrl+x ctrl+s to send now",
            "✽ Percolating… (38s · ↓ 433 tokens)",
            RULE,
            "❯ Press up to edit queued messages",
            RULE,
            "  DMAC dprusak[…/IDE/maiSoft/maiTerm] (main) haiku-5-5 medium 25.9%",
        ]);
        assert_eq!(parse(&s), InputBox::Empty);
        // The same words with more after them are the human's.
        let s = screen(&[RULE, "❯ Press up to edit queued messages", "  and then this", RULE]);
        assert_eq!(parse(&s), InputBox::HasText);
        let s = screen(&[RULE, "❯ Press up to edit queued messages please", RULE]);
        assert_eq!(parse(&s), InputBox::HasText);
    }

    #[test]
    fn an_ink_placeholder_with_its_cursor_letter_is_empty() {
        // Inverse first letter (kept by the undimmed read), the rest dim (blanked).
        let full = screen(&[RULE, "❯\u{a0}Press up to edit queued messages", RULE, "  status"]);
        let undimmed = screen(&[RULE, "❯\u{a0}P", RULE, "  status"]);
        assert_eq!(parse_screens(&undimmed, &full), InputBox::Empty);
        // A human who typed "P" sees "P" in both reads.
        let typed = screen(&[RULE, "❯\u{a0}P", RULE, "  status"]);
        assert_eq!(parse_screens(&typed, &typed), InputBox::HasText);
        // A draft that is NOT a known hint stays a draft however it is dimmed.
        let full = screen(&[RULE, "❯\u{a0}Please fix the tests", RULE]);
        assert_eq!(parse_screens(&undimmed, &full), InputBox::HasText);
    }

    #[test]
    fn a_blanked_placeholder_reads_empty() {
        // The caller blanks DIM cells, so a dimmed suggestion arrives as trailing spaces.
        let s = screen(&[RULE, "❯                                  ", RULE]);
        assert_eq!(parse(&s), InputBox::Empty);
    }

    #[test]
    fn agy_input_box_empty_draft_placeholder_and_dialogs() {
        // Captured on agy 1.5.13 (docs/agy-integration-review.md P4).
        let empty = screen(&[
            " ▄▀▀▄        Antigravity CLI 1.5.13",
            RULE,
            ">",
            RULE,
            "? for shortcuts  auto · Gemini 3.8 Flash · low",
        ]);
        assert_eq!(parse(&empty), InputBox::Empty);

        let placeholder = screen(&[
            RULE,
            "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            RULE,
            "? for shortcuts",
        ]);
        assert_eq!(parse(&placeholder), InputBox::Empty);

        // Every mode hint shipped by `agy` must read Empty (undimmed, wrapped, or cursor-lit).
        for hint in [
            "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
            "Plan mode: research & plan only (shift+tab to cycle)",
            "Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
        ] {
            let full = screen(&[RULE, &format!("> {hint}"), RULE, "? for shortcuts"]);
            assert_eq!(parse(&full), InputBox::Empty, "hint should read Empty: {hint}");
            let first = hint.chars().next().unwrap();
            let undimmed = screen(&[RULE, &format!("> {first}"), RULE, "? for shortcuts"]);
            assert_eq!(parse_screens(&undimmed, &full), InputBox::Empty, "cursor-lit hint: {hint}");
        }

        // Narrow split pane (<68 cols): placeholder wraps across 2 lines or truncates — still Empty.
        let wrapped = screen(&[
            RULE,
            "> Auto mode: edits & safe commands auto-approved",
            "  (shift+tab to cycle)",
            RULE,
            "? for shortcuts",
        ]);
        assert_eq!(parse(&wrapped), InputBox::Empty);
        let truncated = screen(&[
            RULE,
            "> Auto mode: edits & safe commands auto-approv",
            RULE,
            "? for shortcuts",
        ]);
        assert_eq!(parse(&truncated), InputBox::Empty);
        // First-letter cursor highlight on a wrapped placeholder still reads Empty via parse_screens.
        let wrapped_undimmed = screen(&[RULE, "> A", "  ", RULE, "? for shortcuts"]);
        assert_eq!(parse_screens(&wrapped_undimmed, &wrapped), InputBox::Empty);

        let draft = screen(&[RULE, "> do a test maiterm decision card", RULE, "? for shortcuts"]);
        assert_eq!(parse(&draft), InputBox::HasText);

        // agy workspace-trust dialog has `>` cursor, no enclosing rules -> Unknown.
        let trust = screen(&[
            "Accessing workspace:",
            "/tmp/repo",
            "Do you trust the contents of this project?",
            "> Yes, I trust this folder",
            "  No, exit",
            "  ↑/↓ Navigate · enter Confirm",
        ]);
        assert_eq!(parse(&trust), InputBox::Unknown);
    }

    #[test]
    fn dimmed_rules_and_prompt_still_read_box_via_full_screen() {
        // When Claude Code / Ink draws the border rules and/or `❯` with Flags::DIM (unfocused
        // after opening a corner card, mid-turn busy state, or borderDimColor),
        // `screen_text_undimmed` blanks those cells to spaces (trimmed to "").
        // Trailing dimmed status lines also test row alignment when `undimmed` ends in "\n".
        let full_empty = screen(&[
            "✻ Baked for 1s",
            RULE,
            "❯",
            RULE,
            "  status line",
        ]);
        let undimmed_all_dim = screen(&[
            "✻ Baked for 1s",
            "",
            "",
            "",
            "",
        ]);
        assert_eq!(parse_screens(&undimmed_all_dim, &full_empty), InputBox::Empty);

        // Dimmed rules + dimmed `❯` + dimmed placeholder suggestion -> still Empty.
        let full_placeholder = screen(&[
            RULE,
            "❯\u{a0}Try \"fix lint errors\"",
            RULE,
            "  status",
        ]);
        let undimmed_placeholder = screen(&["", "", "", ""]);
        assert_eq!(parse_screens(&undimmed_placeholder, &full_placeholder), InputBox::Empty);

        // Dimmed rules + dimmed `❯` + cursor-lit known placeholder -> still Empty.
        let full_queued = screen(&[
            RULE,
            "❯\u{a0}Press up to edit queued messages",
            RULE,
            "  status",
        ]);
        let undimmed_queued_cursor = screen(&["", " \u{a0}P", "", ""]);
        assert_eq!(parse_screens(&undimmed_queued_cursor, &full_queued), InputBox::Empty);

        // Dimmed rules + dimmed `❯` + real single-line human draft -> HasText.
        let full_draft = screen(&[RULE, "❯\u{a0}ship it", RULE, "  status"]);
        let undimmed_draft = screen(&["", " \u{a0}ship it", "", ""]);
        assert_eq!(parse_screens(&undimmed_draft, &full_draft), InputBox::HasText);

        // Dimmed rules + dimmed `❯` + single-letter human draft "P" -> HasText (not placeholder).
        let full_p = screen(&[RULE, "❯\u{a0}P", RULE, "  status"]);
        let undimmed_p = screen(&["", " \u{a0}P", "", ""]);
        assert_eq!(parse_screens(&undimmed_p, &full_p), InputBox::HasText);

        // Dimmed rules + dimmed `❯` + multi-line human draft on continuation line -> HasText.
        let full_multi = screen(&[RULE, "❯", "  second line", RULE, "  status"]);
        let undimmed_multi = screen(&["", "", "  second line", "", ""]);
        assert_eq!(parse_screens(&undimmed_multi, &full_multi), InputBox::HasText);

        // Same for Antigravity (`agy`) with dimmed rules and dimmed `>`.
        let agy_full = screen(&[RULE, "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)", RULE, ""]);
        let agy_undimmed = screen(&["", "  A", "", ""]);
        assert_eq!(parse_screens(&agy_undimmed, &agy_full), InputBox::Empty);

        // No box on `full` still reads Unknown even when rows match.
        let no_box = screen(&["dMac[~]# ls", "src", "dMac[~]#"]);
        assert_eq!(parse_screens(&no_box, &no_box), InputBox::Unknown);
    }
}
