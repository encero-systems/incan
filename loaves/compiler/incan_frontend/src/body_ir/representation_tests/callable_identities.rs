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

/// Checking orders a union's members by source name and a lowered body by carrier name. Both name the callable alike,
/// also when a class sorts before a model and in whatever order the source writes the members.
#[test]
fn a_union_in_a_signature_keeps_the_checked_identity() -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Denied:\n    reason: str\nclass Missing:\n    pub key: str\ndef first(key: str) -> Result[str, Union[Missing, Denied]]:\n    return Ok(key)\ndef second(key: str) -> Result[str, Union[Denied, Missing]]:\n    return Ok(key)\ndef third(value: Union[Missing, int, Denied]) -> int:\n    return 1\n";
    let (_, facts, seed) = checked_seed(source)?;
    let mut signatures = Vec::new();
    for name in ["first", "second", "third"] {
        let body = seed
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or_else(|| format!("missing body of `{name}`"))?;
        let canonical = body.canonical.as_ref().ok_or("the function has no checked identity")?;
        let checked = facts
            .declarations
            .source_identities
            .get(canonical)
            .ok_or_else(|| format!("checking gave `{name}` no source identity"))?;
        assert_eq!(body.stable_callable_identity(None).as_ref(), Some(checked), "{name}");
        signatures.push(checked.signature.clone().ok_or("the function has no signature")?);
    }
    assert_eq!(signatures[0], signatures[1]);
    assert_ne!(signatures[0], signatures[2]);
    Ok(())
}
