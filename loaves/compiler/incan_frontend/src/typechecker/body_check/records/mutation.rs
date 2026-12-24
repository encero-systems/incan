//! Completed mutation facts as primitive rows: known bodies, direct changes, reassigned locals, forwarded parameters,
//! the arguments whose refusal waits for the module's effects and the `mut` markers of the callables the body names.

use super::imported_members::package_method_parameters;
use super::input_flow::Reader;
use super::{NodeBindingError, Positions, Rows, span_of};
use crate::diagnostics::errors::MutArgumentPlace;
use crate::typechecker::body_check::BodyLocal;
use crate::typechecker::ownership_contracts::mutation::{
    ArgumentPlace, MarkedCallees, MutParamForward, PendingMutArgument, RecordedMutation, marked_parameters,
};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};
use std::collections::{BTreeMap, BTreeSet};

/// Keep deterministic owner membership, changed-parameter inventories, reassigned local declarations, forwarded
/// parameters, undecided arguments and the markers of the callables named.
pub(super) fn project(positions: &Positions, local: &BodyLocal, fields: &mut Rows) -> Result<(), NodeBindingError> {
    let mutation = local
        .mutation
        .record_projection()
        .ok_or(NodeBindingError::Unsupported("mutation facts"))?;
    let marked = marked_callees(positions, local, &mutation);
    if !marked.is_empty() {
        let mut row = vec![
            "mutation".into(),
            positions.nodes.anchor(local.owner)?.path,
            "marked-callees".into(),
            marked.len().to_string(),
        ];
        for (callee, parameters) in marked {
            row.extend([positions.identity(&callee)?, parameters.len().to_string()]);
            for (position, name) in parameters {
                row.extend([position.to_string(), name]);
            }
        }
        fields.push(row);
    }
    for owner in mutation.bodies {
        fields.push(vec![
            "effect".into(),
            String::new(),
            positions.identity(&owner)?,
            "checked".into(),
        ]);
    }
    for (owner, parameters) in mutation.changed {
        let mut row = owner_row(positions, &owner, "changed")?;
        row.push(parameters.len().to_string());
        row.extend(parameters);
        fields.push(row);
    }
    for span in mutation.reassigned {
        fields.push(vec![
            "mutation".into(),
            positions.nodes.anchor(span)?.path,
            "reassigned".into(),
            "true".into(),
        ]);
    }
    let mut forwards = BTreeMap::<_, Vec<_>>::new();
    for forward in &mutation.forwards {
        forwards.entry(&forward.owner).or_default().push(forward);
    }
    for (owner, forwards) in forwards {
        let mut row = owner_row(positions, owner, "forwards")?;
        row.push(forwards.len().to_string());
        for forward in forwards {
            row.extend([
                forward.param.clone(),
                positions.identity(&forward.callee)?,
                forward.callee_param.clone(),
            ]);
            optional(
                forward
                    .through_local
                    .map(|local| Ok(positions.nodes.anchor(local)?.path)),
                &mut row,
            )?;
        }
        fields.push(row);
    }
    for argument in &mutation.arguments {
        fields.push(argument_row(positions, argument)?);
    }
    Ok(())
}

/// The current markers of every callable a body's references, forwarded parameters and undecided arguments name.
///
/// The markers decide which arguments the body's check looks at, so they are inputs of the body although another
/// declaration owns them: a record keeps them, and a restored body with other markers is checked again. A function
/// called through its module's name comes with the markers the module gave when the name was resolved. A package's
/// method comes with the type or trait that declares it, whose layout carries the markers. A method another module's
/// interface publishes needs none, because its key carries its signature.
pub(super) fn marked_callees(positions: &Positions, local: &BodyLocal, mutation: &RecordedMutation) -> MarkedCallees {
    let references = &local.references;
    let mut named: BTreeMap<_, _> = mutation.callees().map(|callee| (callee, None)).collect();
    for (site, callee) in &references.resolved_identities {
        let owner = references.stable_declaration_contexts.get(site);
        let known = named.entry(callee).or_default();
        *known = known.or(owner.map(|context| &context.owner));
    }
    let checker = positions.checker;
    let callable = |callee: &CanonicalSymbolId| {
        matches!(
            callee.kind,
            SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
        )
    };
    named
        .into_iter()
        .filter(|(callee, _)| callable(callee))
        .filter_map(|(callee, owner)| {
            let marked = checker.declared_markers(callee).or_else(|| match owner {
                Some(owner) => Some(marked_parameters(&package_method_parameters(checker, owner, callee)?)),
                None => match checker.symbols.record_function(callee) {
                    Some(info) => Some(marked_parameters(&info.params)),
                    None => Some(checker.module_member(callee)?.marked.clone()),
                },
            })?;
            (!marked.is_empty()).then(|| (callee.clone(), marked))
        })
        .collect()
}

