//! A lowered callable names its declaration by the signature that checking gave it.

use super::checked_seed;

/// A method of a generic type binds the type's parameters before its own, in checking and in its lowered body alike.
#[test]
fn a_generic_types_method_keeps_its_checked_identity() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Packet[T]:\n    value: T\n    def payload(self) -> T:\n        return self.value\n    def paired[U](self, other: U) -> Tuple[T, U]:\n        return (self.value, other)\n    def slots(self) -> int:\n        return 1\n";
    let (_, facts, seed) = checked_seed(source)?;
    for name in ["payload", "paired", "slots"] {
        let body = seed
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or_else(|| format!("missing body of `{name}`"))?;
        let canonical = body.canonical.as_ref().ok_or("the method has no checked identity")?;
        let checked = facts
            .declarations
            .source_identities
            .get(canonical)
            .ok_or_else(|| format!("checking gave `{name}` no source identity"))?;
        assert_eq!(body.stable_callable_identity(None).as_ref(), Some(checked), "{name}");
    }
    Ok(())
}
