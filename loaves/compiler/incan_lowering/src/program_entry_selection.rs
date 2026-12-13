//! Bind the selected program and test entries using native callable declarations.

use incan_mir_plan_native::{Carrier, EnumDeclaration, Plan, PlanType};
use incan_semantics_core::body_ir::BodyIrModule;

use crate::async_::{async_test_name, evaluator_name};
use crate::body_index::BodyIndex;
use crate::classes::{function_name, is_program_entry};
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
    tests: Vec<SelectedTest<'a>>,
    programs: Result<Option<Vec<String>>, String>,
}

/// One requested test name and the ordered authored frames under that name in its declaring module.
struct SelectedTest<'a> {
    name: &'a str,
    frames: Vec<(String, String)>,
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
        let tests = tests
            .iter()
            .map(|name| SelectedTest {
                name,
                frames: frames
                    .clone()
                    .filter(|body| body.name == *name)
                    .map(|body| (function_name(context, body), evaluator_name(context, body)))
                    .collect(),
            })
            .collect();
        let programs = if kind != "program" {
            Ok(Some(Vec::new()))
        } else if frames.clone().any(|body| is_program_entry(context, body)) {
            selected_program_entries(context, bodies).map(Some)
        } else if frames.clone().any(|body| body.name == "main") {
            Err("unsupported Body IR selected main representation".into())
        } else {
            Ok(None)
        };
        Ok(Self { tests, programs })
    }

    /// Apply the same checked entry binding to the callable declarations in a completed Plan.
    pub(crate) fn apply(self, mut plan: Plan) -> Result<Option<Plan>, String> {
        let entries = self.resolve(&plan.enums, |evaluator, visit| {
            for function in plan.functions.iter().filter(|function| function.name == evaluator) {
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
        let tests = collected_test_entries(&self.tests, enums, declarations)?;
        Ok(ResolvedEntries {
            tests,
            programs: self.programs?,
        })
    }
}

/// Resolve zero-argument tests returning None or Result[None, E]; rustc's test harness reports Err as failure.
fn collected_test_entries(
    tests: &[SelectedTest<'_>],
    enums: &[EnumDeclaration],
    mut declarations: impl FnMut(&str, &mut VisitTestEntry<'_>) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    for SelectedTest { name, frames } in tests {
        let mut found = false;
        for (native, evaluator) in frames {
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
