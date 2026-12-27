//! A module's executable namespace is a directory and one item per declaration, so no count of declarations bounds it.

use super::super::Cell;
use super::decorated_growth_tests::checked_module;
use super::namespace_directory::NamespaceItems;
use super::{
    BodyIrModule, CheckedNamespaceError, ExecutableScopeRecords, GraphExecutableBodyRows,
    encode_graph_executable_namespace, open_graph_executable_scope, restore_graph_executable_namespace, to_atom,
    to_cell,
};
use crate::typechecker::dependency_interface::checked_namespace::CheckedNamespaceInterface;

pub(super) const SOURCE: &str = "src/decorated.incn";

/// A checked module of `count` one-line functions, each a copy of one checked function under its own name, and an
/// entry function that makes `calls` calls, each a copy of one checked call.
pub(super) fn repeated(count: usize, calls: usize) -> Result<BodyIrModule, Box<dyn std::error::Error>> {
    let mut module = checked_module(
        "def g0(value: int) -> int:\n    return value\n\npub def entry() -> int:\n    mut total = 0\n    total += g0(0)\n    return total\n",
    )?;
    let position = |name: &str| module.bodies.iter().position(|body| body.name == name);
    let (function, entry) = (
        position("g0").ok_or("missing g0")?,
        position("entry").ok_or("missing entry")?,
    );
    let template = module.bodies[function].clone();
    let mut entry = module.bodies[entry].clone();
    let block = std::sync::Arc::make_mut(&mut entry.block);
    // The checked entry is `mut total = 0`, the call, then the rest of its body.
    let call = block.stmts.get(1).ok_or("missing checked call")?.clone();
    block.stmts.splice(1..2, std::iter::repeat_n(call, calls));
    module.bodies = (0..count)
        .map(|index| {
            let mut body = template.clone();
            body.name = format!("g{index}");
            body
        })
        .chain(std::iter::once(entry))
        .collect();
    Ok(module)
}

/// The namespace's scopes, directory and items.
struct Stored {
    scopes: ExecutableScopeRecords,
    directory: Vec<u8>,
    items: NamespaceItems,
    count: usize,
}

impl Stored {
    /// Pack `module`'s scopes and encode its namespace, keeping the scopes, the directory, the items and their count.
    fn of(module: &mut BodyIrModule) -> Result<Self, String> {
        let scopes = ExecutableScopeRecords::pack(SOURCE, module, None)?;
        let encoded = encode_graph_executable_namespace(SOURCE, module, &scopes.digests, &scopes.slots, None)?;
        Ok(Self {
            scopes,
            directory: encoded.directory.clone(),
            items: NamespaceItems::new(&encoded),
            count: encoded.items.len(),
        })
    }

    /// Open the stored scope with `digest`; refuses a digest that was not stored.
    fn scope(&self, digest: &str) -> Result<incan_semantics_core::body_ir::SharedIdentities, String> {
        let bytes = self.scopes.values.get(digest).ok_or("missing test scope")?;
        Ok(open_graph_executable_scope(bytes, SOURCE, digest)?)
    }

    /// Restore the whole module of `namespace` from the stored directory, items and scopes.
    fn restore(&self, namespace: internal_models::NamespaceAtom) -> Result<BodyIrModule, String> {
        restore_graph_executable_namespace(
            namespace,
            SOURCE,
            |addresses| self.items.all(addresses).map_err(String::from),
            |digest| self.scope(digest),
        )
    }
}

