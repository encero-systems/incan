//! Project authored nominal-frame inputs through the same typed dictionary as checked Body IR.

use incan_semantics_core::{CanonicalSymbolId, IncanType, decode_incan_symbol_identity, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::{
    GenericCallFacts, NominalFrameFacts, SelectedMember, decode_nominal_frame_atoms, encode_nominal_frame_atoms,
};

use super::super::{Cell, Project, read_fields, to_atom, to_cell};
use super::field;

const FRAMES: u64 = field(b"frames");

/// Publish checked type and member facts without serializing an executable body.
pub fn encode_nominal_frames(frames: &[NominalFrameFacts]) -> Result<Vec<u8>, String> {
    let rows = frames.iter().map(|frame| {
        let members = frame.members.iter().map(|member| {
            Cell::Tuple(vec![
                Cell::Text(encode_incan_symbol_identity(&member.identity)),
                member.receiver.project(),
            ])
        });
        Cell::Tuple(vec![
            frame.owner.project(),
            Cell::Text(encode_incan_symbol_identity(&frame.canonical)),
            IncanType::project_list(&frame.locals),
            frame.result.project(),
            frame.has_receiver.project(),
            Cell::List(members.collect()),
            Cell::List(frame.generic_calls.iter().map(project_generic_call).collect()),
        ])
    });
    encode_nominal_frame_atoms(&to_atom(Cell::Record(vec![(FRAMES, Cell::List(rows.collect()))])))
}

/// Project the checked target locator and open type arguments needed by the generic layout worklist.
fn project_generic_call(call: &GenericCallFacts) -> Cell {
    Cell::Tuple(vec![
        call.target.as_ref().map(encode_incan_symbol_identity).project(),
        call.receiver.project(),
        IncanType::project_list(&call.arguments),
        call.rebindable.project(),
    ])
}

/// Decode the exact ordered frame facts of a selected source revision.
pub fn decode_nominal_frames(bytes: &[u8]) -> Result<Vec<NominalFrameFacts>, String> {
    let Cell::Record(fields) = to_cell(decode_nominal_frame_atoms(bytes)?)? else {
        return Err("expected the namespace nominal frame record".into());
    };
    let [frames] = read_fields(fields, [FRAMES])?;
    let Cell::List(rows) = frames else {
        return Err("expected a namespace nominal frame list".into());
    };
    let frames = rows.into_iter().map(restore_frame).collect::<Result<Vec<_>, _>>()?;
    if frames.windows(2).any(|pair| pair[0].owner >= pair[1].owner) {
        return Err("invalid or duplicate namespace nominal frame order".into());
    }
    Ok(frames)
}

/// Restore storage, the declaring receiver and each checked member without reading a source body.
fn restore_frame(row: Cell) -> Result<NominalFrameFacts, String> {
    let Cell::Tuple(fields) = row else {
        return Err("expected a namespace nominal frame tuple".into());
    };
    let [owner, canonical, locals, result, has_receiver, members, calls] =
        fields.try_into().map_err(|_| "invalid namespace nominal frame tuple")?;
    let owner = String::restore(owner)?;
    let locals = IncanType::restore_list(locals)?;
    let has_receiver = bool::restore(has_receiver)?;
    if owner.is_empty() || (has_receiver && locals.is_empty()) {
        return Err("invalid namespace nominal frame owner or receiver".into());
    }
    let members = Vec::<(String, IncanType)>::restore(members)?
        .into_iter()
        .map(|(token, receiver)| {
            let identity = restore_identity(&token)?;
            Ok::<_, String>(SelectedMember { identity, receiver })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Cell::List(calls) = calls else {
        return Err("invalid namespace nominal generic calls".into());
    };
    Ok(NominalFrameFacts {
        owner,
        canonical: restore_identity(&String::restore(canonical)?)?,
        locals,
        result: IncanType::restore(result)?,
        has_receiver,
        members,
        generic_calls: calls.into_iter().map(restore_generic_call).collect::<Result<_, _>>()?,
    })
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

/// Validate the canonical symbol spelling used by this producer's positioned facts.
fn restore_identity(token: &str) -> Result<CanonicalSymbolId, String> {
    decode_incan_symbol_identity(token)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "namespace nominal selection has no canonical identity".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{GenericCallFacts, NominalFrameFacts, SelectedMember, decode_nominal_frames, encode_nominal_frames};
    use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, generic};

    /// Preserve checked frame storage and a named member selection without any executable frame.
    #[test]
    fn nominal_frames_preserve_checked_types_and_members() -> Result<(), String> {
        let canonical = CanonicalSymbolId::module_declaration(
            vec!["frame".into()],
            "read",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(1, 21),
        );
        let receiver = generic("View".to_owned(), vec![IncanType::TypeVar("T".to_owned())]);
        let frame = NominalFrameFacts {
            owner: "frame::read@1..21".to_owned(),
            canonical: canonical.clone(),
            locals: vec![receiver.clone(), IncanType::Ref(Box::new(receiver.clone()))],
            result: IncanType::SelfType,
            has_receiver: true,
            members: vec![SelectedMember {
                identity: canonical.generated_member("borrow", SemanticSourceTargetKind::Method),
                receiver,
            }],
            generic_calls: vec![GenericCallFacts {
                target: Some(canonical),
                receiver: None,
                arguments: vec![IncanType::TypeVar("T".to_owned())],
                rebindable: true,
            }],
        };
        let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
        assert_eq!(decode_nominal_frames(&encoded)?, vec![frame]);
        Ok(())
    }
}
