//! Typed planning declarations and the projected scope and default directories.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use incan_semantics_core::body_ir::{BodyIrModule, CallableParamDefault, DefaultComputation};
use internal_models::{MappedView, PreparedWireReader};
use internal_models_native::namespace_rows::{IndexedCheckedList, encode_prepared_checked_projection};

use super::super::super::{Cell, Project, executable_module_value, restore_executable_module_value, to_atom, to_cell};
use super::super::field;
use super::{NamespacePlanningError, ScopeDirectory, has_deferred_declaration, validate_scope_slots};

pub(super) static WIRE: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_namespace_plan_roster_reader);

/// Collect default computations in canonical owner and parameter order before compacting the declarations.
pub(super) fn encode_defaults(module: &BodyIrModule) -> Result<Cell, String> {
    let mut defaults = BTreeMap::new();
    for body in module.bodies.iter().filter(|body| has_deferred_declaration(body)) {
        for (index, param) in body.params.iter().enumerate() {
            if let CallableParamDefault::Source(default) = &param.default
                && defaults
                    .insert((body.direct_call_id.path(), index), default.as_ref())
                    .is_some()
            {
                return Err("multiple callable defaults for one selected parameter".into());
            }
        }
    }
    let (keys, values) = defaults
        .into_iter()
        .map(|((owner, slot), default)| {
            (
                Cell::Tuple(vec![Cell::Text(owner.to_owned()), slot.project()]),
                default.project(),
            )
        })
        .unzip();
    Ok(Cell::Record(vec![
        (field(b"owners"), Cell::List(keys)),
        (field(b"values"), Cell::List(values)),
    ]))
}

/// Write the compact checked module with exact scope bindings and independently selectable defaults.
pub(super) fn encode_roster(
    source: &str,
    module: &BodyIrModule,
    scope_digests: &[Option<String>],
    slots: &[usize],
    defaults: Cell,
) -> Result<Vec<u8>, String> {
    let wire = WIRE.as_ref().map_err(Clone::clone)?;
    let digests = scope_digests
        .iter()
        .map(|digest| match digest {
            None => Ok(Cell::None),
            Some(digest) => {
                let digest = hex::decode(digest).map_err(|error| error.to_string())?;
                Ok(Cell::Some(Box::new(Cell::Binary(digest))))
            }
        })
        .collect::<Result<_, String>>()?;
    let row = Cell::Record(vec![
        (field(b"bodyir"), executable_module_value(module)?),
        (field(b"deflts"), defaults),
        (field(b"scopes"), Cell::List(digests)),
        (field(b"slots_"), usize::project_list(slots)),
        (field(b"source"), Cell::Text(source.to_owned())),
    ]);
    encode_prepared_checked_projection(wire, &to_atom(row))
}

/// Typed reader holding the admitted descriptions and the immutable backing of one planning row.
pub(super) struct TypedRoster(IndexedCheckedList);

impl TypedRoster {
    /// Distinguish the typed envelope from the supported positional versions.
    pub(super) fn is_typed(bytes: &[u8]) -> bool {
        bytes.starts_with(b"CRMB")
    }

    /// Select the indexed default list and retain access to the separately positioned declaration and scope fields.
    pub(super) fn open(view: &MappedView) -> Result<Self, String> {
        let reader = WIRE.as_ref().map_err(Clone::clone)?;
        IndexedCheckedList::open(reader, view, b"deflts", b"values").map(Self)
    }

    /// Admit the same model from bytes before the producer publishes them to the store.
    pub(super) fn open_bytes(bytes: &[u8]) -> Result<Self, String> {
        let reader = WIRE.as_ref().map_err(Clone::clone)?;
        IndexedCheckedList::open_bytes(reader, bytes, b"deflts", b"values").map(Self)
    }

    /// Read only the fields needed to locate and authorize nominal scopes.
    pub(super) fn scope_directory(&self, source: &str) -> Result<ScopeDirectory, NamespacePlanningError> {
        validate_source(&self.0, source)?;
        read_scope_directory(&self.0).map_err(NamespacePlanningError::Projection)
    }

    /// Read only the compact checked module, leaving the defaults' indexed computations unopened.
    pub(super) fn module(&self) -> Result<BodyIrModule, String> {
        restore_executable_module_value(to_cell(self.0.field(false, b"bodyir")?)?).map_err(String::from)
    }

    /// Read the ordered default owners and verify their correspondence with the list of computations.
    pub(super) fn default_parameters(&self) -> Result<Vec<(String, usize)>, String> {
        let keys = Vec::<(String, usize)>::restore(to_cell(self.0.field(true, b"owners")?)?)?;
        if keys.len() != self.0.len()
            || keys.iter().any(|(owner, _)| owner.is_empty())
            || keys.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("invalid default parameter directory".into());
        }
        Ok(keys)
    }

    /// Restore one computation without materializing another default or the checked module.
    pub(super) fn default_computation(&self, index: usize) -> Result<DefaultComputation, String> {
        DefaultComputation::restore(to_cell(self.0.item(index)?)?)
    }
}

/// Bind this admitted planning projection to its selected source before any declaration is exposed.
pub(super) fn validate_source(rows: &IndexedCheckedList, source: &str) -> Result<(), NamespacePlanningError> {
    let owner = rows
        .field(false, b"source")
        .and_then(|value| to_cell(value).map_err(String::from))
        .and_then(String::restore)
        .map_err(NamespacePlanningError::Projection)?;
    if owner.is_empty() || owner != source {
        return Err(NamespacePlanningError::Owner(
            "planning roster belongs to another namespace".into(),
        ));
    }
    Ok(())
}

/// Read the exact scope attachments from the backing already admitted for this consumer.
pub(super) fn read_scope_directory(rows: &IndexedCheckedList) -> Result<ScopeDirectory, String> {
    let Cell::List(digests) = to_cell(rows.field(false, b"scopes")?)? else {
        return Err("planning roster has no scope digests".into());
    };
    let scopes = digests
        .into_iter()
        .map(|digest| match digest {
            Cell::None => Ok(None),
            Cell::Some(value) => match *value {
                Cell::Binary(digest) if digest.len() == 32 => Ok(Some(hex::encode(digest))),
                _ => Err("invalid planning scope digest"),
            },
            _ => Err("invalid planning scope digest"),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let slots = Vec::<usize>::restore(to_cell(rows.field(false, b"slots_")?)?)?;
    validate_scope_slots(&scopes, &slots)?;
    Ok((scopes, slots))
}
