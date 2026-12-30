# Move a project from 0.5 to 0.6

This guide takes a 0.5 project to 0.6: the manifest first, then the source changes, then the commands. Each section shows the error 0.6 reports for the 0.5 spelling, so you can search this page for the message you see. Paths in the messages are shortened to the file's name.

## Rename the manifest

0.6 reads `loaf.toml`. A project that still has only `incan.toml` is refused:

```text
incan check: /path/to/app/incan.toml: `incan.toml` is not a project manifest; rename it to loaf.toml once its tables satisfy the Loaf schema
```

Rename the file, then convert the tables below. A `loaf.toml` whose `[project]` table has `name`, `version` and `scripts` works as it did; the rest of `[project]` (`description`, `authors`, `maintainers`, `license`, `license-files`, `readme`, `homepage`, `repository`, `documentation`, `issues`, `keywords`, `classifiers`, `private`, `features`) and `[build]` are accepted unchanged.

## Convert the manifest table by table

### `[rust-dependencies]` becomes `[dependencies]`

A Rust crate is a registry Loaf under `[dependencies]`, named by `loaf = "crates-io/NAME"`.

```toml
[rust-dependencies]
serde = { version = "1", features = ["derive"] }
```

```text
incan check: /path/to/app/loaf.toml: ["rust-dependencies"]: unsupported: use [dependencies] serde = { loaf = "crates-io/serde", version = "1", features = ["derive"] }
```

```toml
[dependencies]
serde = { loaf = "crates-io/serde", version = "1", features = ["derive"] }
```

A dependency written as a bare version string is refused the same way:

```text
incan check: /path/to/app/loaf.toml: ["dependencies", "helper"]: invalid: dependency must name its Loaf; use helper = { loaf = "crates-io/helper", version = "1.0" }
```

A Rust dependency must match a package, version and feature set in the installed toolchain's declared registry supply. A build that requests an undeclared package reports that it `is outside the toolchain's declared registry supply`.

### A local Cargo crate becomes a Rust-facet Loaf

A `[rust-dependencies]` entry with a `path` names a directory that gets its own `loaf.toml` with a `[rust]` table.

```toml
[rust-dependencies]
native_helper = { path = "native" }
```

```text
incan check: /path/to/app/loaf.toml: ["rust-dependencies"]: unsupported: use [dependencies] native_helper = { loaf = "native_helper", path = "native" }, with a native/loaf.toml whose [rust] table declares the crate
```

```toml
[dependencies]
native_helper = { loaf = "native_helper", path = "native" }
```

and `native/loaf.toml`, beside the crate's `src/lib.rs`:

```toml
[project]
name = "native_helper"
version = "0.1.0"

