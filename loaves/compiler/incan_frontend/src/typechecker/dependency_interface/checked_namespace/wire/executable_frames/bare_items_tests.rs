//! Each item of a namespace is a bare value read under the namespace reader's dictionary: no item repeats the
//! dictionary's reference list, and an unchanged declaration keeps its item's bytes across edits of its module.

use super::namespace_directory::NamespaceItems;
use super::namespace_items_tests::{SOURCE, repeated};
use super::{
    BodyIrModule, ExecutableScopeRecords, encode_graph_executable_namespace, open_graph_executable_scope,
    restore_graph_executable_namespace,
};
use crate::typechecker::dependency_interface::checked_namespace::CheckedNamespaceInterface;
use std::collections::BTreeSet;

/// The single row that held the 1,900-function module before its namespace was stored as items.
const SINGLE_ROW_BYTES: usize = 1_580_000;

/// A one-line function's item, which repeated the dictionary's reference list of about 7 KB before.
const FUNCTION_ITEM_BYTES: usize = 2_048;

/// The 1,900-function module's directory and items together stay within 1.2 times the single row it replaced, and
/// each one-line function is one small item.
#[test]
fn a_namespace_of_bare_items_stays_within_the_size_of_its_single_row() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(CheckedNamespaceInterface::SCHEMA, 26);
    let mut module = repeated(1_900, 1_900)?;
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
    let encoded = encode_graph_executable_namespace(SOURCE, &mut module, &scopes.digests, &scopes.slots, None)?;
    let stored = encoded.directory.len() + encoded.items.iter().map(Vec::len).sum::<usize>();
    assert!(
        stored * 5 <= SINGLE_ROW_BYTES * 6,
        "directory and items hold {stored} B"
    );
    // The last item is the entry function with its 1,900 calls.
    let functions = &encoded.items[..encoded.items.len() - 1];
    let largest = functions.iter().map(Vec::len).max().ok_or("no function items")?;
    assert!(
        largest < FUNCTION_ITEM_BYTES,
        "a one-line function's item is {largest} B"
    );
    Ok(())
}

/// Editing one function and adding another changes two items; every other item keeps its bytes, and the earlier
/// namespace's items still restore under today's reader.
#[test]
fn an_edited_function_is_one_new_item() -> Result<(), Box<dyn std::error::Error>> {
    let encode = |module: &mut BodyIrModule| -> Result<_, String> {
        let scopes = ExecutableScopeRecords::pack(SOURCE, module, None).map_err(|error| format!("{error:?}"))?;
        let encoded = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots, None)
            .map_err(|error| format!("{error:?}"))?;
        Ok((scopes, encoded))
    };
    let mut before = repeated(50, 1)?;
    let (scopes, old) = encode(&mut before)?;
    let mut after = before.clone();
    let mut edited = after.bodies[7].clone();
    edited.name = "renamed".into();
    after.bodies[7] = edited;
    let mut added = after.bodies[0].clone();
    added.name = "added".into();
    after.bodies.insert(50, added);
    let (_, new) = encode(&mut after)?;
    let old_items: BTreeSet<&Vec<u8>> = old.items.iter().collect();
    let changed = new.items.iter().filter(|item| !old_items.contains(item)).count();
    assert_eq!(changed, 2);

    let items = NamespaceItems::new(&old);
    let restored = restore_graph_executable_namespace(
        internal_models::decode_executable_namespace_frame(&old.directory)?,
        SOURCE,
        |addresses| items.all(addresses).map_err(String::from),
        |digest| {
            let bytes = scopes.values.get(digest).ok_or("missing test scope")?;
            Ok(open_graph_executable_scope(bytes, SOURCE, digest)?)
        },
    )?;
    before.published_callables.clear();
    assert_eq!(restored, before);
    Ok(())
}
