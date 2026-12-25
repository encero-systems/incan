//! Shared source-security facts used by the lexer and every tool that displays source values.

use std::borrow::Cow;

/// Return the Unicode name of a `Bidi_Control` character, or `None` for an ordinary scalar.
pub fn bidirectional_control_name(character: char) -> Option<&'static str> {
    match character {
        '\u{061c}' => Some("ARABIC LETTER MARK"),
        '\u{200e}' => Some("LEFT-TO-RIGHT MARK"),
        '\u{200f}' => Some("RIGHT-TO-LEFT MARK"),
        '\u{202a}' => Some("LEFT-TO-RIGHT EMBEDDING"),
        '\u{202b}' => Some("RIGHT-TO-LEFT EMBEDDING"),
        '\u{202c}' => Some("POP DIRECTIONAL FORMATTING"),
        '\u{202d}' => Some("LEFT-TO-RIGHT OVERRIDE"),
        '\u{202e}' => Some("RIGHT-TO-LEFT OVERRIDE"),
        '\u{2066}' => Some("LEFT-TO-RIGHT ISOLATE"),
        '\u{2067}' => Some("RIGHT-TO-LEFT ISOLATE"),
        '\u{2068}' => Some("FIRST STRONG ISOLATE"),
        '\u{2069}' => Some("POP DIRECTIONAL ISOLATE"),
        _ => None,
    }
}

/// Spell one Unicode scalar as Incan's visible, lowercase source escape.
pub fn unicode_scalar_escape(character: char) -> String {
    format!("\\u{{{:x}}}", u32::from(character))
}

/// Replace every bidirectional control in displayed text with its visible Incan escape.
///
/// The borrowed fast path keeps ordinary hover text and metadata allocation-free. Callers that display source-derived
/// values must use this boundary so an escaped value can never reorder the surrounding tool output. Text for a terminal
/// goes through [`escape_controls`] instead.
pub fn escape_bidirectional_controls(text: &str) -> Cow<'_, str> {
    escape_where(text, |_, character| bidirectional_control_name(character).is_some())
}

/// Replace every character that could drive the reader's terminal with its visible Incan escape: the C0 and C1 control
/// characters, DEL and the bidirectional controls. A tab and a line break, LF or CRLF, stay as they are.
///
/// Everything a diagnostic shows of the source, or of a name or value from it, goes through here, so that a source file
/// can neither recolor, move nor hide what a tool prints about it.
pub fn escape_controls(text: &str) -> Cow<'_, str> {
    escape_where(text, |index, character| drives_terminal(text, index, character))
}

/// Whether [`escape_controls`] shows `character`, found at byte `index` of `text`, as an escape.
fn drives_terminal(text: &str, index: usize, character: char) -> bool {
    match character {
        '\t' | '\n' => false,
        '\r' => !text[index..].starts_with("\r\n"),
        _ => character.is_control() || bidirectional_control_name(character).is_some(),
    }
}

/// Replace the characters that `is_shown` selects, given their byte offset, with their visible Incan escape.
fn escape_where(text: &str, is_shown: impl Fn(usize, char) -> bool) -> Cow<'_, str> {
    if !text.char_indices().any(|(index, character)| is_shown(index, character)) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for (index, character) in text.char_indices() {
        if is_shown(index, character) {
            escaped.push_str(&unicode_scalar_escape(character));
        } else {
            escaped.push(character);
        }
    }
    Cow::Owned(escaped)
}

/// Project one source byte offset into the text that [`escape_controls`] gives for the source.
pub fn escaped_offset(text: &str, offset: usize) -> usize {
    let bounded = offset.min(text.len());
    let mut projected = 0;
    for (index, character) in text.char_indices() {
        if index >= bounded {
            break;
        }
        projected += if drives_terminal(text, index, character) {
            unicode_scalar_escape(character).len()
        } else {
            character.len_utf8()
        };
    }
    projected
}

#[cfg(test)]
mod tests {
    use super::{
        bidirectional_control_name, escape_bidirectional_controls, escape_controls, escaped_offset,
        unicode_scalar_escape,
    };

    /// The RFC 175 control set is complete and display never returns a raw control.
    #[test]
    fn bidirectional_controls_have_names_and_visible_escapes() {
        let controls = [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
            '\u{2067}', '\u{2068}', '\u{2069}',
        ];
        for control in controls {
            assert!(bidirectional_control_name(control).is_some());
            let source = format!("left{control}right");
            let displayed = escape_bidirectional_controls(&source);
            assert_eq!(displayed, format!("left{}right", unicode_scalar_escape(control)));
        }
        assert_eq!(escaped_offset("a\u{202e}b", 4), 9);
    }

    /// Every C0 and C1 character and DEL is shown as its escape, but for a tab and a line break. A carriage return that
    /// ends no line moves a terminal back over what it printed, so it is shown too.
    #[test]
    fn a_terminal_gets_no_control_character() {
        for code in (0..0x20).chain(0x7f..0xa0) {
            let Some(control) = char::from_u32(code) else {
                continue;
            };
            let source = format!("left{control}right");
            let expected = match control {
                '\t' | '\n' => source.clone(),
                _ => format!("left{}right", unicode_scalar_escape(control)),
            };
            assert_eq!(escape_controls(&source), expected);
            assert_eq!(
                escaped_offset(&source, source.len() - 5),
                expected.len() - 5,
                "U+{code:04X}"
            );
        }
        assert_eq!(escape_controls("a\r\nb\r"), "a\r\nb\\u{d}");
        assert_eq!(escape_controls("größe 日本 \u{202e}"), "größe 日本 \\u{202e}");
    }
}
