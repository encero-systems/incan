//! Source rebinding contracts are independent of native Copy storage.

use incan_lowering::PlanType;

/// The ordinary mutable marker lends tuples, sized numbers and frozen values, while int keeps its local copy.
#[test]
fn caller_visible_copy_values_lend_their_storage() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
const FIRST: FrozenStr = "a"
const SECOND: FrozenStr = "b"
const FIRST_BYTES: FrozenBytes = b"a"
const SECOND_BYTES: FrozenBytes = b"b"
const FIRST_LIST: FrozenList[int] = [1]
const SECOND_LIST: FrozenList[int] = [2]

def pair(mut value: tuple[int, int]) -> None:
    value = (3, 4)

def narrow(mut value: i16) -> None:
    value = 2i16

def text(mut value: FrozenStr) -> None:
    value = SECOND

def bytes_value(mut value: FrozenBytes) -> None:
    value = SECOND_BYTES

def frozen(mut value: FrozenList[int]) -> None:
    value = SECOND_LIST

def copied(mut value: int) -> None:
    value = 2

def forward(mut value: i16) -> None:
    narrow(value)

def main() -> None:
    mut tuple_value = (1, 2)
    pair(tuple_value)
    assert tuple_value == (3, 4)
    mut small = 1i16
    forward(small)
    assert small == 2i16
    mut string: FrozenStr = FIRST
    text(string)
    assert string == SECOND
    mut data: FrozenBytes = FIRST_BYTES
    bytes_value(data)
    assert data == SECOND_BYTES
    mut values: FrozenList[int] = FIRST_LIST
    frozen(values)
    assert values == SECOND_LIST
    mut original = 1
    copied(original)
    assert original == 1
"#;
    let plan = super::borrowed_plans::lowered(source)?;
    for (name, expected) in [
        (
            "pair",
            PlanType::TupleMutRef(vec![incan_mir_plan_native::TupleElement::Int; 2]),
        ),
        ("narrow", PlanType::ScalarMutRef(vec![PlanType::I16])),
        ("text", PlanType::ScalarMutRef(vec![PlanType::FrozenStr])),
        ("bytes_value", PlanType::ScalarMutRef(vec![PlanType::FrozenBytes])),
        (
            "frozen",
            PlanType::ScalarMutRef(vec![PlanType::FrozenCollection(
                "FrozenList".into(),
                vec![PlanType::Int],
            )]),
        ),
        ("copied", PlanType::Int),
    ] {
        let function = plan
            .functions
            .iter()
            .find(|function| function.name == name)
            .ok_or_else(|| {
                format!(
                    "missing function {name}: {:?}",
                    plan.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
                )
            })?;
        assert_eq!(function.parameters[0].ty, expected, "{name}");
    }
    Ok(())
}

/// A function item handed to a generic `mut` callable parameter is lent as the pointer the parameter holds.
#[test]
fn a_function_item_reaches_a_mutable_generic_callable_parameter() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def apply[F with Callable[(int) -> int]](mut step: F) -> int:\n    return step(2)\n\ndef double(value: int) -> int:\n    return value * 2\n\ndef main() -> None:\n    assert apply(double) == 4\n",
    )?;
    Ok(())
}
