//! Keep the Rust caller locations of checked Incan library code replaceable after native code generation.

use rustc_abi::Size;
use rustc_ast as ast;
use rustc_codegen_ssa::{CompiledModule, CompiledModules, ModuleKind};
use rustc_hir::LangItem;
use rustc_hir::def_id::DefId;
use rustc_interface::DEFAULT_QUERY_PROVIDERS;
use rustc_middle::mir::ConstValue;
use rustc_middle::mir::interpret::{Pointer, Scalar};
use rustc_middle::ty::{TyCtxt, TypingEnv};
use rustc_session::Session;
use rustc_span::{BytePos, DUMMY_SP, Pos, RemapPathScopeComponents, SourceFile, Span, Symbol, sym};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::Mutex;
use thin_vec::{ThinVec, thin_vec};

const CELL_SECTION: &str = "incan_loc";
/// The same section in a COFF object, whose section names hold at most 8 characters.
const COFF_CELL_SECTION: &str = "incnloc";
const WITNESS: &str = "INCLOC01";
const HEADER_BYTES: u64 = 16;
const CELL_BYTES: u64 = 24;
const FILE_OFFSET_BYTES: u64 = 4;
const MAX_PADDING_BYTES: u64 = 7;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

static ACTIVE: Mutex<Option<Locations>> = Mutex::new(None);

/// The projected path and 1-based position the compiler selected for one actual `core::panic::Location`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    file: Symbol,
    line: u32,
    column: u32,
}

/// A codegen invocation's selected caller cells and their one native symbol.
struct Locations {
    symbol: Symbol,
    foreign: Option<DefId>,
    slots: BTreeMap<Site, usize>,
    sites: Vec<Site>,
    /// Where each Incan source a caller location named starts in the session's source map, found once among its files.
    /// The file itself cannot wait here: rustc's source files may not move between threads, as the state's lock
    /// requires.
    sources: HashMap<Symbol, Option<BytePos>>,
}

/// Own the codegen query's invocation state through publication or refusal.
pub(super) struct Scope;

impl Scope {
    /// A serialized native session starts with no locations, including a retry after a refused session.
    pub(super) fn begin() -> Self {
        Self
    }
}

impl Drop for Scope {
    /// No later compiler request may select this session's foreign allocation or source coordinates.
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            *active = None;
        }
    }
}

/// Select precisely the 64-bit executable formats for which Oven binds the native witness section.
pub(super) fn supported(session: &Session) -> bool {
    session.opts.incremental.is_none()
        && session.target.pointer_width == 64
        && CellFormat::of(&session.target).is_some()
        && session.target.data_layout.starts_with('e')
}

/// The object format whose section the caller cells are written into, by the target the compiler describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellFormat {
    MachO,
    Elf,
    Coff,
}

impl CellFormat {
    /// macOS, Linux and Windows with the MSVC linker; other targets do not publish the section.
    fn of(target: &rustc_target::spec::Target) -> Option<Self> {
        if target.is_like_msvc {
            return Some(Self::Coff);
        }
        match target.os {
            rustc_target::spec::Os::MacOs => Some(Self::MachO),
            rustc_target::spec::Os::Linux => Some(Self::Elf),
            _ => None,
        }
    }

    /// The directive that opens the cell section, the prefix the format gives a C symbol, and the section the
    /// bitcode goes into. A COFF section name holds at most 8 characters, so Windows names it `.incnloc`; it takes no
    /// symbol prefix on 64-bit targets, and the compiler that writes a Windows object places its bitcode itself, so
    /// it has no bitcode section here.
    fn section(self) -> (String, &'static str, &'static str) {
        match self {
            Self::MachO => (
                format!(".section __DATA,__{CELL_SECTION},regular"),
                "_",
                "\n.section __LLVM,__bitcode,regular,debug\n",
            ),
            Self::Elf => (
                format!(".section .{CELL_SECTION},\"aw\",@progbits"),
                "",
                "\n.section .llvmbc,\"e\",@progbits\n",
            ),
            Self::Coff => (format!(".section .{COFF_CELL_SECTION},\"dw\""), "", ""),
        }
    }
}

