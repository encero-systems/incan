//! What a frame reads of a dictionary (RFC 164). A lookup lends the value that it finds. The dictionary itself answers
//! a frame that only measures, searches or walks a list of its keys or values, so nothing makes the list.

use super::lent_reads::{body, copies, settled};
use super::shared_reads;
use super::{IncanType, bir};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;

/// Frames whose dictionary answers for the list, and controls that need the list itself.
const SOURCE: &str = r#"
model Store:
    pub rows: dict[str, list[str]]
    pub seen: int

def measured(table: dict[str, str]) -> bool:
    return len(table.keys()) == len(table.values()) and bool(table.keys())

def searched(table: dict[str, str], name: str) -> bool:
    return name in table.keys() and name not in table.values() and "x" in table.values()

def named(table: dict[str, str], wanted: list[str]) -> int:
    names = table.keys()
    held = table.values()
    mut found = len(names)
    for name in wanted:
        if name in names or name in held:
            found += 1
    for name in names:
        found += len(name)
    for value in held:
        found += len(value)
    return found

def field(store: Store, name: str) -> int:
    rows = store.rows.values()
    mut found = 0
    for row in rows:
        if name in row:
            found += len(row)
    return found + len(rows)

def entry(tables: dict[str, dict[str, int]], outer: str, inner: str) -> bool:
    return inner in tables[outer].keys()

def generic[K with (Eq, Hash), V with Eq](table: dict[K, V], key: K, value: V) -> bool:
    return key in table.keys() and value in table.values()

def grown(mut table: dict[str, int], name: str) -> int:
    names = table.keys()
    size = len(names)
    table[name] = size
    return size

def ordered(table: dict[str, str]) -> list[str]:
    names = table.keys()
    return sorted(names)

def first(table: dict[str, str]) -> int:
    names = table.keys()
    return len(names) + len(names[0])

def changed(mut table: dict[str, int], name: str) -> int:
    names = table.keys()
    table[name] = 1
    return len(names)

def looped(mut table: dict[str, int]) -> int:
    names = table.keys()
    for name in names:
        table[name + "x"] = 1
    return len(table)

def captured(table: dict[str, str], name: str) -> bool:
    names = table.keys()
    find = () => name in names
    return find()
"#;

/// How many lists of keys or values a body makes, in its closures too.
fn lists(body: &bir::Body) -> usize {
    let mut statements = body.block.stmts.to_vec();
    let mut lists = 0;
    shared_reads::walk_calls_mut(&mut statements, &mut |statement| {
        if let bir::StatementKind::Call {
            callee: bir::Callee::Method(target),
            ..
        } = &statement.kind
        {
            lists += usize::from(matches!(
                target.builtin_dict(),
                Some(DictMethodId::Keys | DictMethodId::Values)
            ));
        }
    });
    lists
}

/// A dictionary that stays unchanged answers what its frame asks of its keys and values. A frame that indexes, sorts
/// or captures the list, or that changes the dictionary before its last question, gets the list.
#[test]
fn a_dictionary_answers_for_its_keys_and_values() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(SOURCE)?;
    for name in ["measured", "searched", "named", "field", "entry", "generic", "grown"] {
        let body = body(&module, name)?;
        assert_eq!(lists(body), 0, "{}", body.render_snapshot());
        assert_eq!(copies(body), 0, "{}", body.render_snapshot());
    }
    for name in ["ordered", "first", "changed", "looped", "captured"] {
        let body = body(&module, name)?;
        assert_eq!(lists(body), 1, "{}", body.render_snapshot());
    }
    Ok(())
}

/// A body that searches its dictionary instead of a list names the runtime helpers that it now calls.
#[test]
fn a_search_in_a_dictionary_names_its_helpers() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(SOURCE)?;
    let snapshot = body(&module, "searched")?.render_snapshot();
    for helper in ["dict_contains_key", "str_eq"] {
        assert!(snapshot.contains(&format!("runtime_helper({helper})")), "{snapshot}");
    }
    Ok(())
}

/// Whether each dictionary lookup of a body, in order, answers with a loan of the value it finds.
fn lent_lookups(body: &bir::Body) -> Vec<bool> {
    let mut lent = Vec::new();
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Call {
            destination: Some(place),
            callee: bir::Callee::Method(target),
            ..
        } = &statement.kind
            && target.builtin_operation() == Some(BuiltinMethodId::Dict(DictMethodId::Get))
            && let Some(answer) = place.local_id().and_then(|local| body.locals.get(local.index()))
        {
            let value = answer.ty.collection_arguments(CollectionTypeId::Option);
            lent.push(matches!(value, Some([IncanType::Ref(_)])));
        }
    });
    lent
}

/// A lookup lends the value it finds while the dictionary stays as it is, whether the answer is named, matched, asked
/// or opened. One whose value leaves the frame, or whose dictionary changes first, answers with a value of its own.
#[test]
fn a_dictionary_lookup_lends_what_the_frame_only_reads() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def named(table: dict[str, str], key: str) -> int:
    found = table.get(key)
    again = found
    match again:
        Some(value) => return len(value)
        None => return 0

def asked(table: dict[str, str], key: str) -> bool:
    return table.get(key).is_some()

def opened(table: dict[str, str], key: str, other: str) -> int:
    return len(table.get(key).unwrap()) + len(table.get(other).unwrap_or(other))

def ensured(mut table: dict[str, list[int]], key: str) -> int:
    match table.get(key):
        Some(items) => return len(items)
        None =>
            table[key] = [1]
            return 0

def kept(table: dict[str, str], key: str) -> str:
    match table.get(key):
        Some(value) => return value
        None => return key

def answered(table: dict[str, str], key: str) -> Option[str]:
    return table.get(key)

def cleared(mut table: dict[str, str], key: str) -> int:
    match table.get(key):
        Some(value) =>
            table.clear()
            return len(value)
        None => return 0

def changed(mut table: dict[str, str], key: str) -> int:
    found = table.get(key)
    table.clear()
    match found:
        Some(value) => return len(value)
        None => return 0

def number(table: dict[str, int], key: str) -> int:
    return table.get(key).unwrap_or(0)
"#;
    let module = settled(source)?;
    let expected: [(&str, &[bool]); 9] = [
        ("named", &[true]),
        ("asked", &[true]),
        ("opened", &[true, true]),
        ("ensured", &[true]),
        ("kept", &[false]),
        ("answered", &[false]),
        ("cleared", &[false]),
        ("changed", &[false]),
        ("number", &[false]),
    ];
    for (name, lent) in expected {
        let body = body(&module, name)?;
        assert_eq!(lent_lookups(body), lent, "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// A lookup also lends what it finds to a parameter that only reads it, and while the frame reads the dictionary
/// itself: a borrow serves every use that neither keeps the value nor changes the dictionary.
#[test]
fn a_dictionary_lookup_lends_to_reading_parameters() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def total(values: list[int]) -> int:
    return len(values)

def passed(table: dict[str, list[int]], key: str) -> int:
    if let Some(values) = table.get(key):
        return total(values)
    return 0

def read_beside(table: dict[str, list[int]], key: str) -> int:
    found = table.get(key)
    match found:
        Some(values) => return len(values) + len(table)
        None => return 0
"#;
    let module = settled(source)?;
    for name in ["passed", "read_beside"] {
        let body = body(&module, name)?;
        assert_eq!(lent_lookups(body), [true], "{name}: {}", body.render_snapshot());
    }
    Ok(())
}
