//! What a terminal shows: whether it takes color codes, and how many cells a text fills.

use std::io::IsTerminal;

use unicode_width::UnicodeWidthChar;

/// Whether color codes may be written to standard error: it is a terminal that acts on them, and `NO_COLOR` is unset.
///
/// A Windows console acts on them only in one mode, which its programs switch on and which may be off. This switches it
/// on, as other compilers do, and answers `false` where the console has no such mode: there the codes would be printed
/// as text.
pub fn standard_error_takes_color() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stderr().is_terminal() && host::acts_on_codes()
}

/// The cells that `text` fills in one line. A wide character, such as a Chinese one, fills two, and a combining mark
/// none. A tab counts as one, since its width depends on where it stands.
pub(super) fn shown_width(text: &str) -> usize {
    text.chars()
        .map(|character| character.width().unwrap_or(usize::from(character == '\t')))
        .sum()
}

/// Blank text as wide as `text`: tabs stay, so both lines reach the same tab stops, and all else becomes spaces.
pub(super) fn blank_as_wide(text: &str) -> String {
    let mut blank = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\t' => blank.push('\t'),
            _ => blank.extend(std::iter::repeat_n(' ', character.width().unwrap_or(0))),
        }
    }
    blank
}

#[cfg(not(windows))]
mod host {
    //! Every terminal acts on color codes.

    /// Nothing has to be switched on.
    pub(super) fn acts_on_codes() -> bool {
        true
    }
}

#[cfg(windows)]
mod host {
    //! The mode of a Windows console.

    use std::os::windows::io::{AsRawHandle, RawHandle};

    /// `ENABLE_VIRTUAL_TERMINAL_PROCESSING`: the console acts on escape codes.
    const ACTS_ON_CODES: u32 = 4;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// Read the mode of a console; 0 when `console` is none.
        fn GetConsoleMode(console: RawHandle, mode: *mut u32) -> i32;
        /// Set the mode of a console; 0 when it has no such mode.
        fn SetConsoleMode(console: RawHandle, mode: u32) -> i32;
    }

    /// Switch the mode on unless it is. A terminal that is no console, such as one that talks through a pipe, acts on
    /// the codes itself.
    pub(super) fn acts_on_codes() -> bool {
        let console = std::io::stderr().as_raw_handle();
        let mut mode = 0;
        // SAFETY: the handle is this process's own, and `mode` is one writable integer.
        if unsafe { GetConsoleMode(console, &raw mut mode) } == 0 {
            return true;
        }
        // SAFETY: the call changes one flag of the console that the handle names.
        mode & ACTS_ON_CODES != 0 || unsafe { SetConsoleMode(console, mode | ACTS_ON_CODES) } != 0
    }
}

#[cfg(test)]
mod tests {
    use super::{blank_as_wide, shown_width};

    /// Narrow, wide, combining and tab characters fill the cells a terminal gives them.
    #[test]
    fn a_text_fills_the_cells_a_terminal_gives_it() {
        for (text, cells) in [
            ("", 0),
            ("abc", 3),
            ("é", 1),
            ("e\u{301}", 1),
            ("日本", 4),
            ("\t", 1),
            ("🦀", 2),
        ] {
            assert_eq!(shown_width(text), cells, "{text:?}");
        }
        assert_eq!(blank_as_wide("a\té日e\u{301}"), " \t    ");
    }
}
