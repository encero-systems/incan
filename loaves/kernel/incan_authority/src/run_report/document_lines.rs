//! The report's JSON document, printed a few lines at a time in the pretty form `serde_json` prints.

use std::io::{self, Write};
use std::iter::Peekable;

use serde::Serialize;

/// How much text [`RunReport::next_lines`] gathers before it hands the lines over.
const LINES_BYTES: usize = 64 * 1024;

/// One field of the document: a value printed when the document is laid out, or a list whose items are printed as they
/// are reached.
pub(super) struct DocumentField {
    name: &'static str,
    content: Content,
}

enum Content {
    Value(Vec<u8>),
    List(List),
}

/// A list printed item by item.
struct List {
    items: Items,
    /// The start of the object that holds the list, when the list is not the field itself.
    before: &'static str,
    /// How far the list's own closing bracket is indented; its items are two further in.
    indent: &'static [u8],
    /// The rest of that object, printed after the list.
    after: String,
}

/// A list's items, each printed, and dropped, as it is reached.
type Items = Peekable<Box<dyn Iterator<Item = Result<Vec<u8>, String>>>>;

/// A field holding `value`.
pub(super) fn value(name: &'static str, value: &impl Serialize) -> Result<DocumentField, String> {
    Ok(DocumentField {
        name,
        content: Content::Value(printed(value, b"  ")?),
    })
}

/// A field holding a list of `values`.
pub(super) fn items<I>(name: &'static str, values: I) -> DocumentField
where
    I: IntoIterator<Item: Serialize>,
    I::IntoIter: 'static,
{
    DocumentField {
        name,
        content: Content::List(List {
            items: printed_items(values, b"    "),
            before: "",
            indent: b"  ",
            after: String::new(),
        }),
    }
}

/// The report's redaction section: the `withheld` dimensions, printed one by one, and how many values they count.
pub(super) fn redaction<I>(withheld: I, withheld_values: u64) -> DocumentField
where
    I: IntoIterator<Item: Serialize>,
    I::IntoIter: 'static,
{
    DocumentField {
        name: "redaction",
        content: Content::List(List {
            items: printed_items(withheld, b"      "),
            before: "{\n    \"operation_values\": \"not recorded\",\n    \"withheld\": ",
            indent: b"    ",
            after: format!(",\n    \"withheld_values\": {withheld_values}\n  }}"),
        }),
    }
}

/// `values`, each printed at `indent` when it is reached.
fn printed_items<I>(values: I, indent: &'static [u8]) -> Items
where
    I: IntoIterator<Item: Serialize>,
    I::IntoIter: 'static,
{
    let items: Box<dyn Iterator<Item = Result<Vec<u8>, String>>> =
        Box::new(values.into_iter().map(move |item| printed(&item, indent)));
    items.peekable()
}

/// A run's report, handed out as the lines of one JSON document.
pub struct RunReport {
    fields: std::vec::IntoIter<DocumentField>,
    /// The list being printed.
    list: Option<List>,
    begun: bool,
    ended: bool,
}

impl RunReport {
    /// The document of `fields`, in the order given.
    pub(super) fn of(fields: Vec<DocumentField>) -> Self {
        Self {
            fields: fields.into_iter(),
            list: None,
            begun: false,
            ended: false,
        }
    }

    /// The document's next whole lines, about 64 KiB of them, without the last one's line end; `None` once the
    /// document has ended.
    pub fn next_lines(&mut self) -> Result<Option<String>, String> {
        let mut lines = Vec::new();
        while lines.len() < LINES_BYTES && !self.ended {
            self.print_next(&mut lines)?;
        }
        if lines.pop().is_none() {
            return Ok(None);
        }
        String::from_utf8(lines).map(Some).map_err(cannot_write)
    }

    /// Print the document's next lines: its start, one list item, one list's end, one field, or its end.
    fn print_next(&mut self, lines: &mut Vec<u8>) -> Result<(), String> {
        if !self.begun {
            self.begun = true;
            lines.extend_from_slice(b"{\n");
            return Ok(());
        }
        // Whether another field follows the one being printed.
        let after: &[u8] = if self.fields.len() == 0 { b"\n" } else { b",\n" };
        if let Some(list) = &mut self.list {
            lines.extend_from_slice(list.indent);
            if let Some(item) = list.items.next() {
                lines.extend_from_slice(b"  ");
                lines.extend(item?);
                lines.extend_from_slice(if list.items.peek().is_some() { b",\n" } else { b"\n" });
            } else {
                lines.extend_from_slice(b"]");
                lines.extend_from_slice(list.after.as_bytes());
                lines.extend_from_slice(after);
                self.list = None;
            }
            return Ok(());
        }
        let Some(field) = self.fields.next() else {
            self.ended = true;
            lines.extend_from_slice(b"}\n");
            return Ok(());
        };
        let after: &[u8] = if self.fields.len() == 0 { b"\n" } else { b",\n" };
        lines.extend_from_slice(format!("  \"{}\": ", field.name).as_bytes());
        match field.content {
            Content::Value(text) => {
                lines.extend(text);
                lines.extend_from_slice(after);
            }
            Content::List(mut list) => {
                lines.extend_from_slice(list.before.as_bytes());
                if list.items.peek().is_none() {
                    lines.extend_from_slice(b"[]");
                    lines.extend_from_slice(list.after.as_bytes());
                    lines.extend_from_slice(after);
                } else {
                    lines.extend_from_slice(b"[\n");
                    self.list = Some(list);
                }
            }
        }
        Ok(())
    }
}

/// `value` in the pretty form, each of its lines after the first indented by `indent`.
fn printed(value: &impl Serialize, indent: &'static [u8]) -> Result<Vec<u8>, String> {
    let mut output = Indented {
        text: Vec::new(),
        indent,
    };
    serde_json::to_writer_pretty(&mut output, value).map_err(cannot_write)?;
    Ok(output.text)
}

/// The refusal of a report that cannot be printed.
fn cannot_write(error: impl std::fmt::Display) -> String {
    format!("cannot write the run report: {error}")
}

/// Text that indents every line after its first. JSON escapes a line end inside a text, so each one here is layout.
struct Indented {
    text: Vec<u8>,
    indent: &'static [u8],
}

impl Write for Indented {
    fn write(&mut self, written: &[u8]) -> io::Result<usize> {
        for line in written.split_inclusive(|byte| *byte == b'\n') {
            self.text.extend_from_slice(line);
            if line.ends_with(b"\n") {
                self.text.extend_from_slice(self.indent);
            }
        }
        Ok(written.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
