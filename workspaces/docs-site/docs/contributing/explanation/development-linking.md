# Native linkage during development

Debug `incan run` and `incan test` reuse shared native libraries for the installed runtime and reached Loaves. Oven requests this policy for those commands; the compiler derives each shared library from the exact existing native artifacts and retains it in the bakery's shared native store, so every home that uses the bakery loads the same libraries. An edit compiles the program's own code while reusing the shared dependencies. The first use of a new native input identity also prepares its shared library.

Checking still runs for every edited unit. The shared libraries retain the original native declaration and type identities, so reuse does not substitute for checking the current source or verifying native signatures. Each executable records the dynamic libraries it needs. Oven validates those libraries before reusing the executable; a missing or changed library requires preparation again.

On macOS and Linux, a debug program whose checked Rust crate closure declares a global allocator uses that allocator from its shared Rust standard library and native runtime. The final link retains the executable's allocator entry points. The pinned macOS dylib is relinked from the Rust archives and selects those entry points from the main executable once. Linux uses the stock shared Rust standard library, whose ELF relocations resolve to the executable's exported entry points. Programs with the default allocator keep the shared libraries and use the pinned system allocator.

On Windows, a future Rust standard DLL could resolve allocator entry points from the executable using `GetProcAddress` after the linker explicitly retains and exports them. This route remains unimplemented.

These development executables depend on the bakery that linked them and the pinned Rust toolchain. Use `incan build` for an output you intend to copy or deploy. Build outputs and all release executables retain ordinary archive linkage for their Rust and Loaf dependencies; platform system libraries follow the existing target policy.
