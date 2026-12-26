//! Methods refused beside a `Hash` derive: an authored `__hash__`, which a set or dict never calls, and an authored
//! equality, which the derived hash cannot follow; and the remedy a set-element or dict-key refusal offers a type that
//! defines either.

use crate::diagnostics::CompileError;
use crate::diagnostics::errors::{EqualityOwner, HashRemedy};
use crate::symbols::ResolvedType;
use crate::typechecker::diagnostic_test_support::{checked_source, source_errors};

/// The one refusal whose message names `subject`, with the stable code every derive-contract refusal carries.
fn refusal_naming<'a>(errors: &'a [CompileError], subject: &str) -> Result<&'a CompileError, String> {
    let mut named = errors.iter().filter(|error| error.message.contains(subject));
    let (Some(refusal), None) = (named.next(), named.next()) else {
        return Err(format!("expected one refusal naming {subject}: {errors:?}"));
    };
    assert_eq!(refusal.stable_code(), Some("INCAN-T0001"), "{refusal:?}");
    Ok(refusal)
}

/// A `__hash__` beside `@derive(Hash)` or `Hash` in `@rust.derive(...)`, declared, inherited or from a trait's
/// default body, is refused: the refusal says the method is never called and the hint is what the author of the type
/// can do. Without the derive it stays an ordinary method.
#[test]
fn an_authored_hash_beside_a_hash_derive_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let never_called = "a set or dict hashes through the Hash derive and never calls __hash__";
    let refused = [
        (
            "@derive(Eq, Hash)\nmodel Key:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n",
            "model 'Key' defines __hash__ and derives Hash: ",
            "Remove the __hash__ method; the Hash derive hashes every field of 'Key'",
        ),
        (
            "@rust.derive(PartialEq, Eq, Hash)\nmodel Key:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n",
            "model 'Key' defines __hash__ and derives Hash through @rust.derive: ",
            "Remove the __hash__ method; the Hash derive hashes every field of 'Key'",
        ),
        (
            "@derive(Eq, Hash)\nmodel Key with Hash:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n",
            "model 'Key' defines __hash__ and derives Hash: ",
            "Remove the __hash__ method and the 'with Hash' adoption that requires it; the Hash derive hashes every \
             field of 'Key'",
        ),
        (
            "class Base:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n\n@derive(Eq, Hash)\nclass Key extends Base:\n    label: str\n",
            "class 'Key' inherits __hash__ from 'Base' and derives Hash: ",
            "Drop Hash from @derive(...) on 'Key', or remove __hash__ from 'Base'",
        ),
        (
            "trait Hashed:\n    def __hash__(self) -> int:\n        return 1\n\n@derive(Eq, Hash)\nmodel Key with Hashed:\n    id: int\n",
            "model 'Key' gets __hash__ from the default body of trait 'Hashed' and derives Hash: ",
            "Drop Hash from @derive(...) on 'Key', or stop adopting 'Hashed'",
        ),
    ];
    for (source, subject, hint) in refused {
        let errors = source_errors(source, false)?;
        let refusal = refusal_naming(&errors, subject)?;
        assert!(refusal.message.ends_with(never_called), "{refusal:?}");
        assert_eq!(refusal.hints(), [hint], "{source}");
    }
    let ordinary = "@derive(Eq)\nmodel Key:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n";
    let errors = source_errors(ordinary, false)?;
    assert!(
        errors.iter().all(|error| !error.message.contains("__hash__")),
        "{errors:?}"
    );
    Ok(())
}

/// Without the derive, a type whose only hash is an authored `__hash__` is refused as a set element, and the refusal
/// says that a set or dict never calls that method.
#[test]
fn a_key_hashed_only_by_its_own_method_is_told_the_method_never_runs() -> Result<(), Box<dyn std::error::Error>> {
    let source = "@derive(Eq)\nmodel Key:\n    id: int\n\n    def __hash__(self) -> int:\n        return self.id\n\n\
                  def main() -> None:\n    seen: set[Key] = {Key(id=1)}\n    println(len(seen))\n";
    let (checker, errors) = checked_source(source, false)?;
    assert!(
        errors.iter().any(|error| error.stable_code() == Some("INCAN-T0114")),
        "expected INCAN-T0114: {errors:?}"
    );
    assert_eq!(
        checker.hash_remedy(&ResolvedType::Named("Key".into())),
        HashRemedy::AuthoredHash { adopts_hash: false }
    );
    Ok(())
}

