//! A declaration is found by the declaration it came from, never by a same-named declaration of the consumer: a
//! trait's supertraits, the language's `Display`, an enum and its variants, a base class, a newtype and a type alias,
//! through the providers' sources and through their fresh and restored namespaces.

use super::{Arc, differing_tables, program, providers_of, refusals_against};

/// The provider modules, in the order a consumer's checker reads them.
const MODULES: [&str; 2] = ["parts", "uses"];

/// A trait with a supertrait, a trait of its own named `Display` and a class adopting it, an enum, a base class, a
/// newtype and a type alias, each with a function that returns it.
const PARTS: &str = concat!(
    "pub trait Labeled:\n    def label(self) -> str:\n        return \"label\"\n\n",
    "pub trait Tagged with Labeled:\n    def tag(self) -> str:\n        return \"tag\"\n\n",
    "pub trait Display:\n    def show(self) -> str:\n        return \"show\"\n\n",
    "pub class Plain with Display:\n    pub size: int\n\n",
    "pub enum Lookup:\n    Found(int)\n    Missing\n\n",
    "pub def find(key: int) -> Lookup:\n    if key > 0:\n        return Lookup.Found(key)\n    return Lookup.Missing\n\n",
    "pub class Cells:\n    pub size: int\n\n    pub def get(self, index: int) -> int:\n        return index + 3\n\n",
    "pub type Meters = newtype int\n\n",
    "pub def meters() -> Meters:\n    return Meters(1)\n\n",
    "pub type Count = int\n\n",
    "pub def count() -> Count:\n    return 1\n",
);

/// A class that adopts `Tagged` only, so `Labeled` reaches it as a supertrait, and a subclass of `Cells`.
const USES: &str = concat!(
    "from parts import Cells, Tagged\n\n",
    "pub class Badge with Tagged:\n    pub rows: int\n\n",
    "pub class Grid extends Cells:\n    pub rows: int\n",
);

/// A consumer's own trait named like the supertrait `Labeled` of `parts`, whose method has another result type.
const OWN_LABELED: &str = "trait Labeled:\n    def label(self) -> int:\n        return 1\n\n";

/// A consumer's own enum named like the enum of `parts`, whose constructor has another payload type.
const OWN_LOOKUP: &str = "enum Lookup:\n    Found(str)\n    Missing\n\n";

/// One consumer: what it does, its source, whether its check is refused, and the text its refusals must hold.
type Consumer = (&'static str, &'static str, bool, &'static [&'static str]);

