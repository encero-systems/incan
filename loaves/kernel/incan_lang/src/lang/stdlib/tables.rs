//! The standard trait method modules and the standard library namespace table.

use super::{
    DeriveId, STDLIB_BUILTINS, STDLIB_INTEROP, STDLIB_JSON, STDLIB_ROOT, StdlibNamespace, StdlibTraitMethodModule,
    StdlibTraitMethodOwner, TraitId, facets,
};

pub(super) const STDLIB_DERIVES_COPYING_SEGMENTS: &[&str] = &[STDLIB_ROOT, "derives", "copying"];

pub(super) const STDLIB_DERIVES_STRING_SEGMENTS: &[&str] = &[STDLIB_ROOT, "derives", "string"];

pub(super) const STDLIB_DERIVES_COMPARISON_SEGMENTS: &[&str] = &[STDLIB_ROOT, "derives", "comparison"];

/// Builtin stdlib trait-method fallback registry.
///
/// This intentionally covers only the derive-tree source-defined traits that previously needed fallback from empty
/// symbol-table stubs. Other stdlib trait families, such as `std.traits.convert`, do not get implicit fallback unless
/// they are added here deliberately.
pub const STDLIB_TRAIT_METHOD_MODULES: &[StdlibTraitMethodModule] = &[
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Clone),
        module_segments: STDLIB_DERIVES_COPYING_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Derive(DeriveId::Copy),
        module_segments: STDLIB_DERIVES_COPYING_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Default),
        module_segments: STDLIB_DERIVES_COPYING_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Debug),
        module_segments: STDLIB_DERIVES_STRING_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Display),
        module_segments: STDLIB_DERIVES_STRING_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Eq),
        module_segments: STDLIB_DERIVES_COMPARISON_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::PartialEq),
        module_segments: STDLIB_DERIVES_COMPARISON_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Ord),
        module_segments: STDLIB_DERIVES_COMPARISON_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::PartialOrd),
        module_segments: STDLIB_DERIVES_COMPARISON_SEGMENTS,
    },
    StdlibTraitMethodModule {
        owner: StdlibTraitMethodOwner::Trait(TraitId::Hash),
        module_segments: STDLIB_DERIVES_COMPARISON_SEGMENTS,
    },
];

/// Registry of top-level stdlib namespaces.
///
/// Submodule stub paths are derived by convention, so this list stays compact even as the stdlib grows. Adding a new
/// submodule (e.g. `std.async.broadcast`) requires adding the `.incn` file and appending the name to the parent
/// namespace's `submodules` array. Package ownership is declared here once and projected by `standard_packages`;
/// manifests declare dependency intent, not authority to publish reserved namespaces.
pub const STDLIB_NAMESPACES: &[StdlibNamespace] = &[
    StdlibNamespace {
        name: "web",
        package: Some("std/web"),
        facet: Some(facets::WEB),
        submodules: &["app", "routing", "request", "response", "macros", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "http",
        package: Some("std/web"),
        facet: Some(facets::WEB),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: super::STDLIB_DATA,
        package: Some(super::STDLIB_DATA_LOAF),
        facet: Some(facets::DATA),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: super::STDLIB_DB,
        package: Some("std/db"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "testing",
        package: Some("std/testing"),
        facet: Some(facets::TESTING),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "logging",
        package: Some("std/observability"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "registry",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "telemetry",
        package: Some("std/observability"),
        facet: None,
        submodules: &["core"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "environ",
        package: Some("std/system"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "process",
        package: Some("std/system"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "async",
        package: Some("std/async"),
        facet: Some(facets::ASYNC),
        submodules: &["time", "task", "channel", "race", "sync", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: STDLIB_INTEROP,
        package: Some(super::STDLIB_INTEROP_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "serde",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: Some(facets::DATA),
        submodules: &["json"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: STDLIB_JSON,
        package: Some(super::STDLIB_DATA_LOAF),
        facet: Some(facets::DATA),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "mcp",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: Some(facets::DATA),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "toml",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: super::STDLIB_DIAGNOSTICS,
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "reflection",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "result",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "derives",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &["string", "comparison", "copying", "collection"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "traits",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &["convert", "ops", "error", "indexing", "callable", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "math",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "fs",
        package: Some("std/system"),
        facet: None,
        submodules: &["path", "file", "locking", "metadata", "glob", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "datetime",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &[
            "runtime",
            "civil",
            "civil.intervals",
            "civil.naive",
            "civil.offset",
            "error",
            "prelude",
        ],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: super::STDLIB_RUNTIME,
        package: Some(super::HOST_AUTHORITY_PACKAGE),
        facet: None,
        submodules: &[
            "prelude",
            super::CAPABILITIES_MODULE,
            "providers",
            "host",
            "host.clock",
            "host.env",
            "host.fs",
            "host.http",
            "host.model",
            "host.process",
            "host.tool",
        ],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "graph",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "uuid",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "regex",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &["_core", "_replacement", "types", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "collections",
        package: Some(super::STDLIB_DATA_LOAF),
        // The source-level ordinal map implementation calls the xxh3 key helpers in
        // `incan_std_data::collections::__private`, so every generated program that imports `std.collections` links
        // the data facet; without it, a direct-rustc Oven unit would compile a source closure whose helpers no
        // crate supplies.
        facet: Some(facets::DATA),
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "io",
        package: Some("std/system"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "encoding",
        package: Some("std/codecs"),
        facet: None,
        submodules: &[
            "_shared", "prelude", "hex", "base32", "base64", "base85", "base58", "bech32",
        ],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "checksum",
        package: Some("std/codecs"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "hash",
        package: Some(super::STDLIB_DATA_LOAF),
        facet: None,
        submodules: &["_core", "_hmac", "_streaming", "prelude"],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "compression",
        package: Some("std/compression"),
        facet: None,
        submodules: &[
            "_core",
            "_auto",
            "gzip",
            "zlib",
            "deflate",
            "zstd",
            "bz2",
            "lzma",
            "snappy",
            "snappy.raw",
        ],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "tempfile",
        package: Some("std/system"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "rust",
        package: None,
        facet: None,
        submodules: &[],
        // Capability bounds (Send, Sync, Static, Fn, FnMut, FnOnce) are native Rust traits already in scope in all
        // generated code. They have no .incn stub and no native module.
        typechecker_only: true,
    },
    StdlibNamespace {
        name: STDLIB_BUILTINS,
        package: None,
        facet: None,
        submodules: &[],
        // `std.builtins.<name>(...)` is an explicit call escape to the compiler's builtin-function registry. Builtin
        // types deliberately stay at the root surface and there is no source stub or native module.
        typechecker_only: true,
    },
    StdlibNamespace {
        name: "features",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "prelude",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "this",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "vocab",
        package: Some("std/vocab"),
        facet: None,
        submodules: &[],
        typechecker_only: false,
    },
    StdlibNamespace {
        name: "primitives",
        package: Some(super::STDLIB_PRIMITIVES_LOAF),
        facet: None,
        submodules: &[
            "async",
            "async.channel",
            "async.sync",
            "async.task",
            "async.time",
            "vocab",
        ],
        typechecker_only: false,
    },
];
