//! Emit the caller-location section as native data with an opaque assembly definition during LTO.

use std::fmt::Write as _;

#[cfg(unix)]
mod llvm;
#[cfg(windows)]
mod pinned_compiler;

#[cfg(unix)]
pub(super) use llvm::write;
#[cfg(windows)]
pub(super) use pinned_compiler::write;

/// Quote arbitrary source and bitcode bytes as data, independent of assembler string escaping.
pub(super) fn append_bytes(output: &mut String, bytes: &[u8]) -> std::fmt::Result {
    for group in bytes.chunks(32) {
        output.push_str(".byte ");
        let mut values = group.iter();
        if let Some(first) = values.next() {
            write!(output, "{first}")?;
        }
        for byte in values {
            write!(output, ",{byte}")?;
        }
        output.push('\n');
    }
    Ok(())
}
