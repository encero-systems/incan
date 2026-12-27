//! A module's planning roster is a directory and one item per declaration, so no count of declarations bounds it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::namespace_items_tests::{SOURCE, repeated};
use super::{
    ExecutableItemAddress, ExecutableScopeRecords, NamespacePlanRoster, RosterItems, encode_namespace_plan_roster,
};
use crate::checker_records::{NamespaceDeclarationUse, NamespacePlanningError, NamespaceReceiverDemand};
use crate::typechecker::dependency_interface::checked_namespace::CheckedNamespaceInterface;

/// The roster's items by digest, counting the demands made of them.
fn counted(items: RosterItems, demands: Arc<AtomicUsize>) -> RosterItems {
    Arc::new(move |addresses: &[ExecutableItemAddress]| {
        demands.fetch_add(1, Ordering::Relaxed);
        items(addresses)
    })
}

/// 20,000 one-line functions, refused as one roster record before, store one item per function and the pages of the
/// directory's lists after them. The whole roster reopens in one demand for its pages and one for its items, and a
/// receiver read of the last function then opens one item.
#[test]
fn a_roster_of_twenty_thousand_functions_is_stored_as_items() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(CheckedNamespaceInterface::SCHEMA, 26);
    let largest_item = |count: usize| -> Result<(super::EncodedPlanRoster, usize), Box<dyn std::error::Error>> {
        let mut module = repeated(count, 1)?;
        let entry = module.bodies.last_mut().ok_or("missing entry")?;
        entry.name = "main".into();
        entry
            .canonical
            .as_mut()
            .ok_or("missing entry identity")?
            .declaration_name = "main".into();
        let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
        let encoded = encode_namespace_plan_roster(SOURCE, &mut module, &scopes, &[], None)?;
        let declarations = encoded.items.len().min(count + 1);
        let largest = encoded.items[..declarations]
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or_default();
        Ok((encoded, largest))
    };
    let count = 20_000;
    let (encoded, largest) = largest_item(count)?;
    let (_, small) = largest_item(2)?;
    assert!(encoded.items.len() > count + 1, "the directory's lists are paged");
    // No item grows with its module: the largest is the size it has in a roster of two functions.
    assert!(
        largest <= small,
        "one roster item of {count} functions holds {largest} B, of two {small} B"
    );

    let demands = Arc::new(AtomicUsize::new(0));
    let items = counted(encoded.supplier(), Arc::clone(&demands));
    let view = internal_models_native::checker_records::decode_owned_namespace_view(
        &internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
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
        .map_err(|error| format!("{error:?}"))?,
    )
    .map_err(|error| format!("{error:?}"))?;
    let roster = NamespacePlanRoster::open(view.body_ir, SOURCE, items)?;
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let none = |_: &str, _: &str, _: &str| Err(NamespacePlanningError::MissingScope);
    let whole = roster.declarations(plan_only, none)?;
    assert_eq!(whole.bodies.len(), count + 1);
    // One demand for the scope directory's pages, one for the item lists' pages, one for the items.
    assert_eq!(demands.load(Ordering::Relaxed), 3);

    let last = whole.bodies[count].canonical.clone().ok_or("missing last identity")?;
    let mut positioned = roster.positioned()?.ok_or("missing positioned declarations")?;
    // The read declaration is released before the placement finishes, as a receiver check releases it.
    let incan_semantics_core::SymbolOrigin::Module(module_path) = &last.origin else {
        return Err("entry has no source module".into());
    };
    let demand = NamespaceReceiverDemand::ProgramEntry {
        module_path,
        declaration: last.declaration_span,
    };
    {
        let first = positioned.read(demand)?.ok_or("entry was not found")?;
        let again = positioned.read(demand)?.ok_or("entry was not retained")?;
        assert!(Arc::ptr_eq(&first, &again));
    }
    assert_eq!(demands.load(Ordering::Relaxed), 4);
    let finished = roster.finish_positioned(positioned, plan_only, none)?;
    assert_eq!(finished, whole);
    assert_eq!(demands.load(Ordering::Relaxed), 5);
    Ok(())
}

/// A roster that holds a library function writes the same directory and items before and after its library moves the
/// function, and a read through the request's resolver finds it where the library declares it now.
#[test]
fn a_roster_names_a_moved_library_callable_by_its_path() -> Result<(), Box<dyn std::error::Error>> {
    use super::super::package_tables::{PackagePathNames, PackagePathResolver};
    use incan_semantics_core::body_ir::LoafCallable;
    use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolOrigin};

    let declared = |start: usize| CanonicalSymbolId {
        namespace: incan_semantics_core::SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "remote".into(),
            module_path: vec!["origin".into()],
        },
        declaration_name: "helper".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, start + 30),
    };
    let path = |identity: &CanonicalSymbolId| {
        PackageDeclarationPath::top_level(identity, None).ok_or(crate::package_paths::PackagePathRefusal::NotPackage)
    };
    let names = PackagePathNames::new(&path, Some("local"));
    let write = |start: usize| -> Result<super::EncodedPlanRoster, Box<dyn std::error::Error>> {
        let mut module = repeated(2, 1)?;
        module.loaf_callables.push(LoafCallable {
            canonical: declared(start),
            item: "remote::origin::helper".into(),
            parameters: vec![IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int)],
            return_type: IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int),
            type_parameters: Vec::new(),
            native_type_arguments: Vec::new(),
            native_callable_parameters: Vec::new(),
            parameter_defaults: Vec::new(),
            declaration_frame: None,
        });
        let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
        Ok(encode_namespace_plan_roster(
            SOURCE,
            &mut module,
            &scopes,
            &[],
            Some(&names),
        )?)
    };
    let (before, after) = (write(10)?, write(400)?);
    assert_eq!(before.directory, after.directory);
    assert_eq!(before.items, after.items);

    let resolver = PackagePathResolver::new(move |_| Ok(declared(400)));
    let view = internal_models_native::checker_records::decode_owned_namespace_view(
        &internal_models_native::checker_records::encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: after.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?,
    )
    .map_err(|error| format!("{error:?}"))?;
    let roster = NamespacePlanRoster::open(view.body_ir, SOURCE, after.supplier())?;
    let plan_only = NamespaceDeclarationUse::NativePreparation(&Default::default());
    let none = |_: &str, _: &str, _: &str| Err(NamespacePlanningError::MissingScope);
    let (read, _) = resolver.read(|| roster.declarations(plan_only, none))?;
    let read = read.map_err(|error| format!("{error:?}"))?;
    assert_eq!(read.loaf_callables.len(), 1);
    assert_eq!(read.loaf_callables[0].canonical, declared(400));
    Ok(())
}
