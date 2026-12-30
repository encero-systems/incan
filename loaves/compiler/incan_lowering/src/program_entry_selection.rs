//! Bind the selected program and test entries using native callable declarations.

use std::collections::{HashMap, HashSet};

use incan_lang::lang::traits::{self, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{Carrier, EnumDeclaration, FunctionSlot, Plan, PlanType};
use incan_semantics_core::body_ir::{Body, BodyIrModule, LoafCallable};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind};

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

/// The compiled item of each selected entry that this program links from its project library rather than compiles:
/// the callable the entry's published frame binds. A program with no selected entry, or with one the unit neither
/// compiles nor links, has no linked entry and is refused as a program without `main`.
fn linked_program_entries(context: &BodyIrModule) -> Result<Option<Vec<String>>, String> {
    if context.program_entrypoints.is_empty() {
        return Ok(None);
    }
    let mut entries = Vec::new();
    for identity in &context.program_entrypoints {
        let Some(callable) = linked_program_entry(context, identity) else {
            return Ok(None);
        };
        if !callable.parameters.is_empty() || !program_entry_result(&callable.return_type) {
            return Err(
                "selected program entry must take no parameters and return None, int, Result[None, E] or Result[int, E]".into(),
            );
        }
        entries.push(
            callable
                .rust_path()
                .ok_or("selected linked program entry has no compiled item")?,
        );
    }
    Ok(Some(entries))
}

/// The linked callable of one selected program entry, when the unit links it from its project library.
pub(crate) fn linked_program_entry<'a>(
    context: &'a BodyIrModule,
    identity: &CanonicalSymbolId,
) -> Option<&'a LoafCallable> {
    context
        .loaf_callables
        .iter()
        .find(|callable| &callable.canonical == identity && callable.type_parameters.is_empty())
}

/// Whether a linked entry's result is one a process entry reports, as for an entry the program compiles: unit, an
/// integer, or a `Result` with a unit or integer success; an async entry's awaitable of any of these. The runtime's
/// linked-entry finish runs the awaitable and reports its value.
fn program_entry_result(ty: &IncanType) -> bool {
    match ty {
        IncanType::Generic { base, args } if traits::from_str(base) == Some(TraitId::Awaitable) => {
            matches!(args.as_slice(), [output] if program_entry_result(output))
        }
        IncanType::Primitive(IncanPrimitiveType::Unit) => true,
        output if is_integer(output) => true,
        IncanType::Generic { base, args } => {
            collections::from_str(base) == Some(CollectionTypeId::Result)
                && matches!(
                    args.as_slice(),
                    [
                        IncanType::Primitive(IncanPrimitiveType::Unit | IncanPrimitiveType::Int),
                        _
                    ]
                )
        }
        _ => false,
    }
}

/// Whether a result is the integer an integer `main` returns.
fn is_integer(ty: &IncanType) -> bool {
    *ty == IncanType::Primitive(IncanPrimitiveType::Int)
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
            linked_program_entries(context)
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

#[cfg(test)]
mod tests {
    use incan_semantics_core::body_ir::{BodyIrModule, LoafCallable};
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };

    use incan_lang::lang::traits::{self, TraitId};
    use incan_lang::lang::types::collections::{self, CollectionTypeId};

    use super::linked_program_entries;

    /// A program whose root selects `entry` and links the callables `linked`.
    fn program(entry: &CanonicalSymbolId, linked: Vec<LoafCallable>) -> BodyIrModule {
        let mut module = BodyIrModule::declarations_only("app".into());
        module.program_entrypoints = vec![entry.clone()];
        module.loaf_callables = linked;
        module
    }

    /// The linked frame of `entry` with `parameters`, returning unit.
    fn linked(entry: &CanonicalSymbolId, parameters: Vec<IncanType>) -> LoafCallable {
        returning(entry, parameters, IncanType::Primitive(IncanPrimitiveType::Unit))
    }

    /// The linked frame of `entry` with `parameters`, returning `return_type`.
    fn returning(entry: &CanonicalSymbolId, parameters: Vec<IncanType>, return_type: IncanType) -> LoafCallable {
        LoafCallable {
            canonical: entry.clone(),
            item: "incan_loaf_app::entry_symbol".into(),
            parameters,
            return_type,
            type_parameters: Vec::new(),
            native_type_arguments: Vec::new(),
            native_callable_parameters: Vec::new(),
            parameter_defaults: Vec::new(),
            declaration_frame: None,
        }
    }

    /// A selected entry the program links is its compiled library item; one with parameters is refused, and an entry
    /// the program neither compiles nor links leaves it without a program, refused as one without `main`.
    #[test]
    fn a_linked_entry_is_selected_by_its_compiled_item() -> Result<(), String> {
        let entry = CanonicalSymbolId::module_declaration(
            vec!["app".into(), "main".into()],
            "main",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 10),
        );
        let selected = linked_program_entries(&program(&entry, vec![linked(&entry, Vec::new())]))?;
        assert_eq!(selected, Some(vec!["incan_loaf_app::entry_symbol".to_owned()]));
        let with_parameter = program(
            &entry,
            vec![linked(&entry, vec![IncanType::Primitive(IncanPrimitiveType::Int)])],
        );
        assert!(linked_program_entries(&with_parameter).is_err());
        assert_eq!(linked_program_entries(&program(&entry, Vec::new()))?, None);
        Ok(())
    }

    /// A linked entry returns what an entry the program compiles may return: unit, an integer or a unit `Result`, and
    /// an async entry's awaitable of each accepted output.
    #[test]
    fn a_linked_entry_admits_every_compiled_entry_result() {
        let entry = CanonicalSymbolId::module_declaration(
            vec!["app".into(), "main".into()],
            "main",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(0, 10),
        );
        let unit = IncanType::Primitive(IncanPrimitiveType::Unit);
        let integer = IncanType::Primitive(IncanPrimitiveType::Int);
        let result = IncanType::Generic {
            base: collections::as_str(CollectionTypeId::Result).into(),
            args: vec![unit.clone(), IncanType::Primitive(IncanPrimitiveType::Str)],
        };
        let integer_result = IncanType::Generic {
            base: collections::as_str(CollectionTypeId::Result).into(),
            args: vec![integer.clone(), IncanType::Primitive(IncanPrimitiveType::Str)],
        };
        let awaitable = |output: &IncanType| IncanType::Generic {
            base: traits::as_str(TraitId::Awaitable).into(),
            args: vec![output.clone()],
        };
        for (output, admitted) in [
            (unit.clone(), true),
            (integer.clone(), true),
            (result.clone(), true),
            (awaitable(&unit), true),
            (awaitable(&result), true),
            (awaitable(&integer), true),
            (integer_result.clone(), true),
            (awaitable(&integer_result), true),
            (IncanType::Primitive(IncanPrimitiveType::Str), false),
        ] {
            let selected =
                linked_program_entries(&program(&entry, vec![returning(&entry, Vec::new(), output.clone())]));
            assert_eq!(selected.is_ok(), admitted, "{output:?}");
        }
    }
}
