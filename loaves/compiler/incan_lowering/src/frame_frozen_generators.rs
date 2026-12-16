//! Declare the baked first source and single-clause expansion of a checked generator.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Constant, Operand, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::FrozenGeneratorFacts;

use crate::closure_evaluator::{ClosureEvaluator, LiftedDeclaration};
use crate::frame_collection_uses::selected_field_type;
use crate::function_frames::FrameSelection;
use crate::generators::{generator_element, generator_shape};
use crate::helper_sites::HelperSite;

/// The immutable first source and the checked slots that govern its single-clause expansion.
#[derive(Clone, Copy)]
pub(super) struct FrozenGeneratorSite<'a> {
    pub(super) source: &'a IncanType,
    pub(super) item: usize,
    pub(super) result: usize,
}

/// Select a baked first source whose sole expansion reaches an unconditional yield.
pub(super) fn select(statement: &Statement) -> Option<FrozenGeneratorSite<'_>> {
    let StatementKind::Assign {
        place,
        rvalue:
            Rvalue::Generator {
                source: Operand::Constant(Constant::FrozenAggregate(source, _)),
                captured_operands,
                body,
            },
    } = &statement.kind
    else {
        return None;
    };
    if !captured_operands.is_empty()
        || ![
            CollectionTypeId::FrozenList,
            CollectionTypeId::FrozenSet,
            CollectionTypeId::FrozenDict,
        ]
        .into_iter()
        .any(|id| source.collection_arguments(id).is_some())
    {
        return None;
    }
    let item = usize::try_from(crate::generator_expressions::first_clause_item(body).ok()?).ok()?;
    let StatementKind::Loop { body } = &body.stmts.get(1)?.kind else {
        return None;
    };
    let produces_one = body
        .stmts
        .iter()
        .skip(1)
        .find(|statement| {
            !matches!(
                statement.kind,
                StatementKind::Assign {
                    rvalue: Rvalue::Use(_) | Rvalue::BinaryOp(..) | Rvalue::UnaryOp(..),
                    ..
                }
            )
        })
        .is_some_and(|statement| matches!(statement.kind, StatementKind::Yield { .. }));
    produces_one.then_some(FrozenGeneratorSite {
        source,
        item,
        result: crate::nominal_frames::whole_slot(place)?,
    })
}

/// Derive the lifted native identity from the same checked lexical address as demand lowering.
pub(crate) fn step_name(owner: &str, suffix: &str) -> String {
    format!("__incan_generator_step_{owner}{suffix}")
}

/// Declare the eager first-source conversion and the lazy, typed expansion before opening either executable.
pub(crate) fn declare(
    frame: &FrameSelection<'_>,
    local: usize,
    facts: &FrozenGeneratorFacts,
    intrinsics: &[EnumDeclaration],
    owner: &str,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    let source = crate::type_parameters::substitute(&facts.source, &frame.body.type_parameters, frame.type_arguments)?;
    let storage = crate::layout_types::native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        &source,
        intrinsics,
        frame.file,
    )?;
    let snapshot = crate::list_iteration::frozen_list_snapshot_declaration(storage, span)?;
    let generator = crate::generator_expressions::list_source_declaration(snapshot.return_type.clone(), span)?;
    let item = selected_field_type(frame, facts.item, &[], intrinsics)?;
    let (leaf, depth) = generator_shape(&generator.return_type).ok_or("checked frozen generator has no source item")?;
    if generator_element(&leaf, depth) != item {
        return Err("checked frozen generator item differs from its source carrier".into());
    }
    let result = selected_field_type(frame, local, &[], intrinsics)?;
    let chain = crate::generator_expressions::chain_declaration(
        item.clone(),
        false,
        generator.return_type.clone(),
        result.clone(),
        span,
    )?;
    let step = crate::generator_expressions::step_result_declaration(result.clone(), true, span)?;
    let name = step_name(owner, &HelperSite::closure_suffix(&facts.branches, facts.statement));
    let evaluator = ClosureEvaluator::checked(&name, &[], &[item, result], &[false], span)?;
    externals.extend([snapshot, generator, chain, step]);
    helpers.push(LiftedDeclaration::Evaluator(evaluator));
    Ok(())
}
