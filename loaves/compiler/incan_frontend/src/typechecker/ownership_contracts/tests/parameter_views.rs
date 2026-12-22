//! A returned view of a duckborrowed parameter reads that parameter's storage. Passing one element's field of the view
//! to a plain function is an ordinary read of the parameter, as it is of a local.

use super::checked;

/// A table and its returned entry view; `{owner}` declares where the table comes from.
const SOURCE: &str = "model Entry:\n    pub key: str\n    pub value: int\n\nmodel Table:\n    entries: list[Entry]\n\n    pub def entry_view(self) -> Borrowed[list[Entry]] from self.entries:\n        return self.entries\n\ndef key_length(key: str) -> int:\n    return len(key)\n\n{owner}    view = table.entry_view()\n    return key_length(view[1].key)\n";

/// The parameter's view passes its element's field like a local's view does (F40).
#[test]
fn a_parameter_view_passes_an_element_field_to_a_plain_function() -> Result<(), Box<dyn std::error::Error>> {
    for owner in [
        "def second_key_length() -> int:\n    table = Table(entries=[Entry(key=\"a\", value=1), Entry(key=\"bb\", value=2)])\n",
        "def second_key_length(table: Table) -> int:\n",
    ] {
        let source = SOURCE.replace("{owner}", owner);
        let checker = checked(&source)?;
        assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
    }
    Ok(())
}