[rust]
type = "lib"
```

The crate's own Cargo dependencies move into `native/loaf.toml`'s `[dependencies]` in the same Loaf form.

### A Git crate becomes a registry Loaf or a Loaf from Git

Rust crates named by Git are not carried over from 0.5.1. In 0.6 a Git source holds a Loaf: a crate comes from the registry, as the Loaf the registry adopted from it, or its repository becomes a Loaf. A `git` entry is refused with both forms:

```toml
[rust-dependencies]
fancy = { git = "https://github.com/acme/fancy", branch = "main" }
```

```text
incan check: /path/to/app/loaf.toml: ["rust-dependencies"]: unsupported: use [dependencies] fancy = { loaf = "crates-io/fancy", version = "*" }, the Loaf a registry adopted from the crate; a Rust crate from Git is not carried over from 0.5.1, so otherwise give its repository a loaf.toml whose [rust] table declares the crate and use fancy = { git = "https://github.com/acme/fancy", branch = "main" }
```

The registry form works when the crate is published. Otherwise commit a `loaf.toml` to the crate's repository, with a `[rust]` table, as for a local crate above, and depend on it by Git:

```toml
[dependencies]
fancy = { git = "https://github.com/acme/fancy", branch = "main" }
```

`oven lock` resolves the branch to its commit and records that commit in `oven.lock`; the branch moving upstream changes nothing until the entry's revision is edited. A `rev` names a commit by its full id, and a `tag` a release. A Git dependency's compile-time code runs unattended only under a `repository` or `commit` trust entry, which [`oven trust add`](../reference/cli_reference.md#oven-trust) writes. [Project configuration](../reference/project_configuration.md#dependencies) has the rest of the entry's rules.

### A `Cargo.toml` beside `loaf.toml` is ignored

A project directory may keep its `Cargo.toml` beside `loaf.toml`, but Oven never reads it: `loaf.toml` is authoritative. Each command that selects the project warns that the Cargo configuration was ignored, naming the file.

### Test-only crates move to the `test` environment

`[rust-dev-dependencies]`, and `[rust.dev-dependencies]`, become `[envs.test.dependencies]`:

```toml
[rust-dev-dependencies]
serde_json = "1"
```

```text
incan check: /path/to/app/loaf.toml: ["rust-dev-dependencies"]: unsupported: use [envs.test.dependencies] serde_json = { loaf = "crates-io/serde_json", version = "1" }
```

```toml
[envs.test.dependencies]
serde_json = { loaf = "crates-io/serde_json", version = "1" }
```

`[rust.dependencies]` becomes `[dependencies]`:

```text
incan check: /path/to/app/loaf.toml: ["rust", "dependencies"]: unsupported: use [dependencies] serde = { loaf = "crates-io/serde", version = "1" }
```

### Environments move to `[envs.NAME]`

```toml
[tool.incan.envs.ci]
env-vars = { CI = "1" }
```

```text
incan check: /path/to/app/loaf.toml: ["tool", "incan", "envs"]: unsupported: [tool.incan.envs] is refused; declare each environment as [envs.NAME]
```

```toml
[envs.ci]
env-vars = { CI = "1" }
```

0.5's `default` environment is `dev` in 0.6. Run an environment's scripts with `oven env`, as the [commands](#change-the-commands) section shows.

### `[tool.incan]` keys 0.6 does not read are ignored

`[tool.incan.metadata]` and `[tool.incan.codegraph]` are read as before. Any other key is accepted with a warning:

```text
incan check: warning: /path/to/app/loaf.toml: [tool.incan] key `newer` is not read by this toolchain and is ignored
```

### There is no SDK selection

Standard packages are always available, so `[sdk]` and a feature's `requires-sdk-components` are refused. Delete them:

```text
incan check: /path/to/app/loaf.toml: ["sdk"]: unsupported: there is no SDK selection: standard packages are ambient, and a unit reaches every one it uses
```

```text
incan check: /path/to/app/loaf.toml: ["project", "features", "gpu", "requires-sdk-components"]: unsupported: there is no SDK selection: standard packages are ambient, and a unit reaches every one it uses
```

### C interop moves to `[interop.c]`

```text
incan check: /path/to/app/loaf.toml: ["oven", "interop"]: unsupported: [oven.interop] is refused; declare C interop under [interop.c]
```

### A vocabulary names its entry module

```toml
[vocab]
crate = "app_vocab"
```

```text
incan check: /path/to/app/loaf.toml: ["vocab", "crate"]: unsupported: [vocab] crate is refused; declare [vocab] entry
```

Replace `crate` with `entry`, as the refusal says. See [`[vocab]`](../reference/project_configuration.md#vocab) in the configuration reference.

### A script naming the library is ignored

A `[project.scripts]` entry that points at the conventional library, such as `library = "src/lib.incn"`, is accepted and ignored: the library is built as a library, never as an executable. Delete the line to silence the warning:

```text
incan check: warning: /path/to/app/loaf.toml:6: [project.scripts] library = "src/lib.incn" names the conventional library, which is built as a library, not as an executable; the entry is ignored
```

### `requires-incan` on a 0.6 dev toolchain

A dev toolchain satisfies `requires-incan` by its release version, so `0.6.0-dev.8` meets `>=0.5` but not `<0.6`. `check` reads the requirement without enforcing it; `run`, `build` and `test` refuse:

```text
incan run: run refused: active Incan toolchain 0.6.0-dev.8 does not satisfy requires-incan >=0.5,<0.6
```

Widen the requirement, for example to `requires-incan = ">=0.5"`.

### Workspaces

`[workspace]` keeps `members`, `default-members` and `exclude`, `[workspace.dependencies]`, `[workspace.envs.NAME]`, `[workspace.policy]` and `[workspace.sources]`, and members inherit with `NAME = { workspace = true }` as before. The Rust tables move:

```text
incan check: /path/to/app/loaf.toml: ["workspace", "rust-dependencies"]: unsupported: use [workspace.dependencies] serde = { loaf = "crates-io/serde", version = "1" }
```

```text
incan check: /path/to/app/loaf.toml: ["workspace", "rust-dev-dependencies"]: unsupported: use [workspace.dependencies] serde_json = { loaf = "crates-io/serde_json", version = "1" }, and serde_json = { workspace = true } in each member's [envs.test.dependencies]
```

An inheriting member takes its path and identity from the root, so a path of its own is refused:

```text
incan check: /path/to/app/loaf.toml: ["dependencies", "helper", "path"]: invalid: `helper` inherits from the workspace: `path` and its other identity fields belong to [workspace.dependencies]
```

A member reaches a root's environment fragment as `extends = ["workspace:NAME"]`. See [Workspaces](../../language/how-to/workspaces.md).

## Change the source

### Use graph lookups and operations to access graph members

Import `GraphNode` and `GraphEdge` from `std.graph` as before when you need standalone records. To read or modify a graph's indexed storage, switch from direct field access to graph methods.

| Previous access | Use in 0.6 |
| --- | --- |
| `DiGraph.next_node_id`, `DiGraph.nodes` | `active_node_ids()` |
| `DiGraph.next_edge_id`, `DiGraph.edges` | `active_edge_ids()` |
| `Dag.graph` | `Dag` methods, including `contains_edge()` and `active_node_ids()` |
| `MultiDiGraph.graph` | `MultiDiGraph` methods, including `active_edge_ids()` |
| `DiGraph.insert_edge()` | `add_edge()` or `MultiDiGraph.add_edge()` |
| `DiGraph.node_index()` | `contains_node()` and `node_payload()` |
| `DiGraph.edge_index()` | `active_edge_ids()` |

The compiler's migration diagnostics name these replacements when code tries to access private storage or a private method. See the [graph reference](../../language/reference/stdlib/graph.md) for the supported signatures.

### Methods are private unless marked `pub`

A method called from outside its type must be `pub`.

```incan
class Dog:
    pub name: str

    def fetch(self) -> str:
        return f"{self.name} fetches the ball!"