/// 1,900 functions and an entry function calling each, refused as one record before, and 20,000 functions store one
/// item per function, reopen whole in one item demand, and read their last function in one demand that also carries
/// its scope. The directory of 20,000 holds its lists in pages: a whole restore first asks for the pages, and a read
/// first asks for the pages its function's digest and scope slot lie on.
#[test]
fn a_module_of_twenty_thousand_functions_is_stored_as_items() -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

    for (count, calls, pages) in [(1_900, 1_900, 0), (20_000, 1, 1)] {
        let mut module = repeated(count, calls)?;
        let stored = Stored::of(&mut module)?;
        assert_eq!(stored.count > count + 1, pages > 0);
        let namespace = internal_models::decode_executable_namespace_frame(&stored.directory)?;
        let restored = stored.restore(namespace)?;
        assert_eq!(stored.items.demands(), 1 + pages);
        module.published_callables.clear();
        assert_eq!(restored, module);

        let record = encode_graph_namespace_value(&internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: SOURCE.into(),
            interface: vec![1],
            body_ir: stored.directory.clone(),
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
        })
        .map_err(|error| format!("{error:?}"))?;
        let view = decode_owned_namespace_view(&record).map_err(|error| format!("{error:?}"))?;
        let rows = GraphExecutableBodyRows::open(
            &internal_models::prepare_executable_namespace_reader()?,
            &view.body_ir,
            SOURCE,
            &module.module_id,
            count + 1,
            stored.scopes.slots.len(),
        )?;
        let last = &module.bodies[count - 1];
        let last_demand = std::cell::Cell::new(0);
        let read = rows.body(count - 1, last, |demand| {
            last_demand.set(demand.items.len());
            stored.items.supply(demand, |digest| stored.scope(digest))
        })?;
        assert_eq!(read, *last);
        // The last demand carries the function's one item with its scope.
        assert_eq!(last_demand.get(), 1);
        assert_eq!(stored.items.demands(), 2 + pages * 2);
    }
    Ok(())
}

/// One function over the allowance of one stored write is refused by its name and position.
#[test]
fn a_function_over_the_allowance_of_one_write_is_named() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = repeated(2, 1)?;
    let body = &mut module.bodies[1];
    let statement = body.block.stmts.first().ok_or("missing checked statement")?.clone();
    std::sync::Arc::make_mut(&mut body.block).stmts = vec![statement; 200_000];
    let scopes = ExecutableScopeRecords::pack(SOURCE, &mut module, None)?;
    let refused = encode_graph_executable_namespace(SOURCE, &mut module, &scopes.digests, &scopes.slots, None);
    let Err(CheckedNamespaceError::Invalid(message)) = refused else {
        return Err("an oversized function was stored".into());
    };
    let start = module.bodies[1].span.start;
    assert!(
        message.starts_with(&format!(
            "function `g1` at byte {start} of module `{SOURCE}` is larger than"
        )),
        "{message}"
    );
    Ok(())
}

/// A directory written in another stored form is refused as stale before any item is read.
#[test]
fn a_directory_of_another_stored_form_is_refused_as_stale() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = repeated(2, 1)?;
    let stored = Stored::of(&mut module)?;
    let namespace = internal_models::decode_executable_namespace_frame(&stored.directory)?;
    let Cell::Record(mut fields) = to_cell(namespace)? else {
        return Err("expected a namespace record".into());
    };
    let form = fields
        .iter_mut()
        .find(|(identity, _)| *identity == u64::from_be_bytes(*b"\0\0form__"))
        .ok_or("missing stored form")?;
    form.1 = Cell::Unsigned(u64::from(CheckedNamespaceInterface::SCHEMA) - 1);
    let refused = stored.restore(to_atom(Cell::Record(fields)));
    let Err(message) = refused else {
        return Err("a stale directory was restored".into());
    };
    assert!(message.starts_with("executable namespace is stale"), "{message}");
    assert_eq!(stored.items.demands(), 0);
    Ok(())
}

/// A declaration the codec refuses for its shape is not reported as over the allowance: only a limit the codec met is.
#[test]
fn a_declaration_refused_for_its_shape_is_not_called_too_large() {
    let shape =
        super::namespace_directory::unstored("function `f`", "declaration", "invalid Crumb input for invalid_cell");
    assert!(!shape.contains("larger"), "{shape}");
    assert!(
        shape.contains("does not have the shape its stored declaration declares"),
        "{shape}"
    );
    let limit = super::namespace_directory::unstored(
        "function `f`",
        "declaration",
        "Crumb request limit exceeded: bytes (charged 9 bytes and 1 elements of an allowance of 8 bytes and 1 elements)",
    );
    assert!(
        limit.starts_with("function `f` is larger than one stored declaration admits"),
        "{limit}"
    );
}
