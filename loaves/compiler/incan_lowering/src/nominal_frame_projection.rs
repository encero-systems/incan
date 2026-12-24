//! Record the checked facts of each authored frame that choose native layouts while its body stays unopened.

use std::collections::BTreeMap;
use std::convert::Infallible;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use internal_models_native::namespace_nominal_records::{FrameDemandFacts, NominalFrameFacts};

use super::calls::{GenericCall, visit_nominal_calls};
use super::{member_read, records_nominal_frame};
use crate::callable_parameter_uses::ParameterUses;
use crate::carrier_reads::record_carrier_reads;
use crate::class_inheritance::receiver_alias_edges;
use crate::constructor_fields::ConstructorFields;
use crate::frame_storage_inputs::visit_frame_statements;
use crate::native_type_identity::constructor_index;

/// Record one row for each unambiguous owner in `module`, ordered by owner.
pub fn namespace_nominal_frames(module: &BodyIrModule) -> Vec<NominalFrameFacts> {
    let index = constructor_index(&module.nominal_declarations);
    let constructors = ConstructorFields::new(&index, &module.nominal_declarations);
    let mut declarations = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for (body, role) in module.executable_roles() {
        if role == CheckedBodyRole::Callable
            && let Some(identity) = &body.canonical
        {
            declarations
                .entry(identity)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
        if records_nominal_frame(body) {
            owners
                .entry(role.record_owner(&body.direct_call_id))
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
    }
    let declaration = |identity: &CanonicalSymbolId| declarations.get(identity).copied().flatten();
    owners
        .into_iter()
        .filter_map(|(owner, body)| project_frame(declaration, body?, owner.into_owned(), &constructors))
        .collect()
}

/// Record the layout inputs that one frame's statements select.
fn project_frame<'body>(
    declaration: impl Copy + Fn(&CanonicalSymbolId) -> Option<&'body Body>,
    body: &'body Body,
    owner: String,
    constructors: &ConstructorFields<'body>,
) -> Option<NominalFrameFacts> {
    let mut generic_calls = Vec::new();
    let mut members = Vec::new();
    let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, arguments| {
        members.extend(member_read(callee, arguments));
        generic_calls.extend(GenericCall::from_callee(callee).map(|call| call.record()));
        Ok(())
    });
    let mut uses = ParameterUses::new(body);
    let _: Result<(), Infallible> = visit_frame_statements(&body.block.stmts, &mut |statement| {
        uses.observe(statement, declaration);
        Ok(())
    });
    Some(NominalFrameFacts {
        owner,
        canonical: body.canonical.clone()?,
        local_count: body.locals.len(),
        generic_calls,
        demands: FrameDemandFacts {
            generator: body.is_generator(),
            receiver_aliases: receiver_alias_edges(body),
            carriers: record_carrier_reads(body, constructors),
            members,
            callable_uses: uses.finish(),
        },
    })
}
