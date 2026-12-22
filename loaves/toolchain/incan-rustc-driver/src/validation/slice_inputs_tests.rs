//! Plans whose read-only list inputs are lent as slices pass the driver's plan validation.

use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use incan_lowering::{PlanAdmissions, SourceInputs, UnitPlanning, unit_plan};

/// One function per list construct a lent slice reaches, including the slice routes, the copies taken by constructs
/// without one, closure captures, slices of tuples that own their fields, and a generic loop whose item each instance
/// lends or takes by value.
const SOURCE: &str = r#"
model Shape:
    identity: bytes

model Field:
    shape: Shape

static numbers: list[int] = [1, 2, 3]

model Bag:
    items: list[int]

pub def concat(values: list[int], others: list[int]) -> list[int]:
    return values + others

pub def nested(rows: list[list[int]], values: list[int]) -> list[int]:
    return rows[0] + values

pub def largest(values: list[int]) -> int:
    return max(values) + min(values)

pub def pairs(values: list[int]) -> int:
    return len(enumerate(values))

pub def zipped(values: list[int], others: list[int]) -> int:
    mut total = 0
    for pair in zip(values, others):
        total += pair[0]
    return total

pub def ordered(values: list[int]) -> list[int]:
    return sorted(values)

pub def truth(values: list[int]) -> bool:
    return bool(values) and sum(values) > 0

def marked(error: int, member: bytes) -> int:
    return error + len(member)

pub def described(fields: list[Field], code: int) -> Result[int, int]:
    mut total = 0
    for at in range(len(fields)):
        failed: Result[int, int] = Err(code)
        total += failed.map_err((error) => marked(error, fields[at].shape.identity))?
    return Ok(total)

def take(data: bytes, inline: bool) -> int:
    if inline:
        return len(data)
    return 0

pub def entries_indexed(entries: list[tuple[bytes, bool]]) -> int:
    mut total = 0
    for entry in entries:
        total += take(entry[0], entry[1])
    return total

pub def entries_unpacked(entries: list[tuple[bytes, bool]]) -> int:
    mut total = 0
    for data, inline in entries:
        total += take(data, inline)
    return total

pub def mapped(values: list[int]) -> list[int]:
    return values.iter().map((value) => value + 1).collect()

pub def filtered(values: list[int]) -> list[int]:
    return values.iter().filter((value) => value > 0).collect()

pub def joined(names: list[str]) -> str:
    return ", ".join(names) + f"{names}"

pub def lengths(names: list[str]) -> int:
    mut total = 0
    for name in names:
        total += len(name)
    return total

pub def searched(values: list[int], others: list[int]) -> bool:
    return others[0] in values and values == others and values[1:] == others

pub def counted(values: list[int]) -> int:
    return values.count(3) + values.index(3) + values[-1]

pub def doubled(values: list[int]) -> list[int]:
    return [value * 2 for value in values]

pub def keyed(values: list[int]) -> int:
    return len({value: value for value in values}) + len(set(values))

pub def forwarded(values: list[int]) -> int:
    return pairs(values) + largest(values)

pub def kept(values: list[int]) -> list[int]:
    return values

pub def packed(values: list[int]) -> Bag:
    return Bag(items=values)

pub def identities(fields: list[Field]) -> int:
    mut total = 0
    for field in fields:
        total += len(field.shape.identity)
    return total

pub def row_totals(rows: list[list[int]]) -> int:
    mut total = 0
    for row in rows:
        total += sum(row) + len(row)
    return total

pub def entry_indexed(entries: list[tuple[bytes, bool]]) -> int:
    return take(entries[0][0], entries[0][1])

pub def static_largest() -> int:
    return largest(numbers) + len(numbers)

def rendered(items: Borrowed[list[int]]) -> str:
    return f"{items[0]} {items[1]}"

pub def static_rendered() -> str:
    return rendered(numbers)

pub def entry_copied(entries: list[tuple[bytes, bool]]) -> int:
    entry = entries[0]
    return take(entry[0], entry[1])

def occurrences[T with (Clone, Eq)](values: list[T], key: T) -> int:
    mut total = 0
    for value in values:
        if value == key:
            total += 1
    return total

pub def occurrences_closed(names: list[str], values: list[int]) -> int:
    return occurrences(names, "a") + occurrences(values, 1)
"#;

/// Every function above plans, and the driver admits the whole plan.
#[test]
fn slice_input_plans_pass_validation() -> Result<(), Box<dyn std::error::Error>> {
    validate_library(SOURCE)
}

/// Check, build and plan one library module, then run the driver's plan validation over it.
pub(super) fn validate_library(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker
        .check_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    let module = build_body_ir_module(
        &program,
        &[],
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    );
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec!["lib.incn".to_owned()],
        ..Default::default()
    };
    let UnitPlanning::Complete(Some(plan)) = unit_plan(
        &[module],
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut PlanAdmissions::default(),
    )?
    else {
        return Err("missing library plan".into());
    };
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    super::validate(&declarations, &plan.functions, true)?;
    Ok(())
}
