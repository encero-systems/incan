//! Scoped DSL surfaces that the language's own standard packages provide.
//!
//! A scoped DSL surface is keyed by the dependency that provides it and the descriptor naming it within that
//! dependency. A library's surfaces carry the keys its descriptors declare. The surfaces here are spelled once, so the
//! parser, the vocabulary bridge and the semantics pack that lowers them agree on one key.

/// The dependency and descriptor keys of one scoped DSL surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopedDslSurfaceId {
    /// The dependency that provides the surface, as `std.async`.
    pub dependency_key: &'static str,
    /// The descriptor naming the surface within its dependency, as `race_for`.
    pub descriptor_key: &'static str,
}

/// `race for value:` with `await expression => body` arms, provided by `std.async`.
pub const STD_ASYNC_RACE_FOR: ScopedDslSurfaceId = ScopedDslSurfaceId {
    dependency_key: "std.async",
    descriptor_key: "race_for",
};