/// A set-element or dict-key refusal chooses its remedy by whether the type's `__eq__` compares two of its values:
/// one that does gives way, with any `__hash__`, to derived `Eq` and `Hash`; one that serves only its operator
/// provides no `Eq`; a `__hash__` alone is removed; a type with neither adds derives.
#[test]
fn a_hash_refusal_chooses_its_remedy_by_what_the_equality_supplies() -> Result<(), Box<dyn std::error::Error>> {
    let equality = "\n    def __eq__(self, other: Key) -> bool:\n        return self.id == other.id\n";
    let operator = "\n    def __eq__(self, other: int) -> bool:\n        return self.id == other\n";
    let hash = "\n    def __hash__(self) -> int:\n        return self.id\n";
    let cases = [
        (
            format!("model Key with Eq:\n    id: int\n{equality}"),
            HashRemedy::AuthoredEquality { dunder: "__eq__", owner: EqualityOwner::Own, authored_hash: false },
        ),
        (
            format!("model Key with Eq:\n    id: int\n{equality}{hash}"),
            HashRemedy::AuthoredEquality { dunder: "__eq__", owner: EqualityOwner::Own, authored_hash: true },
        ),
        (
            "model Key:\n    id: int\n\n    def __ne__(self, other: Key) -> bool:\n        return self.id != other.id\n"
                .to_owned(),
            HashRemedy::AuthoredEquality { dunder: "__ne__", owner: EqualityOwner::Own, authored_hash: false },
        ),
        (
            format!("class Base:\n    id: int\n{}\nclass Key extends Base:\n    label: str\n", equality.replace("Key", "Base")),
            HashRemedy::AuthoredEquality {
                dunder: "__eq__",
                owner: EqualityOwner::Base("Base".to_owned()),
                authored_hash: false,
            },
        ),
        (
            "trait Same:\n    def __eq__(self, other: Self) -> bool:\n        return true\n\nmodel Key with Same:\n    id: int\n"
                .to_owned(),
            HashRemedy::AuthoredEquality {
                dunder: "__eq__",
                owner: EqualityOwner::Trait("Same".to_owned()),
                authored_hash: false,
            },
        ),
        (
            format!("@derive(Hash)\nmodel Key:\n    id: int\n{operator}"),
            HashRemedy::OperatorEquality,
        ),
        (
            format!("@derive(Eq)\nmodel Key:\n    id: int\n{hash}"),
            HashRemedy::AuthoredHash { adopts_hash: false },
        ),
        (
            format!("@derive(Eq)\nmodel Key with Hash:\n    id: int\n{hash}"),
            HashRemedy::AuthoredHash { adopts_hash: true },
        ),
        ("model Key:\n    id: int\n".to_owned(), HashRemedy::AddDerives),
    ];
    for (source, remedy) in cases {
        let (checker, _) = checked_source(&source, false)?;
        assert_eq!(
            checker.hash_remedy(&ResolvedType::Named("Key".into())),
            remedy,
            "{source}"
        );
    }
    Ok(())
}

/// An `__eq__` or `__ne__` that compares two values of the type, declared, inherited or from a trait's default body,
/// is refused beside a `Hash` derive, since equal values must hash equally and the derived hash covers every field.
/// One beside a derive that also provides it gets the conflict that says to keep one. The derives alone, an authored
/// equality without `Hash`, and an operator-only `__eq__`, which supplies no equality of the type's values, stay
/// accepted.
#[test]
fn an_authored_equality_beside_a_hash_derive_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let refused = [
        (
            "@derive(Hash)\nmodel Key with Eq:\n    id: int\n    label: str\n\n    def __eq__(self, other: Key) -> bool:\n        return self.id == other.id\n",
            "model 'Key' defines __eq__ and derives Hash: ",
            "Add Eq beside Hash in @derive(...) and remove the __eq__ method, or drop Hash from @derive(...) on 'Key' \
             and do not use 'Key' as a set element or dict key",
        ),
        (
            "@rust.derive(Hash)\nmodel Key:\n    id: int\n\n    def __ne__(self, other: Key) -> bool:\n        return self.id != other.id\n",
            "model 'Key' defines __ne__ and derives Hash through @rust.derive: ",
            "Add Eq beside Hash in @rust.derive(...) and remove the __ne__ method, or drop Hash from @rust.derive(...) \
             on 'Key' and do not use 'Key' as a set element or dict key",
        ),
        (
            "class Base:\n    id: int\n\n    def __eq__(self, other: Base) -> bool:\n        return self.id == other.id\n\n@derive(Hash)\nclass Key extends Base:\n    label: str\n",
            "class 'Key' inherits __eq__ from 'Base' and derives Hash: ",
            "Drop Hash from @derive(...) on 'Key', or remove __eq__ from 'Base'",
        ),
        (
            "trait Same:\n    def __eq__(self, other: Self) -> bool:\n        return true\n\n@derive(Hash)\nmodel Key with Same:\n    id: int\n",
            "model 'Key' gets __eq__ from the default body of trait 'Same' and derives Hash: ",
            "Drop Hash from @derive(...) on 'Key', or stop adopting 'Same'",
        ),
    ];
    for (source, subject, hint) in refused {
        let errors = source_errors(source, false)?;
        let refusal = refusal_naming(&errors, subject)?;
        assert!(
            refusal.message.contains("equal values must hash equally"),
            "{refusal:?}"
        );
        assert_eq!(refusal.hints(), [hint], "{source}");
    }
    let derived = "@derive(Eq, Hash)\nmodel Key:\n    id: int\n\n    def __eq__(self, other: Key) -> bool:\n        return self.id == other.id\n";
    let errors = source_errors(derived, false)?;
    let conflict = refusal_naming(&errors, "model 'Key' defines __eq__ and derives Eq, which both provide")?;
    assert!(
        errors.iter().all(|error| !error.message.contains("must hash equally")),
        "{conflict:?} {errors:?}"
    );
    let accepted = [
        "@derive(Eq, Hash)\nmodel Key:\n    id: int\n    label: str\n",
        "model Key:\n    id: int\n\n    def __eq__(self, other: Key) -> bool:\n        return self.id == other.id\n",
        "@derive(Hash)\nmodel Column:\n    name: str\n\n    def __eq__(self, other: str) -> bool:\n        return self.name == other\n",
    ];
    for source in accepted {
        let errors = source_errors(source, false)?;
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
    Ok(())
}
