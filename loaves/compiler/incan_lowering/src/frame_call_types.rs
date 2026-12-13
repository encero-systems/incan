//! Close retained call types in the lexical scope that selected them.

use std::borrow::Cow;

use incan_semantics_core::IncanType;

use crate::function_frames::FrameSelection;
use crate::traits::instantiate_type;
use crate::type_parameters::substitute;

/// Rebind declaration facts retained before the callee's enclosing source owner was specialized.
pub(crate) fn owner_scoped_type<'a>(frame: &FrameSelection<'_>, ty: &'a IncanType) -> Cow<'a, IncanType> {
    let owner = &frame.body.nominal_instantiation;
    let trait_scope = frame.body.trait_default_instantiation.as_ref();
    let mut scoped = Cow::Borrowed(ty);
    if let Some(adoption) = trait_scope {
        scoped = Cow::Owned(instantiate_type(&scoped, &adoption.receiver_type, &adoption.arguments));
    }
    if !owner.is_empty() {
        let receiver = frame.body.declaring_receiver_type().unwrap_or(&IncanType::SelfType);
        scoped = Cow::Owned(instantiate_type(&scoped, receiver, owner));
    }
    scoped
}

/// Resolve written or inferred call arguments through enclosing owner and callable binders.
pub(crate) fn close_arguments(frame: &FrameSelection<'_>, arguments: &[IncanType]) -> Result<Vec<IncanType>, String> {
    arguments
        .iter()
        .map(|ty| {
            substitute(
                &owner_scoped_type(frame, ty),
                &frame.body.type_parameters,
                frame.type_arguments,
            )
        })
        .collect()
}
