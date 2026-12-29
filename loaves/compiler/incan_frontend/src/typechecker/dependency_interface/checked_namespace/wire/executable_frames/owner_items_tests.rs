//! A graph owner row names its body as the module's body item, so a body is stored once; reading an owner asks once,
//! for its body item and its scope together.

use super::decorated_growth_tests::checked_module;
use super::{
    BodyIrModule, ExecutableItemDemand, ExecutableItemSupply, ExecutableOwnerInputs, ExecutableScopeRecords, ItemBytes,
    encode_graph_executable_namespace, open_graph_executable_owner, open_graph_executable_scope,
    prepare_graph_executable_owner,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const SOURCE: &str = "src/owners.incn";
const PROGRAM: &str = "model Point:\n    x: int\n\ndef first(point: Point) -> int:\n    return point.x\n\n\
                       def second(value: int) -> int:\n    return value\n\ndef third(point: Point) -> Point:\n    \
                       return point\n";

/// A module's owner rows, the items they name by digest, and its namespace directory and item digests.
struct Owners {
    rows: Vec<Vec<u8>>,
    items: BTreeMap<String, ItemBytes>,
    directory: Vec<u8>,
    directory_items: BTreeSet<String>,
}

/// Encode the namespace and one graph owner row per body, each with `meaning` as its only varying provenance.
fn owners(
    module: &mut BodyIrModule,
    scopes: &ExecutableScopeRecords,
    meaning: Option<&str>,
) -> Result<Owners, Box<dyn std::error::Error>> {
    let encoded = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots, None)?;
    let directory_items = encoded
        .items
        .iter()
        .map(|item| hex::encode(Sha256::digest(item)))
        .collect();
    let module_id = module.module_id.clone();
    let mut rows = Vec::new();
    let mut items = BTreeMap::new();
    for (index, body) in module.bodies.iter_mut().enumerate() {
        let identity = format!("function:owners::{}", body.name);
        let owner = prepare_graph_executable_owner(
            ExecutableOwnerInputs {
                module: &module_id,
                source: SOURCE,
                identity: &identity,
                physical_inputs: None,
                meaning,
                coordinates: &[],
                call_witness: None,
                scope_digest: scopes.digests[scopes.slots[index]].as_deref(),
            },
            body,
            None,
        )?
        .encode()?;
        let item = owner.item.ok_or("a graph owner names its body item")?;
        items.insert(hex::encode(Sha256::digest(&item)), ItemBytes::from(item.as_slice()));
        rows.push(owner.row);
    }
    Ok(Owners {
        rows,
        items,
        directory: encoded.directory,
        directory_items,
    })
}

/// Each owner's body is its namespace's body item, and only an owner's provenance changes when its meaning does: the
/// owner rows differ while the items and the namespace directory bytes stay equal.
#[test]
fn an_owner_names_its_namespace_body_item_and_a_provenance_change_moves_only_the_owner()
-> Result<(), Box<dyn std::error::Error>> {
    // Captured from executable representation 77 with its stored native meaning; never decode that layout now.
    let earlier = include_bytes!("fixtures/owner-with-native-meaning.crumb");
    assert!(
        open_graph_executable_owner(earlier).is_err(),
        "the earlier owner layout must have no current decoder"
    );
    let mut module = checked_module(PROGRAM)?;
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
    let before = owners(&mut module, &scopes, None)?;
    let changed = format!("sha256:{}", hex::encode(Sha256::digest(b"another meaning")));
    let after = owners(&mut module, &scopes, Some(&changed))?;
    assert_eq!(before.items.len(), module.bodies.len());
    for digest in before.items.keys() {
        assert!(
            before.directory_items.contains(digest),
            "an owner's body item is not its namespace's body item, so the body is stored twice"
        );
    }
    assert_eq!(after.items, before.items, "a provenance change moved a body item");
    assert_eq!(
        after.directory, before.directory,
        "a provenance change moved the namespace directory"
    );
    for (old, new) in before.rows.iter().zip(&after.rows) {
        assert_ne!(old, new, "the owner row did not record its new provenance");
    }
    Ok(())
}

/// Reading k owners asks k times, each demand carrying the owner's body item and, when it has one, its scope; the
/// scoped demands are exactly the scope reads owners with inline bodies made before, so no owner asks twice.
#[test]
fn reading_k_owners_asks_once_per_owner_for_its_body_and_scope() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = checked_module(PROGRAM)?;
    // `second` reads no nominal type, so its owner has no scope to ask for.
    let second = module
        .bodies
        .iter_mut()
        .find(|body| body.name == "second")
        .ok_or("missing second")?;
    second.named_type_identities = Default::default();
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
    let stored = owners(&mut module, &scopes, None)?;
    let scoped = scopes.slots[..module.bodies.len()]
        .iter()
        .filter(|slot| scopes.digests[**slot].is_some())
        .count();
    assert!(
        scoped > 0 && scoped < module.bodies.len(),
        "the fixture needs owners with and without a scope, and has {scoped} scoped of {}",
        module.bodies.len()
    );
    let mut demands = 0;
    let mut scope_demands = 0;
    for (row, body) in stored.rows.iter().zip(&module.bodies) {
        let owner = open_graph_executable_owner(row)?;
        let opened = owner.restore(|demand: ExecutableItemDemand<'_>| {
            demands += 1;
            assert_eq!(demand.items.len(), 1, "a demand carries exactly the owner's body item");
            scope_demands += usize::from(demand.scope.is_some());
            let items = demand
                .items
                .iter()
                .map(|address| stored.items.get(&address.digest).cloned().ok_or("missing owner item"))
                .collect::<Result<_, _>>()?;
            let scope = demand
                .scope
                .map(|digest| {
                    let bytes = scopes.values.get(digest).ok_or("missing owner scope")?;
                    open_graph_executable_scope(bytes, SOURCE, digest).map_err(String::from)
                })
                .transpose()?;
            Ok(ExecutableItemSupply { items, scope })
        })?;
        assert_eq!(&opened.frame.body, body);
    }
    assert_eq!(demands, module.bodies.len());
    assert_eq!(scope_demands, scoped);
    Ok(())
}