/// Consumers, each beside a declaration of its own named like one of the providers'.
const CONSUMERS: [Consumer; 17] = [
    (
        "an `int` binding of a supertrait's method",
        "from uses import Badge\n\n{OWN_LABELED}def main() -> None:\n    value: int = Badge(rows=1).label()\n    println(value)\n",
        true,
        &["trait `Labeled` of module `parts`", "`Labeled` of module `main`"],
    ),
    (
        "a `str` binding of a supertrait's method",
        "from uses import Badge\n\n{OWN_LABELED}def main() -> None:\n    value: str = Badge(rows=1).label()\n    println(value)\n",
        false,
        &[],
    ),
    (
        "a bound on the consumer's own trait named like a supertrait",
        "from uses import Badge\n\n{OWN_LABELED}def take[T with Labeled](value: T) -> int:\n    return value.label()\n\ndef main() -> None:\n    println(take(Badge(rows=1)))\n",
        true,
        &[],
    ),
    (
        "a bound on the supertrait itself",
        "import parts\nfrom uses import Badge\n\n{OWN_LABELED}def take[T with parts.Labeled](value: T) -> str:\n    return value.label()\n\ndef main() -> None:\n    println(take(Badge(rows=1)))\n",
        false,
        &[],
    ),
    (
        "an `int` binding of a supertrait's method on the consumer's own adopter",
        "import parts\n\n{OWN_LABELED}class Mine with parts.Tagged:\n    pub rows: int\n\ndef main() -> None:\n    value: int = Mine(rows=1).label()\n    println(value)\n",
        true,
        &[],
    ),
    (
        "a `str` binding of a supertrait's method on the consumer's own adopter",
        "import parts\n\n{OWN_LABELED}class Mine with parts.Tagged:\n    pub rows: int\n\ndef main() -> None:\n    value: str = Mine(rows=1).label()\n    println(value)\n",
        false,
        &[],
    ),
    (
        "printing a class that adopts a provider's trait named `Display`",
        "from parts import Plain\n\ndef main() -> None:\n    println(Plain(size=1))\n",
        true,
        &["`Display` of module `parts`"],
    ),
    (
        "printing a class that adopts the consumer's own trait named `Display`",
        "trait Display:\n    def show(self) -> str:\n        return \"show\"\n\nclass Own with Display:\n    pub size: int\n\ndef main() -> None:\n    println(Own(size=1))\n",
        true,
        &["`Display` of module `main`"],
    ),
    (
        "a `match` on a provider's enum with the consumer's own constructor patterns",
        "from parts import find\n\n{OWN_LOOKUP}def main() -> None:\n    match find(2):\n        Lookup.Found(value) => println(value)\n        Lookup.Missing => println(0)\n",
        true,
        &[],
    ),
    (
        "an `if let` on a provider's enum with the consumer's own constructor pattern",
        "from parts import find\n\n{OWN_LOOKUP}def main() -> None:\n    if let Lookup.Found(value) = find(2):\n        println(value)\n",
        true,
        &[],
    ),
    (
        "a provider's variant constructor named through the imported module with the wrong payload",
        "import parts\n\n{OWN_LOOKUP}def main() -> None:\n    value: parts.Lookup = parts.Lookup.Found(\"a\")\n    println(0)\n",
        true,
        &["Argument to 'parts.Lookup.Found'"],
    ),
    (
        "a provider's enum and the consumer's own, each through its own name",
        "import parts\n\n{OWN_LOOKUP}def main() -> None:\n    match parts.find(2):\n        parts.Lookup.Found(value) => println(value + 1)\n        parts.Lookup.Missing => println(0)\n    mine: Lookup = Lookup.Found(\"a\")\n    other: parts.Lookup = parts.Lookup.Found(1)\n",
        false,
        &[],
    ),
    (
        "a `str` binding of a method inherited through a provider's subclass",
        "from uses import Grid\n\nclass Cells:\n    pub size: str\n\n    pub def get(self, index: int) -> str:\n        return \"cell\"\n\nclass Sub extends Grid:\n    pub extra: int\n\ndef main() -> None:\n    value: str = Sub(size=1, rows=2, extra=3).get(1)\n    println(value)\n",
        true,
        &[],
    ),
    (
        "an `int` binding of a method inherited through a provider's subclass",
        "from uses import Grid\n\nclass Cells:\n    pub size: str\n\n    pub def get(self, index: int) -> str:\n        return \"cell\"\n\nclass Sub extends Grid:\n    pub extra: int\n\ndef main() -> None:\n    value: int = Sub(size=1, rows=2, extra=3).get(1)\n    println(value)\n",
        false,
        &[],
    ),
    (
        "a provider's newtype bound to the consumer's own newtype of the same name",
        "from parts import meters\n\ntype Meters = newtype str\n\ndef main() -> None:\n    value: Meters = meters()\n    println(value.0)\n",
        true,
        &["expected 'main.Meters', found 'parts.Meters'"],
    ),
    (
        "a provider's type alias bound to the consumer's own alias of the same name",
        "from parts import count\n\ntype Count = str\n\ndef main() -> None:\n    value: Count = count()\n    println(value)\n",
        true,
        &[],
    ),
    (
        "a provider's type alias bound to its target",
        "from parts import count\n\ntype Count = str\n\ndef main() -> None:\n    value: int = count()\n    println(value)\n",
        false,
        &[],
    ),
];

/// Each consumer is refused or accepted alike through the providers' sources and their fresh and restored
/// namespaces; a refusal holds the text it must, and no refusal names a declaration by a name the compiler made up.
#[test]
fn a_declaration_is_found_by_its_declaration_not_by_a_same_named_one_in_scope() -> Result<(), String> {
    let (sources, sealed) = providers_of(&MODULES, &[PARTS, USES])?;
    let mut wrong = Vec::new();
    for (kind, body, refused, mentions) in CONSUMERS {
        let consumer = program(
            &body
                .replace("{OWN_LABELED}", OWN_LABELED)
                .replace("{OWN_LOOKUP}", OWN_LOOKUP),
        )?;
        let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
        let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
        for (route, interfaces) in [("source", None), ("fresh", Some(fresh)), ("restored", Some(restored))] {
            let errors = refusals_against(&consumer, &MODULES, &sources, interfaces);
            let shown = errors
                .iter()
                .map(|error| format!("{} {:?}", error.message, error.notes()))
                .collect::<Vec<_>>();
            let text = shown.join("\n");
            if errors.is_empty() == refused
                || !mentions.iter().all(|mention| text.contains(mention))
                || text.contains("__incan_")
            {
                wrong.push(format!("{kind} through the {route} namespaces: {shown:?}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// The restored namespaces of these providers hold every table their fresh checks sealed, a trait's supertraits with
/// their declaring modules among them.
#[test]
fn a_restored_namespace_holds_the_declarations_of_a_traits_supertraits() -> Result<(), String> {
    let (_, sealed) = providers_of(&MODULES, &[PARTS, USES])?;
    assert_eq!(
        differing_tables(&MODULES, &sealed),
        Vec::<String>::new(),
        "the restored namespaces differ in these tables"
    );
    Ok(())
}
