//! Bind the selected program and test entries using native callable declarations.

use std::collections::{HashMap, HashSet};

use incan_mir_plan_native::{Carrier, EnumDeclaration, FunctionSlot, Plan, PlanType};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

use crate::async_::{async_test_name, evaluator_name_for};
use crate::body_index::BodyIndex;
use crate::classes::{function_name, function_name_with_overloads, is_program_entry};
use crate::plan_indices::table_position;

/// Keep the unit's checked selector order while resolving canonical entries to their native wrappers.
fn selected_program_entries(context: &BodyIrModule, bodies: &BodyIndex) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    for identity in &context.program_entrypoints {
        match bodies
            .positions(identity)
            .first()
            .and_then(|position| context.bodies.get(*position))
        {
            Some(body) => entries.push(function_name(context, body)),
            None => return Err("selected program entry has no retained body".into()),
        }
    }
    Ok(entries)
}

/// The few selected source names a complete native Plan needs after releasing its checked context.
pub(crate) struct PlanEntries<'a> {
    tests: &'a [String],
    frames: HashMap<&'a str, Vec<TestFrame>>,
    programs: Result<Option<Vec<String>>, String>,
}

/// Native wrapper and evaluator names for one authored test frame.
struct TestFrame {
    native: String,
    evaluator: String,
}

/// The ABI facts the ordered test roster validates from either source of declarations.
pub(crate) struct TestEntryAbi<'a> {
    pub(crate) has_parameters: bool,
    pub(crate) output: &'a PlanType,
    pub(crate) is_async: bool,
}

/// Visit declarations of one evaluator without consuming or validating any executable.
type VisitTestEntry<'a> = dyn FnMut(TestEntryAbi<'_>) -> Result<(), String> + 'a;

/// Program and test selections settled before native injection.
pub(crate) struct ResolvedEntries {
    pub(crate) tests: Vec<String>,
    pub(crate) programs: Option<Vec<String>>,
}

impl<'a> PlanEntries<'a> {
    /// Select entry frames by checked owner and keep only their native names across the Plan fold.
    pub(crate) fn select(
        context: &BodyIrModule,
        bodies: &BodyIndex,
        entry_owner: &str,
        kind: &str,
        tests: &'a [String],
    ) -> Result<Self, String> {
        let positions = bodies.modules()?.get(entry_owner).map_or(&[][..], Vec::as_slice);
        let frames = positions.iter().map(|position| &context.bodies[*position]);
        let selected = checked_test_frames(context, entry_owner, tests, frames.clone());
        let programs = if kind != "program" {
            Ok(Some(Vec::new()))
        } else if frames.clone().any(|body| is_program_entry(context, body)) {
            selected_program_entries(context, bodies).map(Some)
        } else if frames.clone().any(|body| body.name == "main") {
            Err("unsupported Body IR selected main representation".into())
        } else {
            Ok(None)
        };
        Ok(Self {
            tests,
            frames: selected,
            programs,
        })
    }

    /// Apply the same checked entry binding to the callable declarations in a completed Plan.
    pub(crate) fn apply(self, mut plan: Plan) -> Result<Option<Plan>, String> {
        let selected = self
            .frames
            .values()
            .flatten()
            .map(|frame| frame.evaluator.as_str())
            .collect();
        let functions = test_evaluators(&plan.functions, &selected);
        let entries = self.resolve(&plan.enums, |evaluator, visit| {
            for function in functions.get(evaluator).into_iter().flatten() {
                visit(TestEntryAbi {
                    has_parameters: !function.parameters.is_empty(),
                    output: &function.return_type,
                    is_async: function.is_async,
                })?;
            }
            Ok(())
        })?;
        let Some(programs) = entries.programs else {
            return Ok(None);
        };
        plan.tests = entries.tests;
        plan.programs = programs;
        Ok(Some(plan))
    }

