//! Typed checked callback defaults in one nominal-frame demand record.

use std::collections::BTreeMap;

use incan_semantics_core::{CanonicalSymbolId, IncanType};
use internal_models_native::namespace_nominal_records::{
    CallableDefaultInputs, CallableParameterUses, CallableSupplier, CallableSupply,
};

use super::{Cell, Project, field, read_fields};

const PARAMETERS: u64 = field(b"params");
const SUPPLIES: u64 = field(b"supply");
const INVOCATIONS: u64 = field(b"invoks");
const FORWARDS: u64 = field(b"forwds");
const MUTABLE: u64 = field(b"mutabl");
const NAMED: u64 = field(b"named_");
const FORWARDED: u64 = field(b"frwdrd");
const TARGET: u64 = field(b"target");
const TYPE_ARGUMENTS: u64 = field(b"tyargs");
const SLOT: u64 = field(b"slot__");

impl Project for CallableDefaultInputs {
    /// Carry parameter uses and call-site suppliers as separate fields under the selected frame.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (PARAMETERS, project_directory(&self.parameters)),
            (SUPPLIES, project_directory(&self.supplies)),
        ])
    }

    /// Keep a malformed directory attached to its selected logical field.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("invalid callable_defaults record".into());
        };
        let [parameters, supplies] =
            read_fields(fields, [PARAMETERS, SUPPLIES]).map_err(|why| format!("callable_defaults: {why}"))?;
        Ok(Self {
            parameters: restore_directory(parameters).map_err(|why| format!("callable_defaults.parameters: {why}"))?,
            supplies: restore_directory(supplies).map_err(|why| format!("callable_defaults.supplies: {why}"))?,
        })
    }
}

/// Emit slot-keyed entries in numeric order with one typed value per parameter or call site.
fn project_directory<T: Project>(directory: &BTreeMap<usize, T>) -> Cell {
    Cell::List(
        directory
            .iter()
            .map(|(slot, value)| Cell::Tuple(vec![slot.project(), value.project()]))
            .collect(),
    )
}

/// Restore the stable slot order, refusing a duplicate or reordered entry.
fn restore_directory<T: Project>(value: Cell) -> Result<BTreeMap<usize, T>, String> {
    let entries = Vec::<(usize, T)>::restore(value)?;
    if entries.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err("unordered or duplicate callable default entry".into());
    }
    Ok(entries.into_iter().collect())
}

impl Project for CallableParameterUses {
    /// Preserve the source slots and forwarding identities the checker resolved for one callable parameter.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (INVOCATIONS, self.invokes.project()),
            (FORWARDS, self.forwards.project()),
            (MUTABLE, self.mutable.project()),
        ])
    }

    /// Restore the three independent parameter fields before the planner can bind a supplier.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("invalid callable parameter use record".into());
        };
        let [invokes, forwards, mutable] = read_fields(fields, [INVOCATIONS, FORWARDS, MUTABLE])?;
        Ok(Self {
            invokes: Vec::<(usize, Vec<usize>)>::restore(invokes).map_err(|why| format!("invokes: {why}"))?,
            forwards: Vec::<(CanonicalSymbolId, usize)>::restore(forwards).map_err(|why| format!("forwards: {why}"))?,
            mutable: bool::restore(mutable).map_err(|why| format!("mutable: {why}"))?,
        })
    }
}

impl Project for CallableSupply {
    /// Bind one receiving parameter to the supplier's closed alternative.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![self.parameter.project(), self.source.project()])
    }

    /// Restore the supplier only for the corresponding receiving parameter.
    fn restore(value: Cell) -> Result<Self, String> {
        let (parameter, source) = <(usize, CallableSupplier)>::restore(value)?;
        Ok(Self { parameter, source })
    }
}

impl Project for CallableSupplier {
    /// Distinguish an exact named declaration from a forwarded caller parameter.
    fn project(&self) -> Cell {
        match self {
            Self::Named(target, types) => Cell::Variant(
                NAMED,
                vec![(TARGET, target.project()), (TYPE_ARGUMENTS, types.project())],
            ),
            Self::Forwarded(slot) => Cell::Variant(FORWARDED, vec![(SLOT, slot.project())]),
        }
    }

    /// Decode only the payload dictated by this supplier's selected case.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Variant(tag, fields) = value else {
            return Err("invalid callable supplier alternative".into());
        };
        match tag {
            NAMED => {
                let [target, types] =
                    read_fields(fields, [TARGET, TYPE_ARGUMENTS]).map_err(|why| format!("named supplier: {why}"))?;
                Ok(Self::Named(
                    CanonicalSymbolId::restore(target)?,
                    IncanType::restore_list(types)?,
                ))
            }
            FORWARDED => {
                let [slot] = read_fields(fields, [SLOT]).map_err(|why| format!("forwarded supplier: {why}"))?;
                usize::restore(slot).map(Self::Forwarded)
            }
            _ => Err("unknown callable supplier alternative".into()),
        }
    }
}
