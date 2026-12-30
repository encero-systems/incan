//! Oven's readers of a namespace directory, in Incan, read a paged directory's items and scopes through its pages.

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use super::namespace_items_tests::{SOURCE, repeated};
use super::{ExecutableScopeRecords, encode_graph_executable_namespace};

/// A namespace of 20,000 functions names its list pages level by level, and its items and scopes read back through
/// them in their stored order; without its pages the directory is refused.
#[test]
fn a_paged_directory_reads_its_items_through_its_pages() -> Result<(), Box<dyn std::error::Error>> {
    let count = 20_000;
    let mut module = repeated(count, 1)?;
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
    let encoded = encode_graph_executable_namespace(SOURCE, &mut module, &scopes.digests, &scopes.slots, None)?;
    let record =
        internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: encoded.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?;
    let view = internal_models_native::checker_records::decode_owned_namespace_view(&record)
        .map_err(|error| format!("{error:?}"))?
        .body_ir;
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let stored: HashMap<String, Vec<u8>> = encoded
        .items
        .iter()
        .map(|bytes| (hex::encode(Sha256::digest(bytes)), bytes.clone()))
        .collect();

    let mut pages = HashMap::new();
    assert!(internal_models::read_executable_namespace_items(&reader, &view, &pages).is_err());
    let mut rounds = 0;
    loop {
        let walked = internal_models::read_executable_namespace_pages(&reader, &view, &pages)?;
        if walked.missing.is_empty() {
            let pages: std::collections::BTreeSet<String> = encoded.items[count + 1..]
                .iter()
                .map(|bytes| hex::encode(Sha256::digest(bytes)))
                .collect();
            let read: std::collections::BTreeSet<String> = walked.read.into_iter().collect();
            assert_eq!(read, pages);
            break;
        }
        rounds += 1;
        for digest in walked.missing {
            pages.insert(digest.clone(), stored.get(&digest).ok_or("missing page")?.clone());
        }
    }
    assert_eq!(rounds, 1);
    let items = internal_models::read_executable_namespace_items(&reader, &view, &pages)?;
    let expected: Vec<String> = encoded.items[..count + 1]
        .iter()
        .map(|bytes| hex::encode(Sha256::digest(bytes)))
        .collect();
    assert_eq!(items.into_iter().map(|item| item.digest).collect::<Vec<_>>(), expected);
    let fields = internal_models::read_executable_namespace_scopes(&reader, &view, &pages)?;
    let internal_models::NamespaceAtom::Items(read) = &fields[1] else {
        return Err("expected the scope digests".into());
    };
    assert_eq!(read.len(), scopes.digests.len());
    Ok(())
}
