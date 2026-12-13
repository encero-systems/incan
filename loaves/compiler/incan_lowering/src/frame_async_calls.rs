//! Declare the boxed future constructed at one checked source call.

use incan_mir_plan_native::{CalleeKind, EnumDeclaration, SourceSpan};
use incan_semantics_core::IncanType;
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::closure_evaluator::LiftedDeclaration;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;

impl FrameSelection<'_> {
    /// Declare the source evaluator's boxed construction using the ordinary capture ABI.
    pub(crate) fn declare_source_future(
        &self,
        call: &NativeCallFacts,
        target: usize,
        (arguments, owned_callable_slots): (&[IncanType], &[i64]),
        intrinsics: &[EnumDeclaration],
        native_owner: &str,
        span: &SourceSpan,
    ) -> Result<Option<LiftedDeclaration>, String> {
        let Some(site) = &call.future_site else { return Ok(None) };
        let template = &self.module.bodies[target];
        let body = if arguments.is_empty() {
            std::borrow::Cow::Borrowed(template)
        } else {
            std::borrow::Cow::Owned(crate::type_parameters::instantiate_declaration(
                template,
                arguments,
                owned_callable_slots,
            )?)
        };
        let (captures, output) = crate::async_::source_future_storage(
            &self.program.constructors,
            self.module,
            &body,
            intrinsics,
            self.unions,
            self.program.recorded.is_generator(template)?,
        )?;
        let name = crate::async_::future_constructor_name(
            native_owner,
            &HelperSite::closure_suffix(&site.branches, site.statement),
        );
        let callee = CalleeKind::Planned(crate::async_::evaluator_name(self.module, &body));
        Ok(Some(LiftedDeclaration::BoxFuture(
            crate::async_::BoxedFutureDeclaration::new(name, callee, captures, output, span.clone()),
        )))
    }
}
