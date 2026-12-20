//! Plans whose consumed collection inputs are taken owned pass the driver's plan validation, with the callers that
//! move a temporary or a last use into them and the callers that copy a value they still need.

/// Stored, returned and forwarded collection inputs, generic and concrete, with each kind of caller.
const SOURCE: &str = r#"
model Bag:
    items: list[int]

model Pair:
    names: set[str]
    table: dict[str, int]

pub def packed(values: list[int]) -> Bag:
    return Bag(items=values)

pub def relay(values: list[int]) -> Bag:
    return packed(values)

pub def returned(values: list[int]) -> list[int]:
    return values

pub def paired(names: set[str], table: dict[str, int]) -> Pair:
    return Pair(names=names, table=table)

pub def maybe_stored(values: list[int], keep: bool) -> int:
    if keep:
        bag = Bag(items=values)
        return len(bag.items)
    return len(values)

pub def stored_twice(values: list[int]) -> int:
    first = Bag(items=values)
    second = Bag(items=values)
    return len(first.items) + len(second.items)

pub def fresh() -> Bag:
    return packed([1, 2, 3])

pub def moved() -> int:
    items = [1, 2]
    bag = packed(items)
    return len(bag.items)

pub def kept() -> int:
    items = [1, 2]
    bag = packed(items)
    return len(items) + len(bag.items) + maybe_stored(items, False)

pub def through_value() -> int:
    pack = packed
    return len(pack([4]).items)

pub def from_field(bag: Bag) -> Bag:
    return packed(bag.items)

pub class Box[T]:
    pub items: list[T]

    @staticmethod
    pub def of(items: list[T]) -> Box[T]:
        return Box[T](items=items)

pub def boxed() -> int:
    numbers = [1, 2]
    box = Box[int].of(numbers)
    return len(box.items)
"#;

/// Every function above plans, and the driver admits the whole plan.
#[test]
fn owned_collection_input_plans_pass_validation() -> Result<(), Box<dyn std::error::Error>> {
    super::slice_inputs_tests::validate_library(SOURCE)
}

/// A trait method, whose passing its trait fixes, keeps its input and still stores it.
const TRAIT_FRAME: &str = r#"
model Bag:
    items: list[int]

pub trait Holder:
    def hold(self, values: list[int]) -> Bag: ...

pub model Keeper with Holder:
    pub seed: int

    def hold(self, values: list[int]) -> Bag:
        return Bag(items=values)

pub def kept() -> int:
    items = [1, 2]
    held = Keeper(seed=1).hold(items)
    return len(held.items) + len(items)
"#;

/// The trait method and its caller plan, and the driver admits the whole plan.
#[test]
fn a_trait_method_stores_its_collection_input_and_passes_validation() -> Result<(), Box<dyn std::error::Error>> {
    super::slice_inputs_tests::validate_library(TRAIT_FRAME)
}
