//! Declaration-owned storage demands of native constructions, including data-free operands such as `None`.

use std::borrow::Cow;

use incan_semantics_core::body_ir::{ConstructorTarget, NominalDeclaration, native_opaque_name};
use incan_semantics_core::{IncanType, substitute_type_parameters};

use crate::native_type_identity::{ConstructorIndex, native_owner};

/// A borrowed declaration table and its shared existing index; closed siblings never replace a native template.
#[derive(Clone)]
pub(crate) struct ConstructorFields<'a> {
    index: ConstructorIndex,
    declarations: &'a [NominalDeclaration],
}

impl<'a> ConstructorFields<'a> {
    /// Share the authenticated index handles without copying payloads or rescanning declarations per frame.
    pub(crate) fn new(index: &ConstructorIndex, declarations: &'a [NominalDeclaration]) -> Self {
        Self {
            index: index.clone(),
            declarations,
        }
    }

    /// Lend concrete field types or close a generic template with the destination's checked arguments.
    /// Construction writes every field; merely holding a native owner contributes no field demand.
    pub(crate) fn types<'b>(
        &'b self,
        target: &'b ConstructorTarget,
        destination: Option<&'b IncanType>,
    ) -> impl Iterator<Item = Cow<'a, IncanType>> + 'b
    where
        'a: 'b,
    {
        let declaration = target.canonical.as_ref().and_then(|owner| {
            let path = native_opaque_name(owner)?;
            let [position] = self.index.named.get(&path)?.as_slice() else {
                return None;
            };
            let declaration = self.declarations.get(*position)?;
            (native_owner(declaration) && declaration.canonical == *owner).then_some(declaration)
        });
        declaration.into_iter().flat_map(move |declaration| {
            let arguments = match destination {
                Some(IncanType::Generic { args, .. }) => args.as_slice(),
                _ => &[],
            };
            declaration.field_types.iter().map(move |ty| {
                if declaration.type_parameters.is_empty() {
                    Cow::Borrowed(ty)
                } else {
                    Cow::Owned(
                        substitute_type_parameters(ty, &declaration.type_parameters, arguments).unwrap_or_else(
                            |name| {
                                IncanType::Unsupported(format!("unbound native construction field parameter {name}"))
                            },
                        ),
                    )
                }
            })
        })
    }
}
