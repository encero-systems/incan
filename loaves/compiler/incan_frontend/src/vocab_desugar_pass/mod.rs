//! Expand imported vocabulary through admitted, bounded native workers before ordinary typechecking.
//! Worker requests and replies use the published `std.vocab` syntax schema, never compiler-private AST serialization.

mod checked_c;
mod errors;
mod fragments;
mod helper_imports;
mod rewrite;
mod runtime;
mod surface;

pub use errors::VocabDesugarPassError;
pub use rewrite::{desugar_program_vocab_blocks_with_runtime, retain_unexpanded_vocab_blocks};
pub use runtime::NativeDesugarerRuntime;