/// Read the markers a record holds.
pub(super) fn read_marked_callees(positions: &Positions, values: &[String]) -> Result<MarkedCallees, NodeBindingError> {
    let mut reader = Reader::new(positions, values);
    let mut marked = MarkedCallees::new();
    for _ in 0..reader.count()? {
        let callee = reader.identity()?;
        let parameters = (0..reader.count()?)
            .map(|_| Ok((reader.number()?, reader.token()?.to_owned())))
            .collect::<Result<_, NodeBindingError>>()?;
        if marked.insert(callee, parameters).is_some() {
            return Err(NodeBindingError::MissingNode);
        }
    }
    reader.finish()?;
    Ok(marked)
}

/// Start a row for one owner's facts at the owner's own node.
fn owner_row(
    positions: &Positions,
    owner: &CanonicalSymbolId,
    selector: &str,
) -> Result<Vec<String>, NodeBindingError> {
    Ok(vec![
        "mutation".into(),
        positions.nodes.anchor(span_of(owner))?.path,
        selector.into(),
        positions.identity(owner)?,
    ])
}

/// Write `some` and a value, or `none`.
fn optional(value: Option<Result<String, NodeBindingError>>, row: &mut Vec<String>) -> Result<(), NodeBindingError> {
    match value {
        Some(value) => row.extend(["some".into(), value?]),
        None => row.push("none".into()),
    }
    Ok(())
}

/// One undecided argument at its own node; the selector keeps its order within the body.
fn argument_row(positions: &Positions, argument: &PendingMutArgument) -> Result<Vec<String>, NodeBindingError> {
    let mut row = vec![
        "mutation".into(),
        positions.nodes.anchor(argument.span)?.path,
        format!("argument:{:08}", argument.order),
    ];
    optional(
        argument.callee.as_ref().map(|callee| positions.identity(callee)),
        &mut row,
    )?;
    row.extend([
        argument.callee_name.clone(),
        argument.param.clone(),
        argument.position.to_string(),
    ]);
    match &argument.place {
        ArgumentPlace::Temporary => row.push("temporary".into()),
        ArgumentPlace::Mutable { forwarded_param } => {
            row.push("mutable".into());
            optional(forwarded_param.clone().map(Ok), &mut row)?;
        }
        ArgumentPlace::Immutable { binding } => {
            row.push("immutable".into());
            optional(binding.clone().map(Ok), &mut row)?;
        }
        ArgumentPlace::Detached { place } => match place {
            // A binding and its fields are places of their own, which the immutable form records.
            MutArgumentPlace::Binding(_) | MutArgumentPlace::Field => {
                return Err(NodeBindingError::InvalidField("detached argument place".into()));
            }
            MutArgumentPlace::Element => row.push("element".into()),
            MutArgumentPlace::Static => row.push("static".into()),
            MutArgumentPlace::LoopVariable { name, destructured } => {
                row.extend(["loop-variable".into(), name.clone(), destructured.to_string()]);
            }
            MutArgumentPlace::Captured(name) => row.extend(["captured".into(), name.clone()]),
        },
    }
    optional(argument.uncopyable_type.clone().map(Ok), &mut row)?;
    row.push(argument.shared_native_field.to_string());
    optional(
        argument
            .through_local
            .map(|local| Ok(positions.nodes.anchor(local)?.path)),
        &mut row,
    )?;
    Ok(row)
}