/// Add an opaque foreign allocation before name resolution. LLVM sees its address, never its initial contents.
pub(super) fn declare(session: &Session, krate: &mut ast::Crate) {
    let mut digest = Sha256::new();
    for input in session.opts.crate_name.iter().chain(session.opts.cg.metadata.iter()) {
        digest.update(input.len().to_le_bytes());
        digest.update(input.as_bytes());
    }
    let name = format!("__incan_caller_cells_{}", hex::encode(&digest.finalize()[..16]));
    let symbol = Symbol::intern(&name);
    let span = krate.spans.inner_span;
    krate.items.push(foreign_static(&name, span));
    let mut active = ACTIVE
        .lock()
        .unwrap_or_else(|_| session.dcx().fatal("cannot bind caller-location state"));
    if active.is_some() {
        session.dcx().fatal("caller-location allocation was declared twice");
    }
    *active = Some(Locations {
        symbol,
        foreign: None,
        slots: BTreeMap::new(),
        sites: Vec::new(),
        sources: HashMap::new(),
    });
}

/// Declare a bounded byte extent for the private symbol. The native object owns its layout and contents.
fn foreign_static(name: &str, span: Span) -> Box<ast::Item> {
    let length = crate::ast_build::expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Integer,
            Symbol::intern(&MAX_BYTES.to_string()),
            None,
        )),
        span,
    );
    let bytes = ast::TyKind::Array(
        crate::declarations::ty(&crate::plan::PlanType::U8, span),
        ast::AnonConst {
            id: ast::DUMMY_NODE_ID,
            value: length,
            mgca_disambiguation: ast::MgcaDisambiguation::Direct,
        },
    );
    let data = ast::Item {
        attrs: ThinVec::new(),
        id: ast::DUMMY_NODE_ID,
        span,
        vis: ast::Visibility {
            kind: ast::VisibilityKind::Inherited,
            span,
            tokens: None,
        },
        kind: ast::ForeignItemKind::Static(Box::new(ast::StaticItem {
            ident: crate::ast_build::ident(name, span),
            ty: Box::new(ast::Ty {
                id: ast::DUMMY_NODE_ID,
                kind: bytes,
                span,
                tokens: None,
            }),
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Mut,
            expr: None,
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        tokens: None,
    };
    let mut module = crate::declarations::item(
        ast::ItemKind::ForeignMod(ast::ForeignMod {
            extern_span: span,
            safety: ast::Safety::Unsafe(span),
            abi: Some(ast::StrLit {
                symbol: sym::C,
                suffix: None,
                symbol_unescaped: sym::C,
                style: ast::StrStyle::Cooked,
                span,
            }),
            items: thin_vec![Box::new(data)],
        }),
        span,
    );
    module.vis.kind = ast::VisibilityKind::Inherited;
    module
}

/// Select an allocation only for a file the checker registered as a projected Incan library source. rustc gives the
/// column as the display width of the text before it (a wide character counts two); a caller location is shown to a
/// person, so the column of an Incan source counts characters, in a cell and in rustc's own location alike.
pub(super) fn caller_location(tcx: TyCtxt<'_>, file: Symbol, line: u32, column: u32) -> ConstValue {
    let projected = crate::spans::caller_artifact_path(file);
    let mut active = ACTIVE
        .lock()
        .unwrap_or_else(|_| tcx.dcx().fatal("cannot select caller-location state"));
    let column = character_column(
        tcx,
        file,
        line,
        column,
        active.as_mut().map(|locations| &mut locations.sources),
    );
    let (Some(projected), Some(locations)) = (projected, active.as_mut()) else {
        return (DEFAULT_QUERY_PROVIDERS.hooks.const_caller_location)(tcx, file, line, column);
    };
    let (line, column) = native_coordinate(tcx, file, line, column);
    let foreign = *locations
        .foreign
        .get_or_insert_with(|| resolve_foreign(tcx, locations.symbol));
    let site = Site {
        file: projected,
        line,
        column,
    };
    let slot = *locations.slots.entry(site).or_insert_with(|| {
        let slot = locations.sites.len();
        locations.sites.push(site);
        slot
    });
    let offset = HEADER_BYTES + (slot as u64) * CELL_BYTES;
    if offset + CELL_BYTES > MAX_BYTES {
        tcx.dcx().fatal("selected native caller location exceeds its extent");
    }
    let allocation = tcx.reserve_and_set_static_alloc(foreign);
    ConstValue::Scalar(Scalar::from_pointer(
        Pointer::new(allocation.into(), Size::from_bytes(offset)),
        &tcx,
    ))
}

/// The one-based character column of the Incan source position rustc reports as display column `column` of `line`.
/// A Rust source, and a file rustc holds no text for, keeps rustc's column. Of the characters at that display column
/// the last one is the position: a combining mark shares its display column with the character after it, and no
/// location starts at a combining mark.
fn character_column(
    tcx: TyCtxt<'_>,
    file: Symbol,
    line: u32,
    column: u32,
    sources: Option<&mut HashMap<Symbol, Option<BytePos>>>,
) -> u32 {
    if !file.as_str().ends_with(".incn") || line == 0 || column == 0 {
        return column;
    }
    let find = || {
        tcx.sess
            .source_map()
            .files()
            .iter()
            .find(|source| source.name.display(RemapPathScopeComponents::MACRO).to_string_lossy() == file.as_str())
            .map(|source| source.start_pos)
    };
    let found = match sources {
        Some(sources) => *sources.entry(file).or_insert_with(find),
        None => find(),
    };
    let Some(start) = found else {
        return column;
    };
    let source = tcx.sess.source_map().lookup_source_file(start);
    if source.src.is_none() {
        return column;
    }
    character_at_display(&source, line, column).unwrap_or_else(|| {
        tcx.dcx().fatal(format!(
            "native caller location {file}:{line}:{column} names no character of its line"
        ))
    })
}

/// The one-based character column of one-based display column `column` on one-based `line` of `source`, as rustc
/// counts display columns, or `None` when no character of the line starts there.
fn character_at_display(source: &SourceFile, line: u32, column: u32) -> Option<u32> {
    let text = source.src.as_deref()?;
    let lines = source.lines();
    let index = usize::try_from(line.checked_sub(1)?).ok()?;
    let start = lines.get(index)?.to_usize();
    let end = lines.get(index + 1).map_or(text.len(), |end| end.to_usize());
    let target = usize::try_from(column.checked_sub(1)?).ok()?;
    let mut found = None;
    for (offset, _) in text
        .get(start..end)?
        .char_indices()
        .chain(std::iter::once((end - start, ' ')))
    {
        let position = source.start_pos + BytePos(u32::try_from(start + offset).ok()?);
        let (_, character, display) = source.lookup_file_pos_with_col_display(position);
        if display > target {
            break;
        }
        if display == target {
            found = Some(character.to_usize());
        }
    }
    u32::try_from(found? + 1).ok()
}

/// Represent the EOF span of an empty projected file by the one-based origin used by its authored map.
fn native_coordinate(tcx: TyCtxt<'_>, file: Symbol, line: u32, column: u32) -> (u32, u32) {
    if line > 0 && column > 0 {
        return (line, column);
    }
    if (line, column) == (0, 1)
        && tcx.sess.source_map().files().iter().any(|source| {
            source.is_empty() && source.name.display(RemapPathScopeComponents::MACRO).to_string_lossy() == file.as_str()
        })
    {
        return (1, 1);
    }
    tcx.dcx()
        .fatal(format!("invalid native caller coordinate for {file}:{line}:{column}"))
}

/// Resolve the compiler-owned declaration and require the layout the native data format represents.
fn resolve_foreign(tcx: TyCtxt<'_>, symbol: Symbol) -> DefId {
    let location = tcx.require_lang_item(LangItem::PanicLocation, DUMMY_SP);
    let ty = tcx.erase_and_anonymize_regions(tcx.type_of(location).instantiate_identity().skip_normalization());
    let layout = tcx
        .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
        .unwrap_or_else(|error| {
            tcx.dcx()
                .fatal(format!("cannot lay out Rust's caller location: {error:?}"))
        });
    if layout.size.bytes() != CELL_BYTES
        || layout.fields.count() != 4
        || [
            layout.fields.offset(0).bytes(),
            layout.fields.offset(1).bytes(),
            layout.fields.offset(2).bytes(),
            layout.fields.offset(3).bytes(),
        ] != [0, 16, 20, 24]
    {
        tcx.dcx().fatal(format!(
            "Rust caller location layout: type={ty:?} size={} count={} offsets={:?}",
            layout.size.bytes(),
            layout.fields.count(),
            (0..layout.fields.count())
                .map(|slot| layout.fields.offset(slot).bytes())
                .collect::<Vec<_>>()
        ));
    }
    tcx.hir_crate_items(())
        .foreign_items()
        .map(|item| item.owner_id.to_def_id())
        .find(|&def| tcx.item_name(def) == symbol)
        .unwrap_or_else(|| {
            tcx.dcx()
                .fatal("the compiler-owned caller-location allocation was not resolved")
        })
}

/// Write the one retained native object while the ordinary codegen and archive output still belong to rustc.
pub(super) fn append_object(session: &Session, compiled: &mut CompiledModules) -> Result<(), String> {
    let locations = ACTIVE.lock().map_err(|_| "lost caller-location producer state")?.take();
    let Some(locations) = locations.filter(|locations| !locations.sites.is_empty()) else {
        return Ok(());
    };
    let native = compiled
        .modules
        .iter()
        .find_map(|module| module.object.as_ref())
        .ok_or("native caller locations have no object output")?;
    let path = native.with_extension("incan-caller-locations.o");
    let (assembly, bitcode_section) = locations.assembly(session)?;
    super::location_object::write(
        &path,
        &session.target.llvm_target,
        &session.target.data_layout,
        bitcode_section,
        assembly,
    )?;
    compiled.modules.push(CompiledModule {
        name: locations.symbol.to_string(),
        kind: ModuleKind::Regular,
        object: Some(path),
        global_asm_object: None,
        dwarf_object: None,
        bytecode: None,
        assembly: None,
        llvm_ir: None,
        links_from_incr_cache: Vec::new(),
    });
    Ok(())
}

impl Locations {
    /// The assembly of this invocation's cells for the session's target ([`cell_assembly`]).
    fn assembly(&self, session: &Session) -> Result<(String, &'static str), String> {
        let format = CellFormat::of(&session.target).ok_or("caller locations are not published for this target")?;
        let deployment = (format == CellFormat::MachO).then(|| {
            let min = session.apple_deployment_target();
            format!("{}, {}, {}", min.major, min.minor, min.patch)
        });
        let sites: Vec<_> = self
            .sites
            .iter()
            .map(|site| (site.file.as_str(), site.line, site.column))
            .collect();
        cell_assembly(format, deployment, self.symbol.as_str(), &sites)
    }
}

/// The assembly that publishes caller cells in `format` under `symbol`, and the bitcode section to follow it: the live
/// cells (`file`, `line`, `column` in `sites`) first and a bounded file selection for every cell after them, each file
/// stored once. A Mach-O object also names its `deployment` target (`major, minor, patch`). Needs no compiler session.
fn cell_assembly(
    format: CellFormat,
    deployment: Option<String>,
    symbol: &str,
    sites: &[(&str, u32, u32)],
) -> Result<(String, &'static str), String> {
    let mut size = witness_base_bytes(sites.len())?;
    let mut output = String::new();
    if let Some(deployment) = deployment.filter(|_| format == CellFormat::MachO) {
        writeln!(output, ".build_version macos, {deployment}").map_err(fmt_error)?;
    }
    let (section, prefix, bitcode) = format.section();
    writeln!(output, "{section}").map_err(fmt_error)?;
    let base = format!("{prefix}{symbol}");
    let labels = format!("L{symbol}");
    writeln!(output, ".p2align 3\n.globl {base}\n{base}:\n.ascii \"{WITNESS}\"").map_err(fmt_error)?;
    writeln!(output, ".long {labels}_end-{base}\n.long {}", sites.len()).map_err(fmt_error)?;
    let mut files = BTreeMap::new();
    let mut order = Vec::new();
    for &(file_name, line, column) in sites {
        let file = match files.entry(file_name) {
            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                size = add_witness_filename(size, file_name.len())?;
                let slot = order.len();
                order.push(file_name);
                *entry.insert(slot)
            }
        };
        writeln!(
            output,
            ".quad {labels}_file_{file}\n.quad {}\n.long {line}\n.long {column}",
            file_name.len()
        )
        .map_err(fmt_error)?;
    }
    for &(file_name, _, _) in sites {
        let file = files[file_name];
        writeln!(output, ".long {labels}_file_{file}-{base}").map_err(fmt_error)?;
    }
    for (index, file) in order.into_iter().enumerate() {
        writeln!(output, "{labels}_file_{index}:").map_err(fmt_error)?;
        super::location_object::append_bytes(&mut output, file.as_bytes()).map_err(fmt_error)?;
        output.push_str(".byte 0\n");
    }
    writeln!(output, ".p2align 3\n{labels}_end:").map_err(fmt_error)?;
    Ok((output, bitcode))
}

/// Reserve the header, fixed per-site fields, and worst-case terminal alignment before rendering any cells.
fn witness_base_bytes(sites: usize) -> Result<u64, String> {
    u64::try_from(sites)
        .ok()
        .and_then(|sites| sites.checked_mul(CELL_BYTES + FILE_OFFSET_BYTES))
        .and_then(|cells| cells.checked_add(HEADER_BYTES + MAX_PADDING_BYTES))
        .filter(|&bytes| bytes <= MAX_BYTES)
        .ok_or_else(|| "native caller-location table exceeds its byte limit".into())
}

/// Charge one distinct terminated filename without overflowing the reserved caller-location extent.
fn add_witness_filename(bytes: u64, name_bytes: usize) -> Result<u64, String> {
    u64::try_from(name_bytes)
        .ok()
        .and_then(|name| name.checked_add(1))
        .and_then(|length| bytes.checked_add(length))
        .filter(|&bytes| bytes <= MAX_BYTES)
        .ok_or_else(|| "native caller-location filenames exceed their byte limit".into())
}

/// Convert the assembler writer's formatting diagnostic at the compiler boundary.
fn fmt_error(error: std::fmt::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::{CellFormat, MAX_BYTES, add_witness_filename, witness_base_bytes};
    use rustc_target::spec::{Target, TargetTuple};

    /// Each published target gets its own section line; Windows gets an 8-character COFF name, no symbol prefix and
    /// no bitcode section, and the existing Mach-O and ELF lines stay as they were.
    #[test]
    fn caller_cells_take_the_section_of_their_object_format() {
        let format = |triple| CellFormat::of(&Target::expect_builtin(&TargetTuple::from_tuple(triple)));
        assert_eq!(format("x86_64-pc-windows-msvc"), Some(CellFormat::Coff));
        assert_eq!(format("aarch64-pc-windows-msvc"), Some(CellFormat::Coff));
        assert_eq!(format("aarch64-apple-darwin"), Some(CellFormat::MachO));
        assert_eq!(format("x86_64-unknown-linux-gnu"), Some(CellFormat::Elf));
        assert_eq!(format("x86_64-unknown-freebsd"), None);
        let (section, prefix, bitcode) = CellFormat::Coff.section();
        assert_eq!(
            (section.as_str(), prefix, bitcode),
            (".section .incnloc,\"dw\"", "", "")
        );
        assert!(".incnloc".len() <= 8);
        let (section, prefix, bitcode) = CellFormat::Elf.section();
        assert_eq!(section, ".section .incan_loc,\"aw\",@progbits");
        assert_eq!((prefix, bitcode), ("", "\n.section .llvmbc,\"e\",@progbits\n"));
        let (section, prefix, bitcode) = CellFormat::MachO.section();
        assert_eq!(section, ".section __DATA,__incan_loc,regular");
        assert_eq!((prefix, bitcode), ("_", "\n.section __LLVM,__bitcode,regular,debug\n"));
    }

    /// The whole assembly of one small table, in every object format: the header, three cells of which two share a
    /// file, their file offsets, each file once, and the end label. The Windows reader is tested against this text.
    #[test]
    fn a_small_cell_table_is_assembled_exactly() -> Result<(), String> {
        let sites = [("a.incn", 3, 5), ("b.incn", 7, 1), ("a.incn", 9, 2)];
        let body = |base: &str| {
            format!(
                ".p2align 3\n.globl {base}\n{base}:\n.ascii \"INCLOC01\"\n.long Lcells_end-{base}\n.long 3\n\
                 .quad Lcells_file_0\n.quad 6\n.long 3\n.long 5\n\
                 .quad Lcells_file_1\n.quad 6\n.long 7\n.long 1\n\
                 .quad Lcells_file_0\n.quad 6\n.long 9\n.long 2\n\
                 .long Lcells_file_0-{base}\n.long Lcells_file_1-{base}\n.long Lcells_file_0-{base}\n\
                 Lcells_file_0:\n.byte 97,46,105,110,99,110\n.byte 0\n\
                 Lcells_file_1:\n.byte 98,46,105,110,99,110\n.byte 0\n\
                 .p2align 3\nLcells_end:\n"
            )
        };
        let (coff, bitcode) = super::cell_assembly(CellFormat::Coff, None, "cells", &sites)?;
        assert_eq!(coff, format!(".section .incnloc,\"dw\"\n{}", body("cells")));
        assert_eq!(bitcode, "");
        let (elf, _) = super::cell_assembly(CellFormat::Elf, None, "cells", &sites)?;
        assert_eq!(elf, format!(".section .incan_loc,\"aw\",@progbits\n{}", body("cells")));
        let (macho, _) = super::cell_assembly(CellFormat::MachO, Some("11, 0, 0".into()), "cells", &sites)?;
        assert_eq!(
            macho,
            format!(
                ".build_version macos, 11, 0, 0\n.section __DATA,__incan_loc,regular\n{}",
                body("_cells")
            )
        );
        Ok(())
    }

    /// rustc counts a wide character two display columns and a combining mark none; a caller location's column
    /// names the character that starts there.
    #[test]
    fn a_display_column_names_its_character() {
        use rustc_span::FileName;
        use rustc_span::source_map::{FilePathMapping, SourceMap};

        rustc_span::create_default_session_globals_then(|| {
            let map = SourceMap::new(FilePathMapping::empty());
            let text = "\u{FEFF}x = 1\r\ny = f(\"é日😀e\u{301}\", v[i])\r\n".to_owned();
            let file = map.new_source_file(FileName::Custom("main.incn".into()), text);
            // Characters: y=1, f=5, é=8, 日=9, 😀=10, e=11, mark=12, `"`=13, v=16, i=18.
            // Display columns: 日 and 😀 count two each and the mark none, so `"` shares column 14 with the mark.
            for (display, character) in [
                (1, 1),
                (5, 5),
                (8, 8),
                (9, 9),
                (11, 10),
                (13, 11),
                (14, 13),
                (17, 16),
                (19, 18),
            ] {
                assert_eq!(
                    super::character_at_display(&file, 2, display),
                    Some(character),
                    "{display}"
                );
            }
            assert_eq!(super::character_at_display(&file, 1, 1), Some(1));
            assert_eq!(super::character_at_display(&file, 2, 10), None);
            assert_eq!(super::character_at_display(&file, 4, 1), None);
        });
    }

    /// The table and one shared name may fill the extent, and neither component may overflow it.
    #[test]
    fn caller_location_witness_bounds_tables_and_file_names() -> Result<(), String> {
        let cells = witness_base_bytes(2)?;
        assert_eq!(add_witness_filename(cells, 4)?, cells + 5);
        assert_eq!(add_witness_filename(MAX_BYTES - 1, 0)?, MAX_BYTES);
        assert!(add_witness_filename(MAX_BYTES, 0).is_err());
        assert!(add_witness_filename(cells, usize::MAX).is_err());
        assert!(witness_base_bytes(usize::MAX).is_err());
        Ok(())
    }
}
