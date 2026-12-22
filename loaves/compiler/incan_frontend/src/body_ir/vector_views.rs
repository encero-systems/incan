//! A list input the body hands to a checked Rust call as a native vector (`Vec[T]`, `Borrowed[Vec[T]]` or
//! `BorrowedMut[Vec[T]]`) must receive the caller's vector: a slice has no vector to view, and a copy would lose the
//! caller's storage, capacity included. The fact is recorded on the parameter, where the provider frame and every
//! caller read the same declaration.

use std::collections::HashMap;

use incan_lang::lang::types::collections::CollectionTypeId;

use super::{BodyBuilder, IncanType, bir};

impl BodyBuilder<'_, '_> {
    /// Remember the roots of the arguments a checked Rust call takes as native vectors, by native parameter slot.
    pub(super) fn retain_vector_views(
        &mut self,
        parameters: &[IncanType],
        operands: &[bir::ArgumentElement],
        binding: &bir::ArgumentBinding,
    ) {
        for (position, operand) in operands.iter().enumerate() {
            let slot = match binding {
                bir::ArgumentBinding::Resolved { arguments, .. } => {
                    arguments.get(position).map_or(position, |argument| argument.slot)
                }
                _ => position,
            };
            if let (Some(bir::Operand::Place(read)), Some(parameter)) = (operand.as_one(), parameters.get(slot))
                && native_vector(parameter)
                && let Some(root) = read.place.local_id()
            {
                self.vector_view_sources.push(root);
            }
        }
    }
}

/// Mark each list parameter whose value reaches a native vector view, directly or through local aliases.
pub(super) fn retain_vector_inputs(
    params: &mut [bir::CallableParam],
    statements: &[bir::Statement],
    sources: &[bir::LocalId],
) {
    if sources.is_empty() {
        return;
    }
    let roots = alias_roots([statements]);
    for source in sources {
        let root = *roots.get(source).unwrap_or(source);
        if let Some(parameter) = params.iter_mut().find(|parameter| parameter.local == root)
            && native_vector(&parameter.ty)
        {
            parameter.native_vector = true;
        }
    }
}

/// The local that each other name of a value goes back to, over these frames of one body: a local that takes a whole
/// other local, and the local that a closure reads a captured value from.
pub(super) fn alias_roots<'a>(
    frames: impl IntoIterator<Item = &'a [bir::Statement]>,
) -> HashMap<bir::LocalId, bir::LocalId> {
    let mut aliases = HashMap::new();
    let mut name = |alias: bir::LocalId, source: &bir::Operand| {
        if let bir::Operand::Place(read) = source
            && read.place.projection.is_empty()
            && let Some(source) = read.place.local_id()
        {
            aliases.entry(alias).or_insert(source);
        }
    };
    for statements in frames {
        super::shared_reads::walk_neighbors(statements, &mut |statement, _| match &statement.kind {
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(source),
            } => {
                if let Some(alias) = place.local_id().filter(|_| place.projection.is_empty()) {
                    name(alias, source);
                }
            }
            bir::StatementKind::Assign {
                rvalue:
                    bir::Rvalue::Closure {
                        captured_operands,
                        body,
                        ..
                    },
                ..
            } => {
                for (capture, source) in body.capture_locals.iter().zip(captured_operands) {
                    name(*capture, source);
                }
            }
            _ => {}
        });
    }
    aliases
        .keys()
        .map(|&alias| {
            let mut root = alias;
            for _ in 0..=aliases.len() {
                match aliases.get(&root) {
                    Some(&next) if next != root => root = next,
                    _ => break,
                }
            }
            (alias, root)
        })
        .collect()
}

/// Whether `ty` is a list, or a shared or exclusive reference to one: the native vector carrier.
pub(super) fn native_vector(ty: &IncanType) -> bool {
    match ty {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => native_vector(inner),
        _ => matches!(ty.collection(), Some((CollectionTypeId::List, _))),
    }
}

#[cfg(test)]
mod tests {
    use super::{IncanType, bir, retain_vector_inputs};
    use incan_semantics_core::{HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType};

    /// An ordinary required parameter of `ty` received in `local`.
    fn parameter(local: u32, ty: IncanType) -> bir::CallableParam {
        bir::CallableParam {
            local: bir::LocalId(local),
            name: format!("input_{local}"),
            ty,
            kind: IncanCallableParamKind::Normal,
            span: HirSourceSpan::new(0, 1),
            default: bir::CallableParamDefault::Required,
            mutable: false,
            native_owned: false,
            native_vector: false,
            input_access: IncanInputAccess::Inferred,
        }
    }

    /// A list parameter reached through a local view is marked; a list the view does not reach and a non-list
    /// parameter are not.
    #[test]
    fn a_vector_view_marks_the_list_parameter_it_reaches() {
        let list = IncanType::Generic {
            base: "List".into(),
            args: vec![IncanType::Primitive(IncanPrimitiveType::Int)],
        };
        let mut params = vec![
            parameter(0, IncanType::Ref(Box::new(list.clone()))),
            parameter(1, list),
            parameter(2, IncanType::Primitive(IncanPrimitiveType::Str)),
        ];
        let view = bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(bir::LocalId(3)),
                rvalue: bir::Rvalue::Use(bir::Operand::place(
                    bir::Place::from_local(bir::LocalId(0)),
                    bir::OwnershipFact::Borrow,
                    false,
                )),
            },
            span: HirSourceSpan::new(0, 1),
        };
        retain_vector_inputs(&mut params, &[view], &[bir::LocalId(3), bir::LocalId(2)]);
        let marked = params
            .iter()
            .map(|parameter| parameter.native_vector)
            .collect::<Vec<_>>();
        assert_eq!(marked, [true, false, false]);
    }
}
