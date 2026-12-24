!!! info "Derives vs dunders vs traits (pick the mechanism)"
    - **`@derive(...)`**: ask the compiler to generate a **default/structural** implementation for a built-in behavior (usually field-based).
    - **Dunder methods** (e.g. `__eq__`, `__lt__`, `__str__`): provide a **custom implementation** of that behavior. If you define the dunder, do **not** also `@derive` the corresponding trait: the pair is refused. Hashing has no dunder: `__hash__` is an ordinary method, a set or dict hashes through `@derive(Hash)`, and beside that derive `__hash__` is refused, as is an `__eq__` or `__ne__` that compares two values of the type (`(self, other: Self) -> bool`).
    - **Custom traits** (`trait ...` + `with TraitName`): define **domain capabilities**. Implement required methods (and override defaults) by writing normal methods.
    - **`Debug` is special**: `{:?}` is always compiler-generated; `__repr__` is not user-overridable (use `__str__` + `{}` for custom output).