    /// Bind the selected names to their native signatures, preserving collected test order and refusal priority.
    pub(crate) fn resolve(
        self,
        enums: &[EnumDeclaration],
        declarations: impl FnMut(&str, &mut VisitTestEntry<'_>) -> Result<(), String>,
    ) -> Result<ResolvedEntries, String> {
        let tests = collected_test_entries(self.tests, &self.frames, enums, declarations)?;
        Ok(ResolvedEntries {
            tests,
            programs: self.programs?,
        })
    }
}

/// The distinct function spans for one authored name in the entry module. Multiple instantiations of a
/// single declaration keep the same span and do not become overloads.
struct FunctionSpans {
    first: HirSourceSpan,
    multiple: bool,
}

impl FunctionSpans {
    /// Compare a checked declaration, including a partial, against the source function group.
    fn displaces(&self, identity: &CanonicalSymbolId) -> bool {
        self.multiple || self.first != identity.declaration_span
    }
}

/// Index the checked frames by requested name. Only a locally named frame needs overload evidence.
fn checked_test_frames<'a, 'body>(
    context: &BodyIrModule,
    entry_owner: &str,
    tests: &'a [String],
    frames: impl Iterator<Item = &'body Body>,
) -> HashMap<&'a str, Vec<TestFrame>> {
    let mut requested: HashMap<&str, Vec<&Body>> = tests.iter().map(|name| (name.as_str(), Vec::new())).collect();
    if requested.is_empty() {
        return HashMap::new();
    }
    let local = entry_owner == context.module_id.path();
    let mut groups = HashMap::<_, FunctionSpans>::new();
    for body in frames {
        if local
            && let Some(identity) = body.canonical.as_ref()
            && identity.kind == SemanticSourceTargetKind::Function
        {
            let span = identity.declaration_span;
            groups
                .entry(identity.declaration_name.as_str())
                .and_modify(|group| group.multiple |= span != group.first)
                .or_insert(FunctionSpans {
                    first: span,
                    multiple: false,
                });
        }
        if let Some(matches) = requested.get_mut(body.name.as_str()) {
            matches.push(body);
        }
    }
    requested
        .into_iter()
        .map(|(name, bodies)| {
            let matches = bodies
                .into_iter()
                .map(|body| {
                    let native = function_name_with_overloads(context, body, |identity| {
                        groups
                            .get(identity.declaration_name.as_str())
                            .is_some_and(|group| group.displaces(identity))
                    });
                    let evaluator = evaluator_name_for(context, body, native.clone());
                    TestFrame { native, evaluator }
                })
                .collect();
            (name, matches)
        })
        .collect()
}

/// Index only the requested evaluator ABI rows, preserving all matching declarations in Plan order.
fn test_evaluators<'a>(
    functions: &'a [FunctionSlot],
    selected: &HashSet<&str>,
) -> HashMap<&'a str, Vec<&'a FunctionSlot>> {
    let mut matched: HashMap<&str, Vec<&FunctionSlot>> = HashMap::new();
    if !selected.is_empty() {
        for function in functions {
            let name = function.name.as_str();
            if selected.contains(name) {
                matched.entry(name).or_default().push(function);
            }
        }
    }
    matched
}

/// Resolve zero-argument tests returning None or Result[None, E]; rustc's test harness reports Err as failure.
fn collected_test_entries(
    tests: &[String],
    frames: &HashMap<&str, Vec<TestFrame>>,
    enums: &[EnumDeclaration],
    mut declarations: impl FnMut(&str, &mut VisitTestEntry<'_>) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    for name in tests {
        let mut found = false;
        for TestFrame { native, evaluator } in frames.get(name.as_str()).into_iter().flatten() {
            declarations(evaluator, &mut |abi| {
                if abi.has_parameters || !test_return_type(abi.output, enums) {
                    return Err(format!(
                        "unsupported test signature for {name}: requires () -> None or Result[None, E]"
                    ));
                }
                if abi.is_async {
                    entries.push(async_test_name(native));
                } else {
                    entries.push(native.clone());
                }
                found = true;
                Ok(())
            })?;
        }
        if !found {
            return Err(format!("unsupported collected test body {name}"));
        }
    }
    Ok(entries)
}

/// Admit unit success values against the final native enum table.
fn test_return_type(ty: &PlanType, enums: &[EnumDeclaration]) -> bool {
    if *ty == PlanType::Unit {
        return true;
    }
    let PlanType::Enum(owner, _) = ty else {
        return false;
    };
    let Some(declaration) = enums.get(table_position(*owner)) else {
        return false;
    };
    if declaration.carrier != Carrier::Result || declaration.variants.len() != 2 {
        return false;
    }
    declaration.variants[0].fields == [PlanType::Unit] && declaration.variants[1].fields.len() == 1
}