def main() -> None:
    dog = Dog(name="Buddy")
    print(dog.fetch())
```

```text
type error: Method 'fetch' on 'Dog' is private
  --> main.incn:4:5
    |
  4 |     def fetch(self) -> str:
    |     ----------------------- declaration of `fetch`
  --> main.incn:10:11
     |
  10 |     print(dog.fetch())
     |           ^^^^^^^^^^^
  = hint: Call this method from a method on the declaring type, or mark the method `pub`
```

```incan
    pub def fetch(self) -> str:
        return f"{self.name} fetches the ball!"
```

### A caller's constructor cannot set a private field

0.5 let a caller construct a class whose fields are not marked; 0.6 refuses each such field with `INCAN-T0135`. Mark the fields `pub`, or construct the value through a `pub` method of the type.

```incan
class Dog:
    name: str
    breed: str

    def describe(self) -> str:
        return f"{self.name} is a {self.breed}"


def main() -> None:
    dog = Dog(name="Buddy", breed="Golden Retriever")
    print(dog.describe())
```

```text
error[INCAN-T0135]: Private field 'name' cannot be set while constructing class 'Dog' here
  --> main.incn:10:15
     |
  10 |     dog = Dog(name="Buddy", breed="Golden Retriever")
     |               ^^^^ private constructor field named here
  = note: Only methods on the declaring class may name its private constructor fields
  = hint: Call a `pub` constructor method on 'Dog', or make fields intended for direct construction `pub`
```

The same error follows for `breed`, and the method needs `pub` as above:

```incan
class Dog:
    pub name: str
    pub breed: str

    pub def describe(self) -> str:
        return f"{self.name} is a {self.breed}"
```

### A `const` collection is frozen

A `const` is deeply immutable, so its collection annotation names the frozen type.

```incan
const NUMS: List[int] = [1, 2, 3]
```

```text
type error: const 'NUMS' is annotated 'List[int]', but a const is deeply immutable and is represented as 'FrozenList[Int]'
  --> main.incn:1:13
    |
  1 | const NUMS: List[int] = [1, 2, 3]
    |             ^^^^^^^^^
  = note: A frozen collection does not read where the mutable container is expected, so the written annotation could not be honored at any use site
  = hint: Annotate the const as 'FrozenList[Int]', or omit the annotation to infer it
