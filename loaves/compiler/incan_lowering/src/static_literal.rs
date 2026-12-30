//! Declare and materialize an effect-free checked static text or collection.

use incan_mir_plan_native::{
    EnumDeclaration, ExternalFunction, Function, Local, PlanType, RvalueKind, SourceSpan, StaticCell, TerminatorKind,
    assign as plan_assign, place as plan_place, source_span as plan_span,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{BodyIrModule, Constant, StaticInitializer};

use super::static_initial_operand;
use crate::builtins::list_declaration;
use crate::collections::{collection_arguments, collection_insert_declaration, empty_collection_declaration};
use crate::computed_statics::{static_initializer_name, static_owner};
use crate::declared_content::Taken;
use crate::frame_runtime::FrameRuntimeCall;
use crate::layout_types::native_source_type;
use crate::lists::list_element;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// Native guarded storage and the declaration of its effect-free owned literal initializer.
pub(crate) struct LiteralStatic {
    cell: StaticCell,
    source: usize,
}

/// Declare the same allocation and insert ABI for literal sets and dictionaries.
fn hashed_initializer(
    ty: &PlanType,
    populated: bool,
    span: &SourceSpan,
) -> Result<(ExternalFunction, Option<(bool, ExternalFunction)>), String> {
    let insert = if populated {
        let text = collection_arguments(ty).contains(&PlanType::String);
        Some((text, collection_insert_declaration(ty, span)?))
    } else {
        None
    };
    Ok((empty_collection_declaration(ty, span)?, insert))
}

impl LiteralStatic {
    /// Resolve the native carrier and initializer name without copying the checked literal payload.
    pub(crate) fn declare(
        module: &BodyIrModule,
        program: &ProgramContext,
        slot: usize,
        unions: &[IncanType],
        intrinsics: &[EnumDeclaration],
        file: &str,
    ) -> Result<Self, String> {
        let declaration = &module.static_declarations[slot];
        let ty = native_source_type(
            &program.constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            unions,
            &declaration.ty,
            intrinsics,
            "",
        )?;
        Ok(Self {
            cell: StaticCell {
                slot: plan_index(slot),
                ty,
                initializer: static_initializer_name(declaration, &program.decorated_bindings),
                span: plan_span(file, 1, 1),
                module_completion: false,
            },
            source: slot,
        })
    }

    /// Lend the cell declaration independently of its initializer's executable.
    pub(crate) fn cell(&self) -> &StaticCell {
        &self.cell
    }

    /// Lend the parameterless literal constructor ABI before using any checked values.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.cell.initializer,
            parameters: &[],
            yield_parameter: None,
            return_type: &self.cell.ty,
            span: &self.cell.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: &[],
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Declare allocation, optional owned text and insertion in first-use order.
    ///
    /// Checked literal collections contain only primitive constant elements. An empty collection has
    /// no element operations. An owned string uses the same materialization ABI as a scalar string literal.
    pub(crate) fn externals(&self, module: &BodyIrModule) -> Result<Vec<ExternalFunction>, String> {
        let ty = &self.cell.ty;
        let span = &self.cell.span;
        let initial = &module.static_declarations[self.source].initial;
        if matches!(
            (ty, initial),
            (PlanType::String, StaticInitializer::Literal(Constant::Str(_)))
        ) {
            return Ok(vec![FrameRuntimeCall::CloneTextSlice.declare(span)]);
        }
        let (empty, populated) = match (ty, initial) {
            (PlanType::List(leaf, depth), StaticInitializer::List(elements)) => {
                let element = list_element(leaf, *depth);
                let empty = list_declaration("empty_list", element.clone(), Vec::new(), ty.clone(), span);
                let populated = (!elements.is_empty()).then(|| {
                    let text = element == PlanType::String;
                    let append = list_declaration(
                        "append_list",
                        element.clone(),
                        vec![PlanType::ListMutRef(leaf.clone(), *depth), element],
                        PlanType::Unit,
                        span,
                    );
                    (text, append)
                });
                (empty, populated)
            }
            (PlanType::Dict(..), StaticInitializer::Dict(entries)) => {
                hashed_initializer(ty, !entries.is_empty(), span)?
            }
            (PlanType::Set(..), StaticInitializer::Set(members)) => hashed_initializer(ty, !members.is_empty(), span)?,
            _ => return Err("unsupported Body IR literal collection initializer carrier".into()),
        };
        let mut externals = vec![empty];
        if let Some((text, insert)) = populated {
            if text {
                externals.push(FrameRuntimeCall::CloneTextSlice.declare(span));
            }
            externals.push(insert);
        }
        Ok(externals)
    }

    /// Identify the generated initializer by its checked carrier and literal value, independent of placement.
    pub(crate) fn input(&self, module: &BodyIrModule, overflow_checks: bool) -> Result<String, String> {
        let stored = &module.static_declarations[self.source];
        incan_semantics_core::semantic_digest::semantic_digest(&(
            "incan.checked-static-literal/1",
            &self.cell.initializer,
            &self.cell.ty,
            &self.cell.span,
            &stored.initial,
            overflow_checks,
        ))
        .map_err(|why| why.to_string())
    }

    /// Build the selected owned literal and return its initializer with the runtime calls it used.
    pub(crate) fn lower(
        self,
        module: &BodyIrModule,
        program: &ProgramContext,
        unions: &[IncanType],
        intrinsics: &[EnumDeclaration],
    ) -> Result<(Function, Vec<ExternalFunction>), String> {
        let declaration = &module.static_declarations[self.source];
        let StaticCell {
            initializer: name,
            ty,
            span,
            ..
        } = self.cell;
        let frame = SyntheticFrame {
            locals: vec![Local {
                ty: ty.clone(),
                span: span.clone(),
            }],
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: static_owner(declaration),
            unions: unions.to_vec(),
            intrinsics: intrinsics.to_vec(),
            name: name.clone(),
            owned: Vec::new(),
        };
        let mut builder = synthetic_builder(program.clone(), frame);
        builder.new_block(&span);
        // The recipe names its own first value in its input.
        let initial = Taken::own(declaration.initial.clone());
        let value = static_initial_operand(&mut builder, &initial, &ty, &span)?;
        builder.emit(plan_assign(plan_place(0, &span), RvalueKind::Use(value), &span));
        builder.finish(TerminatorKind::Return, &span);
        let function = Function::new(name, Vec::new(), ty, builder.locals, builder.blocks, span);
        Ok((function, builder.externals))
    }
}
