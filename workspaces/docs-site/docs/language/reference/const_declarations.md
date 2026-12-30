# Constants

`const NAME = expression` declares a compile-time value at module scope. `const NAME: Type = expression` specifies its type. `pub const` exports it. Without an annotation, the initializer must determine the type. The value is immutable. A collection literal produces the corresponding [frozen collection](frozen_collections.md), and a mutable collection annotation is refused.

A public constant whose structural snapshot exceeds the compiler's 64 MiB record budget is refused at its declaration with `INCAN-T0001`. The diagnostic names the constant and its module. A constant outside the [structural value contract](stdlib/registry.md#structural-values) still exports its type; using it as a structural value is refused with its original reason.

## Initializers

| Form | Contract |
| --- | --- |
| Literal or parenthesized expression | A constant literal or the value of the enclosed constant expression. |
| Name or qualified reference | An Incan constant or a Rust import established as a constant by its checked declaration. A dependency cycle is refused. |
| Tuple, list, set or dictionary literal | Each element, key and value must be constant. An empty collection needs a type annotation. |
| Unary or binary operation | Operands must be constant and of types supported by the operator. |
| Index or slice | The base must be a string. Positions and a slice step must be integers. An invalid index or zero step is refused. |
| Constructor | A supported constant model, a partial preset of a constant model constructor, or an integer newtype with one positional constant argument that can be constructed without runtime validation. Arguments must be constant. |
| Other calls, control flow, comprehensions, closures and f-strings | Refused in a const initializer. |

| Diagnostic | Refusal |
| --- | --- |
| `INCAN-T0142` | The newtype construction requires a runtime validation hook. |
| `INCAN-T0143` | A Rust import cannot be established as a constant. |
| `INCAN-T0144` | Division, floor division or remainder has a known zero divisor. |

```incan
const BASE = 6
const DOUBLE: int = BASE * 2

def main() -> None:
    println(DOUBLE)
```
