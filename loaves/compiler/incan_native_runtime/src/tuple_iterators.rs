//! Zip list snapshots, enumerate lists, bytes and text, and draw Unicode scalars from borrowed text one at a time.

use incan_std_primitives::iter::{Generator, nonnegative_count};

use crate::integer_helpers::int_length;

/// Independently clonable zip cursors with the legacy polling order: left before right.
#[derive(Clone, Debug)]
pub struct ZipLists<T, U> {
    pub left: Vec<T>,
    pub right: Vec<U>,
    pub left_index: i64,
    pub right_index: i64,
}

/// Retain both source snapshots with their cursors at the beginning, polling neither.
pub fn zip_lists<T: Clone, U: Clone>(left: Vec<T>, right: Vec<U>) -> ZipLists<T, U> {
    ZipLists {
        left,
        right,
        left_index: 0,
        right_index: 0,
    }
}

/// Clone both snapshots and cursors without polling either source.
pub fn clone_zip<T: Clone, U: Clone>(values: &ZipLists<T, U>) -> ZipLists<T, U> {
    values.clone()
}

/// Poll one pair: advance the left cursor, then the right one, and append both owned items only when both exist.
pub fn poll_zip<T: Clone, U: Clone>(values: &mut ZipLists<T, U>, output: &mut Vec<(T, U)>) -> bool {
    let Some(first) = values.left.get(nonnegative_count(values.left_index)).cloned() else {
        return false;
    };
    values.left_index += 1;
    let Some(second) = values.right.get(nonnegative_count(values.right_index)).cloned() else {
        return false;
    };
    values.right_index += 1;
    output.push((first, second));
    true
}

/// Defer the remaining pairs, moving the snapshots out at their cursors without drawing an item now.
pub fn zip_lists_generator<T: Clone + 'static, U: Clone + 'static>(values: ZipLists<T, U>) -> Generator<(T, U)> {
    let left = values.left.into_iter().skip(nonnegative_count(values.left_index));
    let right = values.right.into_iter().skip(nonnegative_count(values.right_index));
    Generator::new(left.zip(right))
}

/// The materialized `(index, item)` pairs of a borrowed list.
pub fn enumerate_list<T: Clone>(values: &Vec<T>) -> Vec<(i64, T)> {
    values
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, item)| (int_length(index), item))
        .collect()
}

/// Byte enumeration items as source integers.
pub fn enumerate_bytes(values: &Vec<u8>) -> Vec<(i64, i64)> {
    values
        .iter()
        .enumerate()
        .map(|(index, byte)| (int_length(index), i64::from(*byte)))
        .collect()
}

/// Unicode scalar strings with their zero-based positions, built in one pass over the text.
pub fn enumerate_text(values: &String) -> Vec<(i64, String)> {
    values
        .chars()
        .enumerate()
        .map(|(index, item)| (int_length(index), String::from(item)))
        .collect()
}

/// The Unicode scalar that starts at a text cursor's byte offset, if one does.
fn scalar_at(values: &str, offset: i64) -> Option<char> {
    values.get(nonnegative_count(offset)..)?.chars().next()
}

/// The byte width of the Unicode scalar at a text cursor's offset, or 0 once the cursor has passed the last one.
pub fn text_scalar_width(values: &String, offset: i64) -> i64 {
    scalar_at(values, offset).map_or(0, |item| int_length(item.len_utf8()))
}

/// The Unicode scalar at a text cursor's offset as its own string, drawn when the loop reaches it.
pub fn text_scalar_at(values: &String, offset: i64) -> String {
    scalar_at(values, offset).map(String::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{enumerate_text, text_scalar_at, text_scalar_width};

    /// Each Unicode scalar is its own item: a combining mark stays separate and a supplementary-plane scalar whole.
    #[test]
    fn text_scalars_are_drawn_one_at_a_time() {
        let text = String::from("e\u{301}😀a");
        let (mut offset, mut items) = (0, Vec::new());
        loop {
            let width = text_scalar_width(&text, offset);
            if width == 0 {
                break;
            }
            items.push(text_scalar_at(&text, offset));
            offset += width;
        }
        assert_eq!(items, ["e", "\u{301}", "😀", "a"]);
        assert_eq!(text_scalar_width(&String::new(), 0), 0);
        assert_eq!(
            enumerate_text(&text),
            [(0, "e"), (1, "\u{301}"), (2, "😀"), (3, "a")].map(|(index, item)| (index, String::from(item)))
        );
        assert!(enumerate_text(&String::new()).is_empty());
    }
}
