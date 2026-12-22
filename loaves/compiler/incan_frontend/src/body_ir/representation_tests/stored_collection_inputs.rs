//! RFC 129 duckborrowing picks the cheapest passing mode for a plain collection input. An input that no path consumes
//! is lent as before. An input that some path stores, returns or hands to an owned slot is taken owned, so the callee
//! makes no copy: a caller passing a temporary or a value at its last use moves it, and only a caller that still needs
//! its value copies it.

use incan_lowering::Plan;

const SOURCE: &str = r#"
model Bag:
    items: list[int]

model Pair:
    names: set[str]
    table: dict[str, int]

def size(values: list[int]) -> int:
    return len(values)

def packed(values: list[int]) -> Bag:
    return Bag(items=values)

def forward(values: list[int]) -> int:
    return size(values)

def relay(values: list[int]) -> Bag:
    return packed(values)

def returned(values: list[int]) -> list[int]:
    return values

def paired(names: set[str], table: dict[str, int]) -> Pair:
    return Pair(names=names, table=table)

def read_pair(names: set[str], table: dict[str, int]) -> int:
    mut total = len(names)
    for key in table:
        total += table[key]
    return total

def looped(values: list[int]) -> int:
    mut total = 0
    for value in values:
        total += value
    return total

def stored_twice(values: list[int]) -> int:
    first = Bag(items=values)
    second = Bag(items=values)
    return len(first.items) + len(second.items)

def fresh() -> Bag:
    return packed([1, 2, 3])

def moved() -> int:
    items = [1, 2]
    bag = packed(items)
    return len(bag.items)

def kept() -> int:
    items = [1, 2]
    bag = packed(items)
    return len(items) + len(bag.items)

def through_value() -> int:
    pack = packed
    return len(pack([4]).items)

class Box[T]:
    pub items: list[T]

    @staticmethod
    pub def of(items: list[T]) -> Box[T]:
        return Box[T](items=items)

    @staticmethod
    pub def count(items: list[T]) -> int:
        return len(items)

def boxed() -> int:
    box = Box[int].of([1, 2])
    return len(box.items) + Box[int].count([3])
"#;

/// The rendered locals and blocks of the planned function whose name is `name`, or that is the static method `name`.
fn plan_of(plan: &Plan, name: &str) -> Result<(String, String), String> {
    let encoded = format!(
        "_method_{}_{}_",
        name.len(),
        name.bytes().map(|byte| byte.to_string()).collect::<Vec<_>>().join("_")
    );
    let function = plan
        .functions
        .iter()
        .find(|function| function.name == name)
        .or_else(|| plan.functions.iter().find(|function| function.name.contains(&encoded)))
        .ok_or_else(|| format!("missing planned function {name}"))?;
    let inputs = function.locals[1..=function.parameters.len()]
        .iter()
        .map(|local| format!("{:?}", local.ty))
        .collect::<Vec<_>>()
        .join(", ");
    Ok((inputs, format!("{:?}", function.blocks)))
}

