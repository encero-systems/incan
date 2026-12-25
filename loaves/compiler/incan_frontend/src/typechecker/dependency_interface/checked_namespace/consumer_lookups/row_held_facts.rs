//! A namespace sealed from its checked rows answers a consumer as the provider's sources do: a method a partial preset
//! declares, a module's derive bundle and its trait defaults, a union type alias and an alias of an overloaded
//! function.

use super::{Arc, program, providers_of, refusals_against};

/// A class with a method partial preset, a union type alias and an alias of an overloaded function.
const HELPERS: &str = concat!(
    "pub class Box:\n    pub v: int\n\n",
    "    pub def add(self, n: int) -> int:\n        return n + self.v\n\n",
    "    capped = partial add(n=3)\n\n",
    "pub model Lit:\n    pub v: int\n\n",
    "pub model Ref:\n    pub name: str\n\n",
    "pub type Expr = Union[Lit, Ref]\n\n",
    "pub def pick(v: int) -> int:\n    return v\n\n",
    "pub def pick(v: str) -> str:\n    return v\n\n",
    "pub picked = alias pick\n",
);

/// A module that declares a derive bundle of two traits with default methods.
const CODEC: &str = concat!(
    "__derives__ = [Encode, Label]\n\n",
    "pub trait Encode:\n    def tag(self) -> str:\n        return \"encoded\"\n\n",
    "pub trait Label:\n    def label(self) -> str:\n        return \"labeled\"\n",
);

/// A module whose derive bundle names a trait of `codec` it imports under another name.
const RELAY: &str = "from codec import Encode as Encoder\n\n__derives__ = [Encoder]\n";

/// A facade that re-exports the overload set of `helpers` and aliases it.
const FACADE: &str = "pub from helpers import pick\n\npub chosen = alias pick\n";

/// One consumer: what it reads, the provider modules and their sources, and the consumer's source.
type Consumer = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
);

/// Consumers, each reading one fact through the namespace of the provider it names.
const CONSUMERS: [Consumer; 8] = [
    (
        "a method a partial preset declares",
        &["helpers"],
        &[HELPERS],
        "from helpers import Box\n\ndef main() -> None:\n    println(Box(v=0).capped())\n",
    ),
    (
        "a member of a union type alias as the alias",
        &["helpers"],
        &[HELPERS],
        "from helpers import Expr, Lit\n\ndef make() -> Expr:\n    return Lit(v=1)\n\ndef main() -> None:\n    make()\n",
    ),
    (
        "an alias of an overloaded function",
        &["helpers"],
        &[HELPERS],
        "from helpers import picked\n\ndef main() -> None:\n    println(picked(1))\n    println(picked(\"a\"))\n",
    ),
    (
        "a module derive bundle",
        &["codec"],
        &[CODEC],
        "import codec\n\n@derive(codec)\nmodel Item:\n    value: int\n\ndef main() -> None:\n    println(Item(value=1).tag())\n",
    ),
    (
        "a module derive bundle under an alias",
        &["codec"],
        &[CODEC],
        "import codec as formats\n\n@derive(formats)\nmodel Item:\n    value: int\n\ndef main() -> None:\n    println(Item(value=1).label())\n",
    ),
    (
        "a module's trait derived by its qualified name",
        &["codec"],
        &[CODEC],
        "import codec as formats\n\n@derive(formats.Label)\nmodel Item:\n    value: int\n\ndef main() -> None:\n    println(Item(value=1).label())\n",
    ),
    (
        "a derive bundle entry the module imports under another name",
        &["codec", "relay"],
        &[CODEC, RELAY],
        "import relay\n\n@derive(relay)\nmodel Item:\n    value: int\n\ndef main() -> None:\n    println(Item(value=1).tag())\n",
    ),
    (
        "an alias of a re-exported overload set",
        &["helpers", "facade"],
        &[HELPERS, FACADE],
        "from facade import chosen\n\ndef main() -> None:\n    println(chosen(1))\n",
    ),
];

/// Each consumer checks through the provider's sealed and restored namespaces as through its source.
#[test]
fn a_consumer_reads_row_held_facts_as_through_the_source() -> Result<(), String> {
    let mut refused = Vec::new();
    for (kind, modules, texts, source) in CONSUMERS {
        let (sources, sealed) = providers_of(modules, texts)?;
        let consumer = program(source)?;
        let fresh = sealed.iter().map(|namespace| Arc::clone(&namespace.fresh)).collect();
        let restored = sealed.iter().map(|namespace| Arc::clone(&namespace.restored)).collect();
        for (route, interfaces) in [("source", None), ("fresh", Some(fresh)), ("restored", Some(restored))] {
            let errors = refusals_against(&consumer, modules, &sources, interfaces);
            if !errors.is_empty() {
                let messages = errors.into_iter().map(|error| error.message).collect::<Vec<_>>();
                refused.push(format!("{kind} through the {route} namespace: {messages:?}"));
            }
        }
    }
    assert_eq!(refused, Vec::<String>::new());
    Ok(())
}
