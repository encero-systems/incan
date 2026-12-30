//! A later `for` clause of a generator expression reads a list its step's environment holds in place: each call of the
//! step is lent the list as the shared list reference the native plan admits for a parameter, never a copy.

/// Later clauses over local lists of integers, of tuples and of models.
const SOURCE: &str = r#"
model Boxed:
    value: int

def sums(outer: list[int], inner: list[int]) -> list[int]:
    return (x + y for x in outer for y in inner).collect()

def pairs(outer: list[int], inner: list[tuple[int, int]]) -> list[int]:
    return (x + left + right for x in outer for left, right in inner).collect()

def boxed(outer: list[Boxed], inner: list[Boxed]) -> list[int]:
    return (x.value * y.value for x in outer if x.value > 0 for y in inner if y.value > x.value).collect()
"#;

/// Each step that lends its environment's list takes it as a list reference, and no step takes a scalar reference to
/// an owned list.
#[test]
fn a_later_clause_borrows_its_list_as_a_list_reference() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::PlanType;
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    let mut failures = Vec::new();
    for name in ["sums", "pairs", "boxed"] {
        let steps: Vec<_> = plan
            .functions
            .iter()
            .filter(|frame| frame.name.contains("generator_step") && frame.name.contains(name))
            .collect();
        let lent = steps
            .iter()
            .flat_map(|frame| frame.parameters.iter())
            .filter(|parameter| matches!(parameter.ty, PlanType::ListRef(..)))
            .count();
        let scalar_lists = steps
            .iter()
            .flat_map(|frame| frame.parameters.iter())
            .filter(|parameter| {
                matches!(&parameter.ty, PlanType::ScalarRef(referent)
                    if matches!(referent.as_slice(), [PlanType::List(..)]))
            })
            .count();
        if lent != 1 || scalar_lists != 0 {
            let parameters: Vec<_> = steps
                .iter()
                .map(|frame| (&frame.name, frame.parameters.iter().map(|p| &p.ty).collect::<Vec<_>>()))
                .collect();
            failures.push(format!(
                "{name}: {lent} list loans, {scalar_lists} scalar list loans: {parameters:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// A later clause over a list of the enclosing frame that the frame uses again after building the generator.
const FRAME_LIST: &str = r#"
def later() -> list[int]:
    outer = [10, 20]
    inner = [1, 2]
    sums = (x + y for x in outer for y in inner)
    total = sums.collect()
    println(len(inner))
    return total
"#;

/// The step's environment holds the frame's list as the lent list carrier, the address of its elements: a copyable
/// value with no lifetime of its own, where a reference to the frame's list could not live in the erased generator.
/// No step takes a reference to a list, and no step copies the list.
#[test]
fn a_later_clause_over_a_frame_list_holds_the_lent_list_carrier() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::PlanType;
    let plan = super::borrowed_plans::lowered(FRAME_LIST)?;
    let steps: Vec<_> = plan
        .functions
        .iter()
        .filter(|frame| frame.name.contains("generator_step") && frame.name.contains("later"))
        .collect();
    let parameters: Vec<_> = steps
        .iter()
        .flat_map(|frame| frame.parameters.iter())
        .map(|p| &p.ty)
        .collect();
    let carriers = parameters
        .iter()
        .filter(|ty| {
            matches!(ty, PlanType::RawPointer(false, pointee)
                if matches!(pointee.as_slice(), [PlanType::NativeSlice(elements)] if elements == &[PlanType::Int]))
        })
        .count();
    let lists = parameters
        .iter()
        .filter(|ty| matches!(ty, PlanType::List(..) | PlanType::ListRef(..) | PlanType::ScalarRef(_)))
        .count();
    assert!(carriers >= 2 && lists == 0, "{parameters:?}");
    Ok(())
}

/// A later clause over a local that lends an entry of a dictionary, and so has no storage of its own.
const LENT_ENTRY: &str = r#"
def total(groups: dict[str, set[int]]) -> int:
    members = groups["a"]
    products = (scale * member for scale in [1, 10] for member in members)
    mut sum = 0
    for product in products:
        sum += product
    return sum
"#;

/// The generator captures the entry the local lends, and its deferred body reads that capture rather than the
/// enclosing frame's place.
#[test]
fn a_later_clause_over_a_lent_entry_captures_the_entry() -> Result<(), Box<dyn std::error::Error>> {
    use super::bir;
    let module = super::lent_reads::settled(LENT_ENTRY)?;
    let body = super::lent_reads::body(&module, "total")?;
    let mut generators = Vec::new();
    super::shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue:
                bir::Rvalue::Generator {
                    captured_operands,
                    body: generator,
                    ..
                },
            ..
        } = &statement.kind
        {
            let names: Vec<_> = generator
                .capture_locals
                .iter()
                .map(|local| body.locals[local.index()].name.clone())
                .collect();
            generators.push((captured_operands.len(), names));
        }
    });
    assert_eq!(
        generators,
        vec![(1, vec![Some("members".to_string())])],
        "{}",
        body.render_snapshot()
    );
    Ok(())
}
