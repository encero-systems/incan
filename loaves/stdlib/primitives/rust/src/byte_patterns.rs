//! Match logical path byte patterns in one borrowed buffer without decoding or copying the buffer.

/// One prefix node; edges and terminal ordinals belong only to the current match operation.
#[derive(Default)]
struct Prefix {
    edges: Vec<(u8, usize)>,
    endings: Vec<usize>,
}

/// Return whether each nonempty pattern occurs in `image`, treating backslashes as slashes in both inputs.
///
/// The result has one flag per input pattern, including duplicates. Bytes outside the patterns need not be UTF-8.
/// Empty patterns never match. The buffer and pattern strings are borrowed; only the prefix index, a 256-entry
/// skip table and result flags are allocated, and all are released when the call returns.
///
/// A multi-pattern Horspool table uses the shortest pattern's prefix. A positive tail shift excludes every
/// possible match at the skipped starts. A zero shift checks the shared prefix trie, retaining every terminal,
/// including overlapping patterns and a short pattern ending within a longer one. No file is opened here.
pub fn path_pattern_matches(image: &[u8], patterns: &[String]) -> Vec<bool> {
    let mut matched = vec![false; patterns.len()];
    let Some(width) = patterns.iter().map(String::len).filter(|length| *length != 0).min() else {
        return matched;
    };
    if width > image.len() {
        return matched;
    }
    // ---- Shared prefixes and conservative skips ----
    let mut shifts = [width; 256];
    let mut prefixes = vec![Prefix::default()];
    for (ordinal, pattern) in patterns.iter().enumerate() {
        if pattern.is_empty() {
            continue;
        }
        let mut state = 0;
        for (offset, byte) in pattern.bytes().enumerate() {
            let byte = separator(byte);
            if offset < width {
                let shift = width - offset - 1;
                shifts[usize::from(byte)] = shifts[usize::from(byte)].min(shift);
            }
            let next = child(&prefixes[state], byte).unwrap_or_else(|| {
                let next = prefixes.len();
                prefixes.push(Prefix::default());
                prefixes[state].edges.push((byte, next));
                next
            });
            state = next;
        }
        prefixes[state].endings.push(ordinal);
    }

    // ---- Matches in the borrowed image ----
    // The cursor only advances. Lookahead verifies a possible prefix without making another buffer or file read.
    let mut start = 0;
    let last = image.len() - width;
    while start <= last {
        let shift = shifts[usize::from(separator(image[start + width - 1]))];
        if shift != 0 {
            start += shift;
            continue;
        }
        let mut state = 0;
        for &byte in &image[start..] {
            let Some(next) = child(&prefixes[state], separator(byte)) else {
                break;
            };
            state = next;
            for &ordinal in &prefixes[state].endings {
                matched[ordinal] = true;
            }
            if prefixes[state].edges.is_empty() {
                break;
            }
        }
        start += 1;
    }
    matched
}

/// Follow one bounded byte-alphabet edge without hashing or allocating during the scan.
fn child(prefix: &Prefix, byte: u8) -> Option<usize> {
    prefix
        .edges
        .iter()
        .find_map(|&(edge, next)| (edge == byte).then_some(next))
}

/// Logical path separators have one byte identity on every host; all other bytes retain theirs.
fn separator(byte: u8) -> u8 {
    if byte == b'\\' { b'/' } else { byte }
}

#[cfg(test)]
mod tests {
    use super::{path_pattern_matches, separator};

    /// Compare complete per-pattern results with independent byte membership, including every short buffer over
    /// an alphabet containing both separators, binary data and overlapping letters.
    #[test]
    fn patterns_match_independent_membership() -> Result<(), Box<dyn std::error::Error>> {
        let patterns = [
            vec![
                "source/main.incn",
                "main.incn",
                "in.incn",
                "source/unused.incn",
                "source/main.incn",
                "",
            ],
            vec!["ab", "aba", "ba", "a/b", "a\\b", "x"],
            vec!["a", "aaa", "a/b", "", "source/日本.incn"],
            vec!["", ""],
            Vec::new(),
        ];
        let mut buffers: Vec<Vec<u8>> = vec![
            b"\xff<source\\main.incn>\xfe".to_vec(),
            "<source/日本.incn>source/main.incn".as_bytes().to_vec(),
            b"ababaaaa/b".to_vec(),
            b"source/main.incn".to_vec(),
        ];

        // ---- Exhaustive short binary inputs ----
        for length in 0..=6 {
            for mut encoded in 0..5usize.pow(length) {
                let mut bytes = vec![0; usize::try_from(length)?];
                for byte in &mut bytes {
                    *byte = [0, b'a', b'b', b'/', b'\\'][encoded % 5];
                    encoded /= 5;
                }
                buffers.push(bytes);
            }
        }

        // ---- Independent membership for every pattern ----
        for names in patterns {
            let names = names.into_iter().map(str::to_owned).collect::<Vec<_>>();
            for image in &buffers {
                let expected = names
                    .iter()
                    .map(|name| {
                        let pattern = name.bytes().map(separator).collect::<Vec<_>>();
                        !pattern.is_empty()
                            && image
                                .windows(pattern.len())
                                .any(|window| window.iter().copied().map(separator).eq(pattern.iter().copied()))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(path_pattern_matches(image, &names), expected, "{image:?}: {names:?}");
            }
        }
        Ok(())
    }
}
