//! The typed frame list of a namespace's planning record: what a frame's statements add to layout selection.

use incan_semantics_core::{
    CanonicalSymbolId, IncanType, decode_checked_declaration_identity, encode_checked_declaration_identity,
};
use internal_models_native::namespace_nominal_records::{
    CallableParameterUses, FrameCarrierRead, FrameDemandFacts, FrameMemberRead, FrameMemberReceiver, GenericCallFacts,
    NominalFrameFacts, decode_nominal_frame_atoms, encode_nominal_frame_atoms,
};

use super::super::{Cell, Project, read_fields, to_atom, to_cell};
use super::field;

const FRAMES: u64 = field(b"frames");

/// Publish checked type and member facts without serializing an executable body.
pub fn encode_nominal_frames(frames: &[NominalFrameFacts]) -> Result<Vec<u8>, String> {
    let rows = frames.iter().map(|frame| {
        Cell::Tuple(vec![
            frame.owner.project(),
            encode_checked_declaration_identity(&frame.canonical).project(),
            frame.local_count.project(),
            Cell::List(frame.generic_calls.iter().map(project_generic_call).collect()),
            project_demands(&frame.demands),
        ])
    });
    encode_nominal_frame_atoms(&to_atom(Cell::Record(vec![(FRAMES, Cell::List(rows.collect()))])))
}

/// Decode the exact ordered frame facts of a selected source revision.
pub fn decode_nominal_frames(bytes: &[u8]) -> Result<Vec<NominalFrameFacts>, String> {
    let Cell::Record(fields) = to_cell(decode_nominal_frame_atoms(bytes)?)? else {
        return Err("expected the namespace nominal frame record".into());
    };
    let [frames] = read_fields(fields, [FRAMES])?;
    let frames = restore_rows(frames, restore_frame)?;
    if frames.windows(2).any(|pair| pair[0].owner >= pair[1].owner) {
        return Err("invalid or duplicate namespace nominal frame order".into());
    }
    Ok(frames)
}

/// Restore a list whose rows share one reader.
fn restore_rows<T>(value: Cell, restore: impl FnMut(Cell) -> Result<T, String>) -> Result<Vec<T>, String> {
    let Cell::List(rows) = value else {
        return Err("expected a namespace nominal frame list".into());
    };
    rows.into_iter().map(restore).collect()
}

/// Restore the checked member, carrier and generic demands for this exact frame.
fn restore_frame(row: Cell) -> Result<NominalFrameFacts, String> {
    let Cell::Tuple(fields) = row else {
        return Err("expected a namespace nominal frame tuple".into());
    };
    let [owner, canonical, local_count, calls, demands] =
        fields.try_into().map_err(|_| "invalid namespace nominal frame tuple")?;
    let owner = String::restore(owner)?;
    let local_count = usize::restore(local_count)?;
    if owner.is_empty() {
        return Err("invalid namespace nominal frame owner".into());
    }
    let demands = restore_demands(demands)?;
    if let Some(family) = invalid_demand_family(&demands, local_count) {
        return Err(format!(
            "namespace demand names a local outside its authored frame: {family} in `{owner}`"
        ));
    }
    Ok(NominalFrameFacts {
        canonical: restore_identity(&String::restore(canonical)?)?,
        local_count,
        generic_calls: restore_rows(calls, restore_generic_call)?,
        demands,
        owner,
    })
}

/// Name the first demand family that refers to a slot outside the frame's `locals`, so a record that names one can be
/// traced to the producer of that family. Specialization can change the types at published slots but not their count.
fn invalid_demand_family(demands: &FrameDemandFacts, locals: usize) -> Option<&'static str> {
    let invalid = |slot| slot >= locals;
    if demands
        .receiver_aliases
        .iter()
        .any(|&(local, source)| invalid(local) || invalid(source))
    {
        Some("receiver alias")
    } else if demands.carriers.iter().any(|read| {
        matches!(read, FrameCarrierRead::Iteration(Some(slot)) | FrameCarrierRead::MatchBinding(slot)
            | FrameCarrierRead::StoredWalk(slot) if invalid(*slot))
    }) {
        Some("carrier read")
    } else if demands.members.iter().any(|read| {
        matches!(&read.receiver, FrameMemberReceiver::Local(slot) | FrameMemberReceiver::Fields { local: slot, .. }
            if invalid(*slot))
    }) {
        Some("member read")
    } else if demands.callable_uses.keys().copied().any(invalid) {
        Some("callable parameter")
    } else {
        None
    }
}

