//! Emit the object through the pinned compiler itself, in this process.
//!
//! On Windows the compiler library exports none of LLVM's C entry points, so nothing outside it can call them. The
//! compiler can assemble the same text as the only item of an empty crate, and embeds the bitcode for LTO by itself.

use std::path::{Path, PathBuf};

use rustc_driver::Callbacks;
use rustc_interface::interface::Config;
use rustc_session::config::{Input, OutFileName, OutputType, OutputTypes};

/// The quotes around the assembly, which no assembly line contains.
const OPEN: &str = "r########\"";
const CLOSE: &str = "\"########";

/// One crate given as text, the two files the compiler writes for it, and the folder for its intermediate files.
struct Assembled {
    source: String,
    folder: PathBuf,
    outputs: OutputTypes,
}

impl Callbacks for Assembled {
    /// Compile the text in place of the named file, which does not exist. The compiler names its intermediate object
    /// after the crate alone and writes it to the current folder unless told otherwise, where two compilations at a
    /// time would take each other's.
    fn config(&mut self, config: &mut Config) {
        config.opts.unstable_features = rustc_feature::UnstableFeatures::Allow;
        config.opts.output_types = std::mem::replace(&mut self.outputs, OutputTypes::new(&[]));
        config.output_dir = Some(std::mem::take(&mut self.folder));
        config.input = Input::Str {
            name: rustc_span::FileName::Custom("incan_caller_locations".into()),
            input: std::mem::take(&mut self.source),
        };
    }
}

/// Keep the same assembly in a native object and in the bitcode Rustc may use in place of it during LTO.
///
/// The compiler names the bitcode's section and knows the data layout of `triple`, so both are left to it.
pub(in crate::adapter) fn write(
    filename: &Path,
    triple: &str,
    _layout: &str,
    _bitcode_section: &str,
    assembly: String,
) -> Result<(), String> {
    if assembly.contains(CLOSE) {
        return Err("the caller-location assembly contains its own closing quote".into());
    }
    let failed = |error: std::io::Error| format!("{}: {error}", filename.display());
    // Only a crate that becomes a library carries bitcode in its object. The library itself is thrown away.
    let folder = tempfile::tempdir_in(filename.parent().unwrap_or(Path::new("."))).map_err(failed)?;
    let library = OutFileName::Real(folder.path().join("locations.rlib"));
    let mut crate_text = Assembled {
        source: format!(
            "#![feature(no_core, rustc_attrs)]\n#![no_core]\n#![allow(internal_features)]\n\
             #[rustc_builtin_macro]\nmacro_rules! global_asm {{ () => {{}} }}\n\
             global_asm!({OPEN}{assembly}{CLOSE}, options(att_syntax, raw));\n"
        ),
        outputs: OutputTypes::new(&[
            (OutputType::Exe, Some(library)),
            (OutputType::Object, Some(OutFileName::Real(filename.to_owned()))),
        ]),
        folder: folder.path().to_owned(),
    };
    let arguments: Vec<String> = [
        "incan-rustc-driver",
        "--crate-name=incan_caller_locations",
        "--crate-type=rlib",
        "--target",
        triple,
        "-Ccodegen-units=1",
        "-Cembed-bitcode=yes",
        "incan_caller_locations.rs",
    ]
    .map(str::to_owned)
    .into();
    // A compilation keeps its state with its thread, and this thread is in the middle of one.
    let assembled = std::thread::spawn(move || {
        rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&arguments, &mut crate_text)).is_ok()
    })
    .join();
    if !matches!(assembled, Ok(true)) || !filename.is_file() {
        return Err("the pinned compiler refused the caller-location object".into());
    }
    folder.close().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::write;

    /// The object holds the section, its symbol and bitcode, says nothing of where it was made, and bad text fails.
    #[test]
    fn the_compiler_assembles_a_location_object() -> Result<(), Box<dyn std::error::Error>> {
        const ASSEMBLY: &str = ".section .incnloc,\"dw\"\n.p2align 3\n.globl incan_cells\nincan_cells:\n\
                                .quad Lcells_file\n.long Lcells_end-incan_cells\nLcells_file:\n.byte 34,0\nLcells_end:\n";
        let folders = [tempfile::tempdir()?, tempfile::tempdir()?];
        let mut objects = Vec::new();
        for folder in &folders {
            let object = folder.path().join("locations.o");
            write(&object, "x86_64-pc-windows-msvc", "", "", ASSEMBLY.into())?;
            objects.push(std::fs::read(&object)?);
            assert_eq!(std::fs::read_dir(folder.path())?.count(), 1);
        }
        assert!(objects[0] == objects[1], "the object depends on its folder");
        for name in [&b".incnloc"[..], b".llvmbc", b"incan_cells"] {
            assert!(objects[0].windows(name.len()).any(|bytes| bytes == name));
        }
        let refused = folders[0].path().join("refused.o");
        assert!(
            write(
                &refused,
                "x86_64-pc-windows-msvc",
                "",
                "",
                ".no_such_directive\n".into()
            )
            .is_err()
        );
        Ok(())
    }

    /// Objects written at the same time each hold their own cells, never those of another one.
    #[test]
    fn objects_written_together_keep_their_own_cells() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        std::thread::scope(|scope| {
            let writers: Vec<_> = (0..4)
                .map(|writer| {
                    let folder = folder.path();
                    scope.spawn(move || -> Result<(), String> {
                        for round in 0..6 {
                            let marker = format!("cells of writer {writer}");
                            let object = folder.join(format!("{writer}-{round}.o"));
                            let assembly = format!(".section .incnloc,\"dw\"\n.ascii \"{marker}\"\n");
                            write(&object, "x86_64-pc-windows-msvc", "", "", assembly)?;
                            let bytes = std::fs::read(&object).map_err(|error| error.to_string())?;
                            if !bytes.windows(marker.len()).any(|part| part == marker.as_bytes()) {
                                return Err(format!("object {round} of writer {writer} holds other cells"));
                            }
                        }
                        Ok(())
                    })
                })
                .collect();
            for writer in writers {
                writer.join().map_err(|_| "a writer panicked")??;
            }
            Ok(())
        })
    }
}
