# Ownership declarations

Most Incan code never names an ownership mode. Parameters are duckborrowed, `mut` decides whether a callee may write through its parameter, and the compiler infers whether a local aliases a place or owns a value. Explicit ownership declarations exist for the boundaries where that inference is not enough: a public API that hands out a view of its own storage, a function that must take ownership of its argument, or a method that returns exclusive access for a fluent chain. The [annotation reference](../reference/explicit_ownership.md) states the rules; this page explains the model behind them.

## Mode and type are separate

A `Page` can be owned, borrowed read-only or borrowed exclusively; the mode does not change the type. `Borrowed[Page]` is not a wrapper object around a page. The body of `def title_length(page: Borrowed[Page]) -> int` uses `page.title` exactly as it would with an ordinary parameter, and no wrapper is allocated at the call. The mode only states which access the caller grants and the body may use.

A Rust `&T` is the same contract as `Borrowed[T]`, and `&mut T` the same as exclusive borrowed access. Native signatures therefore need no translation layer: their access and lifetime relationships are read as the ownership contracts they already are.

## An explicit mode is an obligation

Inference may choose how to satisfy an explicit mode, but it may not weaken it. A body that only reads an `Owned[T]` parameter still takes ownership, because the signature promised the caller that the value is transferred. A shared input cannot become writable by adding `mut`, and an exclusive input stays exclusive even if the body never writes it.

When an obligation cannot be met, the program is refused at its source. The compiler never repairs a conflict by copying a value, copying a whole container, acquiring a lease or switching to a runtime ownership check. An author who wants an independent value writes the clone; an author who wants a retained reader uses an API that owns what keeps the reader valid. Keeping those operations visible keeps their cost and retention visible too.

Rest parameters collect a call's arguments into a fresh owned list or dictionary. Their element annotation states which values the pack holds; it does not grant borrowed or exclusive access to each caller argument. Use `*values: T` or `**values: T` for these packs. A `mut` rest binding changes only that fresh pack. A callable that needs to borrow an existing collection instead takes a named parameter such as `values: Borrowed[list[T]]`, so the source and duration of that loan remain explicit.

## Views and retained readers

A returned view is access to existing storage. `def edit_address(mut self) -> Reference[Address] from self.address` gives the caller the customer's own address, so the caller's edits reach the customer and the customer's address stays borrowed while the view is used. The `from` clause is the published relationship: a caller knows which input, and which field of it, the result depends on without reading the implementation, and the implementation must prove that it returns from that place.

A view borrows its place, so an input that requires ownership needs an explicit copy such as `.clone()` of the view. A view is only valid while its source is. Some consumers need something else: a cursor that outlives the local binding of the snapshot it reads, or a batch whose buffers stay valid after the reader advances. Those are owned values that hold whatever keeps them valid, such as a lease or retained buffers, and acquiring that retention is an explicit library operation. The language keeps the two contracts distinct; it does not turn an escaping view into a retained one behind the author's back.

## Dependencies follow the value

A borrow does not disappear when its value is wrapped. A view inside a `Result`, an `Option`, a tuple or a closure keeps its source borrowed until the last use of whatever carries it, through branches, loops, matches and `?`. Exclusivity is decided by that last dependent use on each path, not by the end of a block, so a source becomes usable again as soon as nothing that depends on it can still run.

Failure is not rollback. When `?` propagates an error, the changes made before the failure remain. An error that carries no borrow releases the source, so the caller can repair it and retry through the original owner; an error that carries a view keeps that view's source borrowed until the error's last use.

## Library boundaries

A Loaf's published metadata carries each callable's modes and result sources by parameter identity, so a consumer checks its calls without the provider's bodies and a renamed parameter does not change what a result depends on. Providers that carry ownership contracts use library manifest format 7, which older compilers refuse rather than silently reading a contract without its source relationships; providers without explicit contracts keep format 6. Compiled providers record the executable representation they were built with, and a provider built for a different representation is rebuilt with matching compiler assets rather than reinterpreted.

## Local aliases and snapshots

`let title = page.title` gives the field a shorter name for reading. While a later use still needs `title`, replacing `page.title` would invalidate the borrow. `mut title = page.title` gives the field a shorter name for editing, so assigning to `title` updates the field.

When code needs to compare a field with its old value after an update, clone it before the update:

```incan
let before = page.title.clone()
page.title = "Revised"
println(before)
```

The explicit clone owns the snapshot. See the [local binding rules](../reference/explicit_ownership.md#local-bindings-from-a-place).

## Reading static collections in a loop

A static owns one live value behind its storage lock. An eager loop that only reads that value can keep the read guard for the loop and lend its elements, avoiding a copy of the collection or a read-only element. The compiler checks the complete body and the source functions it calls. A write, suspension, an escaping reference, or an effect it cannot establish keeps the existing snapshot behavior. Such a loop takes the read guard of every static its body reads when it starts, in the one order every guard on a static is taken in, so its body takes no further lock and two threads never wait on each other's guards. Owning an element still copies that requested element when its type requires it.

The guard is released when the loop finishes, breaks, returns, propagates an error, or unwinds. Nested readers on the same thread share the active guard; readers on other threads take their own shared guards. This storage access does not change an explicit ownership obligation or allow a returned view to escape its source.

A static also stays locked while other code runs on it: a method called on the static, or a Callable passed to a call that changes part of a static in place, such as a Rust function given `ROWS[0]`. If that code, or a function it calls whose body the compiler sees, names the same static again, the program is refused at compile time, because that use would wait for its own lock. In a method, use `self`; otherwise take the value into a local first. A Callable passed to such a call also may not read a static whose lock comes earlier in the order. When the code that runs cannot be seen, such as a Callable stored in a field, the program runs, and a use of the locked static from the same thread stops with an error that names the static instead of waiting forever.

A generator expression over a static collection, or an iterator adapter chain written directly on that static, can retain the same read loan. The compiler must prove the reader's complete lifetime stays inside one function, including its deferred work and the functions it calls. It lends the collection and read-only items where they are stored. Exhaustion, a consuming terminal, or dropping the reader releases its source guard.

A write while the reader is live, an escaping reader, or an effect the compiler cannot establish is refused. So is a use of another static whose storage takes a lock while the reader is live, as [static generator sources](generators.md#reading-a-static-source) explains. This includes returning or storing the reader elsewhere, sending it to another task, and retaining it in an escaping Callable. The diagnostic names the static and reader and points to the write or escape. Use an explicit snapshot when the reader needs an independent source:

```incan
values = (row for row in ROWS.clone())
```

The snapshot owns its copied collection. See [static generator sources](generators.md#reading-a-static-source) for the lifetime rule and [generator source dependencies](../reference/generators.md#generator-expressions) for the general reader rules.

A list iterator returned from a borrowed parameter needs a result source, such as `def gen(xs: Borrowed[list[int]]) -> Iterator[int] from xs`. The caller then keeps its list borrowed while the iterator can still read it. When a result cannot retain that loan, collect the values before returning them, or accept an `Owned[list[T]]` input so the iterator can take the list's storage.