/// Project a frame's demands in their declared field order.
fn project_demands(demands: &FrameDemandFacts) -> Cell {
    Cell::Tuple(vec![
        demands.generator.project(),
        demands.receiver_aliases.project(),
        Cell::List(demands.carriers.iter().map(project_carrier_read).collect()),
        Cell::List(demands.members.iter().map(project_member_read).collect()),
        Cell::List(demands.callable_uses.iter().map(project_callable_uses).collect()),
    ])
}

/// Restore a frame's demands from their declared field order.
fn restore_demands(value: Cell) -> Result<FrameDemandFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace frame demands".into());
    };
    let [generator, receiver_aliases, carriers, members, callable_uses] =
        fields.try_into().map_err(|_| "invalid namespace frame demand fields")?;
    let uses = restore_rows(callable_uses, restore_callable_uses)?;
    if uses.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err("unordered or duplicate callable parameter entry".into());
    }
    Ok(FrameDemandFacts {
        generator: bool::restore(generator)?,
        receiver_aliases: Vec::<(usize, usize)>::restore(receiver_aliases)?,
        carriers: restore_rows(carriers, restore_carrier_read)?,
        members: restore_rows(members, restore_member_read)?,
        callable_uses: uses.into_iter().collect(),
    })
}

/// Project one callable parameter's invocations and forwarding targets beside its slot.
fn project_callable_uses((slot, uses): (&usize, &CallableParameterUses)) -> Cell {
    let forwards = uses.forwards.iter().map(|(target, parameter)| {
        Cell::Tuple(vec![
            encode_checked_declaration_identity(target).project(),
            parameter.project(),
        ])
    });
    Cell::Tuple(vec![
        slot.project(),
        Cell::Tuple(vec![
            uses.invokes.project(),
            Cell::List(forwards.collect()),
            uses.mutable.project(),
        ]),
    ])
}

/// Restore one callable parameter's uses before the planner can bind a supplier.
fn restore_callable_uses(value: Cell) -> Result<(usize, CallableParameterUses), String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid callable parameter entry".into());
    };
    let [slot, Cell::Tuple(uses)] = <[Cell; 2]>::try_from(fields).map_err(|_| "invalid callable parameter fields")?
    else {
        return Err("invalid callable parameter uses".into());
    };
    let [invokes, forwards, mutable] = uses.try_into().map_err(|_| "invalid callable parameter use fields")?;
    let slot = usize::restore(slot)?;
    let invokes = Vec::<(usize, Vec<usize>)>::restore(invokes)?;
    let forwards = Vec::<(String, usize)>::restore(forwards)?
        .into_iter()
        .map(|(target, parameter)| Ok((restore_identity(&target)?, parameter)))
        .collect::<Result<_, String>>()?;
    let mutable = bool::restore(mutable)?;
    Ok((
        slot,
        CallableParameterUses {
            invokes,
            forwards,
            mutable,
        },
    ))
}

/// Project the checked target locator and open type arguments needed by the generic layout worklist.
fn project_generic_call(call: &GenericCallFacts) -> Cell {
    Cell::Tuple(vec![
        call.target.as_ref().map(encode_checked_declaration_identity).project(),
        call.receiver.project(),
        IncanType::project_list(&call.arguments),
        call.rebindable.project(),
    ])
}

/// Read a checked generic demand without reconstructing the statement or its executable arguments.
fn restore_generic_call(value: Cell) -> Result<GenericCallFacts, String> {
    let Cell::Tuple(cells) = value else {
        return Err("expected a namespace nominal generic call".into());
    };
    let [target, receiver, arguments, rebindable] =
        cells.try_into().map_err(|_| "invalid nominal generic call tuple")?;
    Ok(GenericCallFacts {
        target: Option::<String>::restore(target)?
            .as_deref()
            .map(restore_identity)
            .transpose()?,
        receiver: Option::<IncanType>::restore(receiver)?,
        arguments: IncanType::restore_list(arguments)?,
        rebindable: bool::restore(rebindable)?,
    })
}