```

```incan
const NUMS: FrozenList[int] = [1, 2, 3]
```

`Dict` and `Set` annotations become `FrozenDict` and `FrozenSet` the same way.

### Use `loaf.` for source-root imports

Incan now refuses `crate.` and `crate::` as import roots. Replace `from crate.config import setting` with `from loaf.config import setting`, or `import crate::config` with `import loaf.config`. Both replacements resolve from your project's [source root](../../language/reference/imports_and_modules.md#module-paths).

### A Rust crate import names its version

A Rust crate import in a standalone file names the crate's version when the installed standard packages supply no default. A project can supply its version and features through the dependency in `loaf.toml`.

```incan
from rust::semver import Version
```

```text
incan run: unknown Rust crate `semver`: no version specified; add @ "VERSION" to its import
```

```incan
from rust::semver @ "1.0.27" import Version
```

To request features in the import itself, add a `with` clause:

```incan
from rust::toml_edit @ "0.25" with ["parse", "serde"] import DocumentMut
```

### `TestEnv` comes from `rust::incan_std_testing`

0.5 documented the `env` fixture's type under `rust::incan_stdlib::testing`. That path is removed, and `incan check`, `incan test` and `incan build` all refuse it with `INCAN-T0150`:

```incan
from rust::incan_stdlib::testing import TestEnv
```

```text
type error: `rust::incan_stdlib::testing` has been removed; import from `rust::incan_std_testing` instead
```

```incan
from rust::incan_std_testing import TestEnv
```

### A `rusttype` conversion method cannot be named `parse`

A conversion method named `parse` on a `rusttype` over `String` is refused:

```incan
from rust::std::string import String as RustString

type Email = rusttype RustString:
  def parse(raw: str) -> Email:
    ...

  interop:
    from str via Email.parse
```

```text
type error: Rust method `rust::std::string::String::parse` has no admitted callable signature
  --> main.incn:8:5
    |
  8 |     from str via Email.parse
    |     ^^^^^^^^^^^^^^^^^^^^^^^^
```

Give the conversion another name, for example `from`, and call it by that name:

```incan
type Email = rusttype RustString:
  def from(raw: str) -> Email:
    ...

  interop:
    from str via Email.from
```

### Integer arithmetic takes one integer type

Integer arithmetic over two different integer types is refused. Indexing `bytes` yields a `u8`, so a byte combined with an `int` needs a conversion:

```incan
def padding_set(payload: bytes, padding_bits: int) -> bool:
    padding_mask = (1 << padding_bits) - 1
    return payload[len(payload) - 1] & padding_mask != 0
```

```text
type error: Mixed-width integer arithmetic: 'u8 & Int' has operands of two integer types
  --> main.incn:3:12
    |
  3 |     return payload[len(payload) - 1] & padding_mask != 0
    |            ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
  = note: Integer arithmetic takes two operands of one integer type and yields that type
  = hint: Convert one operand to the other operand's type first, with 'resize()' where the conversion is lossless or 'try_resize()' where the value may not fit
```

Convert the byte with `int(...)`. In this position `resize()` has no target type to resize to:

```incan
    return int(payload[len(payload) - 1]) & padding_mask != 0
```

## Change the commands

Project commands that 0.6 runs through Oven take the `oven` name, and the release profile is named:

| 0.5 | 0.6 | What 0.6 prints for the 0.5 spelling |
| --- | --- | --- |
| `incan lock` | `oven lock` | ``incan: unknown command `lock`: run `oven lock` `` |
| `incan env list` | `oven env list` | ``incan: `incan env` is an Oven command: run `oven env` `` |
| `incan build src/main.incn --release` | `incan build src/main.incn --profile release` | ``incan build: unknown option `--release`: select the release profile with `--profile release` `` |

`incan run`, `check` and `build` without a path select the Loaf at or above the current directory. `incan test` without a path tests the current directory. See the [CLI reference](../reference/cli_reference.md).

## Migrate workspace and tooling settings

The `oven workspace inspect` report replaces the 0.5.1 semantic member graphs with the workspace's current dependency and lock summary. Move the C interop schema from `[oven.interop].schema` to `[interop.c].schema`. The interop stage command reads the artifact selection from `oven.lock`. A build prepares the C dependencies that interop bake prepared in 0.5.1.
