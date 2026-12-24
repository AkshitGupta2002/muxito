//! Terminal output sanitization.
//!
//! Captured tmux output is untrusted text: it can contain control characters
//! or escape sequences (for example a program that printed raw escapes, or
//! output produced while the pane was in copy mode). muxito never writes
//! captured text to the terminal verbatim — every preview line goes through
//! [`sanitize_text`] first, so a monitored workload cannot inject terminal
//! sequences into the dashboard.

/// Default maximum characters kept per preview line.
pub const DEFAULT_MAX_LINE_CHARS: usize = 240;

/// Remove ANSI/VT escape sequences (CSI, OSC and short escapes).
fn strip_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            // CSI: ESC [ ... final byte 0x40..=0x7e
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            // OSC / DCS / SOS / PM / APC strings: terminated by BEL or ST
            Some(']') | Some('P') | Some('X') | Some('^') | Some('_') => {
                chars.next();
                for n in chars.by_ref() {
                    if n == '\u{07}' {
                        break;
                    }
                    if n == '\u{1b}' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            // Short sequences, possibly with intermediate bytes (e.g. ESC ( B)
            Some(_) => {
                while let Some(&n) = chars.peek() {
                    if ('\u{20}'..='\u{2f}').contains(&n) {
                        chars.next();
                    } else {
                        break;
                    }
                }
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// Sanitize one captured line: strip escapes and control characters, apply
/// carriage-return overwrite semantics, expand tabs and bound the length.
pub fn sanitize_line(line: &str, max_chars: usize) -> String {
    let no_escapes = strip_escapes(line);
    // Text after the last '\r' is what a terminal would show for this line.
    let visible = match no_escapes.rfind('\r') {
        Some(idx) => &no_escapes[idx + 1..],
        None => &no_escapes,
    };
    let mut out = String::with_capacity(visible.len().min(max_chars * 2));
    let mut count = 0usize;
    for c in visible.chars() {
        if count >= max_chars {
            break;
        }
        if c == '\t' {
            for _ in 0..4 {
                if count >= max_chars {
                    break;
                }
                out.push(' ');
                count += 1;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
        count += 1;
    }
    // Right-trim trailing whitespace that terminals pad lines with.
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize captured text into at most `max_lines` display lines (the most
/// recent lines are kept).
pub fn sanitize_text(text: &str, max_lines: usize, max_chars: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let raw: Vec<&str> = text.lines().collect();
    let start = raw.len().saturating_sub(max_lines);
    raw[start..]
        .iter()
        .map(|l| sanitize_line(l, max_chars))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_colour_sequences() {
        assert_eq!(sanitize_line("\u{1b}[31mred\u{1b}[0m text", 80), "red text");
        assert_eq!(sanitize_line("\u{1b}[1;32mok\u{1b}[m", 80), "ok");
    }

    #[test]
    fn strips_osc_title_sequences() {
        assert_eq!(
            sanitize_line("\u{1b}]0;evil title\u{07}visible", 80),
            "visible"
        );
        assert_eq!(sanitize_line("\u{1b}]2;title\u{1b}\\after", 80), "after");
    }

    #[test]
    fn strips_intermediate_escapes_and_unterminated_sequences() {
        assert_eq!(sanitize_line("\u{1b}(Bhello", 80), "hello");
        // Unterminated OSC at end of line must not leak anything.
        assert_eq!(sanitize_line("start\u{1b}]0;never ends", 80), "start");
    }

    #[test]
    fn removes_control_characters_and_expands_tabs() {
        assert_eq!(sanitize_line("a\u{07}b\u{08}c", 80), "abc");
        assert_eq!(sanitize_line("x\ty", 80), "x    y");
        assert_eq!(sanitize_line("del\u{7f}ete", 80), "delete");
    }

    #[test]
    fn applies_carriage_return_overwrite() {
        assert_eq!(
            sanitize_line("Progress: 50%\rProgress: 64%", 80),
            "Progress: 64%"
        );
    }

    #[test]
    fn truncates_long_lines_and_trims_trailing_space() {
        let long = "a".repeat(500);
        assert_eq!(sanitize_line(&long, 40).chars().count(), 40);
        assert_eq!(sanitize_line("hello      ", 80), "hello");
    }

    #[test]
    fn sanitize_text_bounds_lines_and_never_keeps_escape_chars() {
        let mut text = String::new();
        for i in 0..50 {
            text.push_str(&format!("\u{1b}[33mline {i}\u{1b}[0m\n"));
        }
        let out = sanitize_text(&text, 10, 80);
        assert_eq!(out.len(), 10);
        assert_eq!(out[0], "line 40");
        assert_eq!(out[9], "line 49");
        for line in &out {
            assert!(!line.contains('\u{1b}'));
            assert!(!line.chars().any(|c| c.is_control()));
        }
        assert!(sanitize_text("a\nb", 0, 10).is_empty());
    }
}
