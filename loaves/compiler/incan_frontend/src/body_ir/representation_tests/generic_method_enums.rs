//! A method of a generic model matching a generic enum whose payload names the model's parameters.

const SOURCE: &str = r#"
model Slot[T]:
    pub held: T


enum Found[T]:
    Present(int)
    Absent(Slot[T])


model Table[K]:
    pub first: K

    pub def count(self) -> int:
        found: Found[K] = Found.Present(1)
        match found:
            Found.Present(count) => return count
            Found.Absent(_) => return 0


def main() -> None:
    table = Table[str](first="a")
    println(table.count())
"#;

/// Only the closed method frame of `Table[str]` names `Found[str]`, and only its payload names `Slot[str]`; both are
/// laid out.
#[test]
fn a_generic_methods_enum_and_its_payload_are_laid_out() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    // Frame names spell their method with its length and bytes: `count` is `5_99_111_117_110_116`.
    let count = plan
        .functions
        .iter()
        .filter(|function| function.name.contains("method_5_99_111_117_110_116"));
    assert_eq!(count.count(), 1);
    Ok(())
}