/// Encode one carrier action and only the arguments its checked shape permits.
fn project_carrier_read(read: &FrameCarrierRead) -> Cell {
    let (tag, target, types, local, rebindable) = match read {
        FrameCarrierRead::Call {
            target,
            arguments,
            rebindable,
        } => (
            0i64,
            Some(encode_checked_declaration_identity(target)),
            arguments.as_slice(),
            None,
            *rebindable,
        ),
        FrameCarrierRead::Argument(ty) => (1, None, std::slice::from_ref(ty), None, false),
        FrameCarrierRead::Iteration(item) => (2, None, &[][..], *item, false),
        FrameCarrierRead::MatchBinding(local) => (3, None, &[][..], Some(*local), false),
        FrameCarrierRead::StoredWalk(local) => (4, None, &[][..], Some(*local), false),
    };
    Cell::Tuple(vec![
        tag.project(),
        target.project(),
        IncanType::project_list(types),
        local.project(),
        rebindable.project(),
    ])
}

/// Validate the exact fields of a typed carrier demand before planning applies it.
fn restore_carrier_read(value: Cell) -> Result<FrameCarrierRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace carrier demand".into());
    };
    let [tag, target, types, local, rebindable] = fields
        .try_into()
        .map_err(|_| "invalid namespace carrier demand fields")?;
    let target = Option::<String>::restore(target)?;
    let mut types = IncanType::restore_list(types)?;
    let local = Option::<usize>::restore(local)?;
    let rebindable = bool::restore(rebindable)?;
    match (i64::restore(tag)?, target, local, rebindable) {
        (0, Some(target), None, rebindable) => Ok(FrameCarrierRead::Call {
            target: restore_identity(&target)?,
            arguments: types,
            rebindable,
        }),
        (1, None, None, false) if types.len() == 1 => Ok(FrameCarrierRead::Argument(
            types.pop().ok_or("missing namespace argument carrier")?,
        )),
        (2, None, local, false) if types.is_empty() => Ok(FrameCarrierRead::Iteration(local)),
        (3, None, Some(local), false) if types.is_empty() => Ok(FrameCarrierRead::MatchBinding(local)),
        (4, None, Some(local), false) if types.is_empty() => Ok(FrameCarrierRead::StoredWalk(local)),
        _ => Err("invalid namespace carrier demand shape".into()),
    }
}

/// Project the checked target and exactly one supplier of its receiver type, retaining the field identities in order.
fn project_member_read(read: &FrameMemberRead) -> Cell {
    let (local, path, token) = match &read.receiver {
        FrameMemberReceiver::Local(local) => (Some(*local), &[][..], Cell::None),
        FrameMemberReceiver::Fields { local, path } => (Some(*local), path.as_slice(), Cell::None),
        FrameMemberReceiver::Token(ty) => (None, &[][..], Cell::Some(Box::new(ty.project()))),
    };
    Cell::Tuple(vec![
        encode_checked_declaration_identity(&read.target).project(),
        local.project(),
        Cell::List(
            path.iter()
                .map(|field| encode_checked_declaration_identity(field).project())
                .collect(),
        ),
        token,
    ])
}

/// Restore a selected method receiver while refusing a missing or ambiguous supplier.
fn restore_member_read(value: Cell) -> Result<FrameMemberRead, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace member demand".into());
    };
    let [target, local, path, token] = fields
        .try_into()
        .map_err(|_| "invalid namespace member demand fields")?;
    let path = Vec::<String>::restore(path)?;
    let receiver = match (
        Option::<usize>::restore(local)?,
        path.as_slice(),
        Option::<IncanType>::restore(token)?,
    ) {
        (Some(local), [], None) => FrameMemberReceiver::Local(local),
        (Some(local), _, None) => FrameMemberReceiver::Fields {
            local,
            path: path
                .iter()
                .map(|field| restore_identity(field))
                .collect::<Result<_, _>>()?,
        },
        (None, [], Some(token)) => FrameMemberReceiver::Token(token),
        _ => return Err("namespace member demand has no unique receiver".into()),
    };
    Ok(FrameMemberRead {
        target: restore_identity(&String::restore(target)?)?,
        receiver,
    })
}

/// Validate the canonical symbol spelling used by this producer's positioned facts.
fn restore_identity(token: &str) -> Result<CanonicalSymbolId, String> {
    decode_checked_declaration_identity(token)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "namespace nominal selection has no canonical identity".to_owned())
}

#[cfg(test)]
#[path = "nominal_planning_tests.rs"]
mod tests;
