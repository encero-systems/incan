//! Declare a checked generator's first source and its single-clause expansion.

use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Constant, Operand, Rvalue, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, FrozenGeneratorFacts, GeneratorExpressionFacts,
};

use crate::closure_evaluator::{ClosureEvaluator, LiftedDeclaration};
use crate::frame_collection_uses::selected_field_type;
use crate::function_frames::FrameSelection;
use crate::generators::{generator_element, generator_shape};
use crate::helper_sites::HelperSite;

/// The first source and checked slots that govern one expansion.
#[derive(Clone, Copy)]
pub(super) struct GeneratorExpressionSite<'a> {
    pub(super) source: GeneratorFirstSource<'a>,
    pub(super) item: usize,
    pub(super) result: usize,
}

/// The source is either baked or an already evaluated place in the enclosing frame.
#[derive(Clone, Copy)]
pub(super) enum GeneratorFirstSource<'a> {
    /// An encoded immutable collection.
    Frozen(&'a IncanType),
    /// A source evaluated in the enclosing frame.
    Local(&'a Operand),
}

/// Select the checked source of a capture-free expansion reaching one unconditional yield.
pub(super) fn select(statement: &Statement) -> Option<GeneratorExpressionSite<'_>> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Generator {
            source,
            captured_operands,
            body,
        },
    } = &statement.kind
    else {
        return None;
    };
    if !captured_operands.is_empty() {
        return None;
    }
    let source = match source {
        Operand::Constant(Constant::FrozenAggregate(source, _))
            if matches!(
                source.collection(),
                Some((
                    CollectionTypeId::FrozenList | CollectionTypeId::FrozenSet | CollectionTypeId::FrozenDict,
                    _
                ))
            ) =>
        {
            GeneratorFirstSource::Frozen(source)
        }
        Operand::Place(read) if read.place.local_id().is_some() && read.place.projection.is_empty() => {
            GeneratorFirstSource::Local(source)
        }
        _ => return None,
    };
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
    produces_one.then_some(GeneratorExpressionSite {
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
pub(crate) fn declare_frozen(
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
    let source_cursor = declare_frozen_cursor(storage, span, externals)?;
    let name = step_name(owner, &HelperSite::closure_suffix(&facts.branches, facts.statement));
    declare_step(
        frame,
        [local, facts.item],
        source_cursor,
        intrinsics,
        name,
        span,
        externals,
        helpers,
    )
}

/// Declare the same frozen snapshot and cursor for a baked value and an observed local.
fn declare_frozen_cursor(
    storage: PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<PlanType, String> {
    let storage = match storage {
        PlanType::FrozenCollectionRef(name, arguments) => PlanType::FrozenCollection(name, arguments),
        value => value,
    };
    let snapshot = crate::list_iteration::frozen_list_snapshot_declaration(storage, span)?;
    let generator = crate::generator_expressions::list_source_declaration(snapshot.return_type.clone(), span)?;
    let cursor = generator.return_type.clone();
    externals.extend([snapshot, generator]);
    Ok(cursor)
}

/// Close the local source and declare the exact lazy cursor it lends or transfers into its expansion.
pub(crate) fn declare_local(
    frame: &FrameSelection<'_>,
    local: usize,
    facts: &GeneratorExpressionFacts,
    pairs: &[i64],
    intrinsics: &[EnumDeclaration],
    owner: &str,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    let CheckedTextInput::Local { slot, .. } = facts.source.value else {
        return Err("checked generator lost its first local source".into());
    };
    let storage = crate::frame_generator_members::selected_generator_storage(
        frame,
        slot,
        &facts.source.fields,
        intrinsics,
        pairs,
    )?;
    let source_cursor = if let Some((leaf, depth)) = crate::lists::list_shape(&storage) {
        crate::list_methods::declare_list_generator(storage, facts.may_move, span, externals)?;
        PlanType::Generator(leaf, depth - 1)
    } else if let PlanType::ZipIterator(..) = storage {
        let declaration = crate::generator_expressions::zip_source_declaration(storage, span)?;
        let cursor = declaration.return_type.clone();
        externals.push(declaration);
        cursor
    } else if let PlanType::Set(..) = storage {
        let declaration = crate::generator_expressions::set_source_declaration(storage, span)?;
        let result = declaration.return_type.clone();
        externals.push(declaration);
        result
    } else if matches!(
        storage,
        PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..)
    ) {
        declare_frozen_cursor(storage, span, externals)?
    } else {
        storage
    };
    let name = step_name(owner, &HelperSite::closure_suffix(&facts.branches, facts.statement));
    declare_step(
        frame,
        [local, facts.item],
        source_cursor,
        intrinsics,
        name,
        span,
        externals,
        helpers,
    )
}

/// Declare one evaluator and its owned cursor result from the closed input and checked item slot.
#[allow(clippy::too_many_arguments)] // The selected step contributes its evaluator and native calls to separate inventories.
fn declare_step(
    frame: &FrameSelection<'_>,
    [result, item]: [usize; 2],
    source: PlanType,
    intrinsics: &[EnumDeclaration],
    name: String,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    let item = selected_field_type(frame, item, &[], intrinsics)?;
    let (leaf, depth) = generator_shape(&source).ok_or("checked generator has no source item")?;
    if source != PlanType::Generator(leaf.clone(), depth) {
        return Err("checked generator must own its first cursor".into());
    }
    if generator_element(&leaf, depth) != item {
        return Err("checked generator item differs from its source carrier".into());
    }
    let result = selected_field_type(frame, result, &[], intrinsics)?;
    let chain = crate::generator_expressions::chain_declaration(item.clone(), false, source, result.clone(), span)?;
    let step = crate::generator_expressions::step_result_declaration(result.clone(), true, span)?;
    let evaluator = ClosureEvaluator::checked(&name, &[], &[item, result], &[false], span)?;
    externals.extend([chain, step]);
    helpers.push(LiftedDeclaration::Evaluator(evaluator));
    Ok(())
}