/// Rebuild one supported mutation row without asking the current checker for any effect payload.
pub(super) fn restore(
    positions: &Positions,
    value: &mut RecordedMutation,
    row: &[String],
) -> Result<(), NodeBindingError> {
    let span = positions.span(&row[1])?;
    let mut reader = Reader::new(positions, &row[3..]);
    match row[2].as_str() {
        "changed" => {
            let owner = reader.identity()?;
            if span_of(&owner) != span {
                return Err(NodeBindingError::WrongOwner);
            }
            let mut parameters = BTreeSet::new();
            let mut previous = String::new();
            for _ in 0..reader.count()? {
                let name = reader.token()?.to_owned();
                if name <= previous {
                    return Err(NodeBindingError::MissingNode);
                }
                previous = name.clone();
                parameters.insert(name);
            }
            if value.changed.insert(owner, parameters).is_some() {
                return Err(NodeBindingError::MissingNode);
            }
        }
        "reassigned" => {
            if !reader.boolean()? || !value.reassigned.insert(span) {
                return Err(NodeBindingError::MissingNode);
            }
        }
        "forwards" => {
            let owner = reader.identity()?;
            if span_of(&owner) != span {
                return Err(NodeBindingError::WrongOwner);
            }
            for _ in 0..reader.count()? {
                value.forwards.push(MutParamForward {
                    owner: owner.clone(),
                    param: reader.token()?.to_owned(),
                    callee: reader.identity()?,
                    callee_param: reader.token()?.to_owned(),
                    through_local: reader.optional(Reader::span)?,
                });
            }
        }
        selector => {
            let order = selector
                .strip_prefix("argument:")
                .and_then(|order| order.parse::<usize>().ok())
                .filter(|order| *selector == format!("argument:{order:08}"))
                .ok_or(NodeBindingError::MissingNode)?;
            value.arguments.push(PendingMutArgument {
                order,
                callee: reader.optional(Reader::identity)?,
                callee_name: reader.token()?.to_owned(),
                param: reader.token()?.to_owned(),
                position: reader.number()?,
                place: argument_place(&mut reader)?,
                uncopyable_type: reader.optional(name)?,
                shared_native_field: reader.boolean()?,
                span,
                through_local: reader.optional(Reader::span)?,
            });
        }
    }
    reader.finish()
}

/// Read a name or a spelled type.
fn name(reader: &mut Reader<'_>) -> Result<String, NodeBindingError> {
    Ok(reader.token()?.to_owned())
}

/// Read how an argument relates to its caller's storage.
fn argument_place(reader: &mut Reader<'_>) -> Result<ArgumentPlace, NodeBindingError> {
    let place = match reader.token()? {
        "temporary" => return Ok(ArgumentPlace::Temporary),
        "mutable" => {
            return Ok(ArgumentPlace::Mutable {
                forwarded_param: reader.optional(name)?,
            });
        }
        "immutable" => {
            return Ok(ArgumentPlace::Immutable {
                binding: reader.optional(name)?,
            });
        }
        "element" => MutArgumentPlace::Element,
        "static" => MutArgumentPlace::Static,
        "loop-variable" => MutArgumentPlace::LoopVariable {
            name: name(reader)?,
            destructured: reader.boolean()?,
        },
        "captured" => MutArgumentPlace::Captured(name(reader)?),
        _ => return Err(NodeBindingError::MissingNode),
    };
    Ok(ArgumentPlace::Detached { place })
}

/// Put a restored body's arguments back in the order the calls were checked, refusing a gap or a repeated position.
pub(super) fn ordered_arguments(value: &mut RecordedMutation) -> Result<(), NodeBindingError> {
    value.arguments.sort_by_key(|argument| argument.order);
    let in_order = |(order, argument): (usize, &PendingMutArgument)| argument.order == order;
    if value.arguments.iter().enumerate().all(in_order) {
        Ok(())
    } else {
        Err(NodeBindingError::InvalidField("mutation argument order".into()))
    }
}