/// A consumed input takes its collection by value and copies nothing; a read-only input is still lent.
#[test]
fn a_consumed_collection_input_is_taken_owned() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    for (name, inputs) in [
        ("packed", "List(Int, 1)"),
        ("relay", "List(Int, 1)"),
        ("returned", "List(Int, 1)"),
        ("paired", "Set(Str), Dict(Str, Int)"),
        ("of", "List(Int, 1)"),
    ] {
        let (planned, blocks) = plan_of(&plan, name)?;
        assert_eq!(planned, inputs, "{name}: {blocks}");
        assert!(
            !blocks.contains("[]::to_vec") && !blocks.contains("clone_list") && !blocks.contains("clone_set"),
            "{name} copies its input: {blocks}"
        );
    }
    for name in ["size", "forward", "looped", "read_pair", "count"] {
        let (planned, blocks) = plan_of(&plan, name)?;
        assert!(
            !planned.contains("List(") && !planned.contains("Set(") && !planned.contains("Dict("),
            "{name} takes a read-only input owned: {planned}"
        );
        assert!(
            !blocks.contains("clone_list") && !blocks.contains("[]::to_vec"),
            "{name}: {blocks}"
        );
    }
    // Storing the input twice copies it once, for the store that is not its last use.
    let (planned, blocks) = plan_of(&plan, "stored_twice")?;
    assert_eq!(planned, "List(Int, 1)", "{blocks}");
    assert_eq!(blocks.matches("clone_list").count(), 1, "{blocks}");
    // Every empty collection keeps the concrete storage its argument, return or comparison context supplies.
    for (annotation, populated, empty) in [
        ("list[str]", "[\"present\"]", "[]"),
        ("dict[str, int]", "{\"present\": 1}", "{}"),
        ("set[str]", "{\"present\"}", "set()"),
    ] {
        for expression in [
            format!("count({empty})"),
            format!("{empty} == values"),
            format!("values != ({empty})"),
        ] {
            let source = format!(
                "def count(items: {annotation}) -> bool:\n    return len(items) == 0\n\ndef total() -> bool:\n    values: {annotation} = {populated}\n    return {expression}\n"
            );
            let plan = super::borrowed_plans::lowered(&source)
                .map_err(|error| format!("{annotation}: {expression}: {error}"))?;
            assert!(!plan.functions.is_empty());
        }
        let source = format!("def fresh() -> {annotation}:\n    return {empty}\n");
        super::borrowed_plans::lowered(&source).map_err(|error| format!("{annotation} return: {error}"))?;
    }
    Ok(())
}

/// A caller moves a temporary or a value at its last use into an owned input and copies only a value it still needs.
#[test]
fn a_caller_copies_an_owned_collection_argument_only_when_it_keeps_it() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    for name in ["fresh", "moved", "boxed"] {
        let (_, blocks) = plan_of(&plan, name)?;
        assert!(
            !blocks.contains("clone_list") && !blocks.contains("[]::to_vec"),
            "{name} copies a moved argument: {blocks}"
        );
    }
    let (_, kept) = plan_of(&plan, "kept")?;
    assert_eq!(kept.matches("clone_list").count(), 1, "{kept}");
    let (_, through_value) = plan_of(&plan, "through_value")?;
    assert!(!through_value.contains("nsupported"), "{through_value}");
    Ok(())
}

const ASYNC_SOURCE: &str = r#"
model Bag:
    items: list[int]

async def stored_later(values: list[int]) -> Bag:
    return Bag(items=values)

async def counted_later(values: list[int]) -> int:
    return len(values)

async def call_later() -> int:
    bag = await stored_later([1, 2])
    kept = [3]
    total = await counted_later(kept)
    return len(bag.items) + total + len(kept)
"#;

/// An async frame's future owns a collection input the frame consumes and holds the loan of one it only reads. The
/// evaluator receives each capture at that storage, and neither it nor the caller copies the collection.
#[test]
fn an_async_frame_captures_a_collection_input_at_its_passing() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(ASYNC_SOURCE)?;
    let (stored, blocks) = plan_of(&plan, "__incan_async_body_stored_later")?;
    assert!(
        stored.contains("List(Int") && !stored.contains("ListRef("),
        "{stored}: {blocks}"
    );
    let (counted, blocks) = plan_of(&plan, "__incan_async_body_counted_later")?;
    assert!(counted.contains("ListRef("), "{counted}: {blocks}");
    for name in [
        "__incan_async_body_stored_later",
        "__incan_async_body_counted_later",
        "__incan_async_body_call_later",
    ] {
        let (_, blocks) = plan_of(&plan, name)?;
        assert!(
            !blocks.contains("clone_list") && !blocks.contains("[]::to_vec"),
            "{name} copies a collection: {blocks}"
        );
    }
    Ok(())
}
