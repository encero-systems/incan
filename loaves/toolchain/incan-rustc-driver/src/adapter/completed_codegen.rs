//! Retire the native query inputs at backend join and pass regular codegen results to the development link.

use super::development_allocator;
use super::stable_link::{CompletedObject, CompletedObjects, PreviousObject};
use internal_models_bindings::FileStatus;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_codegen_ssa::{CompiledModules, CrateInfo, ModuleKind, NativeLib, TargetConfig};
use rustc_interface::interface::Config;
use rustc_metadata::EncodedMetadata;
use rustc_metadata::creader::MetadataLoaderDyn;
use rustc_middle::dep_graph::{WorkProductId, WorkProductMap};
use rustc_middle::ty::TyCtxt;
use rustc_middle::util::Providers;
use rustc_session::config::{CrateType, OutputFilenames, PrintRequest};
use rustc_session::{EarlyDiagCtxt, Session};
use rustc_span::Symbol;
use std::any::Any;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Mutex;

/// Keep the selected backend, release the plan before the LLVM wait, and preserve any private link handoff.
pub(super) fn install(
    config: &mut Config,
    handoff: Option<(File, BTreeMap<String, PreviousObject>)>,
    development: bool,
    retire_inputs: bool,
) {
    let selected = config.make_codegen_backend.take();
    config.make_codegen_backend = Some(Box::new(move |session| {
        let backend = match selected {
            Some(make_backend) => make_backend(session),
            None => rustc_interface::util::get_codegen_backend(
                &EarlyDiagCtxt::new(session.opts.error_format),
                &session.opts.sysroot,
                session.opts.unstable_opts.codegen_backend.as_deref(),
                &session.target,
            ),
        };
        Box::new(NativeCodegen {
            backend,
            development,
            retire_inputs,
            allocator: Mutex::new(Vec::new()),
            handoff: Mutex::new(handoff.map(|(file, previous)| PendingLink {
                file,
                entries: Vec::new(),
                previous,
            })),
        })
    }));
}

/// Delegate codegen and link to the selected backend after managing the native invocation's ownership boundaries.
struct NativeCodegen {
    backend: Box<dyn CodegenBackend>,
    development: bool,
    retire_inputs: bool,
    allocator: Mutex<Vec<NativeLib>>,
    handoff: Mutex<Option<PendingLink>>,
}

struct PendingLink {
    file: File,
    entries: Vec<CompletedObject>,
    previous: BTreeMap<String, PreviousObject>,
}

impl CodegenBackend for NativeCodegen {
    fn name(&self) -> &'static str {
        self.backend.name()
    }

    fn init(&self, session: &Session) {
        self.backend.init(session);
    }

    fn print(&self, request: &PrintRequest, out: &mut String, session: &Session) {
        self.backend.print(request, out, session);
    }

    fn target_config(&self, session: &Session) -> TargetConfig {
        self.backend.target_config(session)
    }

    fn supported_crate_types(&self, session: &Session) -> Vec<CrateType> {
        self.backend.supported_crate_types(session)
    }

    fn print_passes(&self) {
        self.backend.print_passes();
    }

    fn print_version(&self) {
        self.backend.print_version();
    }

    fn replaced_intrinsics(&self) -> Vec<Symbol> {
        self.backend.replaced_intrinsics()
    }

    fn fallback_intrinsics(&self) -> Vec<Symbol> {
        self.backend.fallback_intrinsics()
    }

    fn thin_lto_supported(&self) -> bool {
        self.backend.thin_lto_supported()
    }

    fn has_zstd(&self) -> bool {
        self.backend.has_zstd()
    }

    fn has_mnemonic(&self, session: &Session, mnemonic: &str) -> bool {
        self.backend.has_mnemonic(session, mnemonic)
    }

    fn metadata_loader(&self) -> Box<MetadataLoaderDyn> {
        self.backend.metadata_loader()
    }

    fn provide(&self, providers: &mut Providers) {
        self.backend.provide(providers);
    }

    fn target_cpu(&self, session: &Session) -> String {
        self.backend.target_cpu(session)
    }

    /// Resolve allocator retention in the same rustc session that checks the loaded crate closure.
    fn codegen_crate<'tcx>(&self, tcx: TyCtxt<'tcx>) -> Box<dyn Any> {
        if self.development {
            let mut allocator = self
                .allocator
                .lock()
                .unwrap_or_else(|_| tcx.dcx().fatal("lost development allocator link state"));
            *allocator = development_allocator::link_arguments(tcx);
            drop(allocator);
        }
        let ongoing = self.backend.codegen_crate(tcx);
        // Every codegen unit has now been compiled or taken from the previous session, so the opt-in query report
        // sees the colors this compile settled.
        if let Err(error) = super::query_report::write(tcx) {
            tcx.dcx().fatal(error);
        }
        ongoing
    }

    /// rustc has finished every query before invoking this step. Remaining work reads the backend's own modules.
    fn join_codegen(
        &self,
        ongoing: Box<dyn Any>,
        session: &Session,
        outputs: &OutputFilenames,
        crate_info: &CrateInfo,
    ) -> (CompiledModules, WorkProductMap) {
        if self.retire_inputs {
            if let Err(error) = super::rustc_queries::retire_active_plan() {
                session.dcx().fatal(error.to_string());
            }
            crate::native_crates::release_extern_crates();
            if let Err(error) = crate::spans::release_captured_sources() {
                session.dcx().fatal(error);
            }
            incan_platform_clock::release_free_heap();
            tracing::trace!(target: "incan::invocation", "native plan heap retired");
        }
        let (mut modules, products) = self.backend.join_codegen(ongoing, session, outputs, crate_info);
        if let Err(error) = super::native_caller_locations::append_object(session, &mut modules) {
            session.dcx().fatal(error);
        }
        if let Ok(mut output) = self.handoff.lock()
            && let Some(pending) = output.as_mut()
        {
            pending.entries = completed_objects(&modules, &products);
        }
        (modules, products)
    }

    fn print_pass_timings(&self) {
        self.backend.print_pass_timings();
    }

    fn print_statistics(&self) {
        self.backend.print_statistics();
    }

    fn print_statistics_json(&self) -> String {
        self.backend.print_statistics_json()
    }

    /// Supply the checked allocator arguments after handing off any retained regular objects.
    fn link(
        &self,
        session: &Session,
        mut modules: CompiledModules,
        mut crate_info: CrateInfo,
        metadata: EncodedMetadata,
        outputs: &OutputFilenames,
    ) {
        if let Ok(mut output) = self.handoff.lock()
            && let Some(pending) = output.take()
            && let Some(finalized) = session.incr_comp_session_dir_opt()
        {
            let completed = CompletedObjects {
                finalized: finalized.to_path_buf(),
                entries: pending.entries,
                previous: pending.previous,
            };
            let mut writer = BufWriter::new(pending.file);
            // The ordinary linker treats an incomplete optional handoff as an ordinary cache miss.
            if let Ok(bytes) = completed.encode()
                && writer.write_all(&bytes).is_ok()
            {
                let _ = writer.flush();
            }
        }
        if self.development {
            let mut allocator = self
                .allocator
                .lock()
                .unwrap_or_else(|_| session.dcx().fatal("lost development allocator link state"));
            crate_info.used_libraries.append(&mut allocator);
            drop(allocator);
        }
        let _archive = stage_incremental_archive(session, &mut modules, &crate_info, outputs).unwrap_or_else(|error| {
            session
                .dcx()
                .fatal(format!("cannot stage native archive objects: {error}"))
        });
        self.backend.link(session, modules, crate_info, metadata, outputs);
    }
}

/// Keep rustc's unique codegen paths out of the archive and its object-name index. Every member is moved or
/// linked within the codegen directory's filesystem, and rustc still owns the archive and metadata writer.
fn stage_incremental_archive(
    session: &Session,
    modules: &mut CompiledModules,
    crate_info: &CrateInfo,
    outputs: &OutputFilenames,
) -> std::io::Result<Option<tempfile::TempDir>> {
    use rustc_session::config::{DebugInfo, OutputType};
    use rustc_target::spec::SplitDebuginfo;

    if session.opts.incremental.is_none()
        || crate_info.crate_types != [CrateType::Rlib]
        || !outputs.outputs.should_link()
    {
        return Ok(None);
    }
    let Some(parent) = modules
        .modules
        .iter()
        .flat_map(|module| [&module.object, &module.global_asm_object])
        .find_map(|object| object.as_deref().and_then(Path::parent))
    else {
        return Ok(None);
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let directory = tempfile::Builder::new().prefix(".incan-archive-").tempdir_in(parent)?;
    let output_name = outputs.with_extension("rlib");
    let stem = output_name.file_stem().and_then(|stem| stem.to_str()).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "native archive output has no file stem",
        )
    })?;
    let archive_paths = OutputFilenames::new(
        directory.path().into(),
        crate_info.local_crate_name.to_string(),
        stem.to_owned(),
        None,
        None,
        None,
        None,
        String::new(),
        outputs.outputs.clone(),
    );
    let keep_objects = session.opts.cg.save_temps
        || outputs.outputs.contains_key(&OutputType::Object)
        || (session.opts.debuginfo != DebugInfo::None && session.split_debuginfo() == SplitDebuginfo::Unpacked);
    for module in &mut modules.modules {
        for (object, extension) in [
            (&mut module.object, OutputType::Object.extension()),
            (&mut module.global_asm_object, "asm.o"),
        ] {
            let Some(object) = object else { continue };
            let archive_path = archive_paths.temp_path_ext_for_cgu(extension, &module.name);
            if keep_objects {
                std::fs::hard_link(&*object, &archive_path)?;
            } else {
                crate::adapter::rename_staged(&*object, &archive_path)?;
            }
            *object = archive_path;
        }
    }
    Ok(Some(directory))
}

/// Resolve each cache transfer through the backend's saved regular "o" slot, never through an assembly or dwo path.
fn completed_objects(modules: &CompiledModules, products: &WorkProductMap) -> Vec<CompletedObject> {
    modules
        .modules
        .iter()
        .filter_map(|module| {
            if module.kind != ModuleKind::Regular {
                return None;
            }
            let path = module.object.as_ref()?;
            let saved = products
                .get(&WorkProductId::from_cgu_name(&module.name))
                .and_then(|product| product.saved_files.get("o"));
            let loaded = saved.and_then(|slot| {
                module
                    .links_from_incr_cache
                    .iter()
                    .find(|source| source.file_name().is_some_and(|name| name == slot.as_str()))
            });
            let observed = FileStatus::of_path(path, false).ok()?;
            if !observed.regular {
                return None;
            }
            Some(CompletedObject {
                group: module.name.clone(),
                source: path.clone(),
                source_identity: super::stable_link::file_identity(&observed),
                cached_source: loaded.cloned(),
                same_cache_file: loaded.is_some_and(|slot| {
                    FileStatus::of_path(slot, false)
                        .is_ok_and(|identity| identity.regular && identity.same_file(&observed))
                }),
                saved_name: saved.cloned()?,
                device: observed.volume.cast_unsigned(),
                inode: observed.file_id.cast_unsigned(),
                inode_high: observed.file_id_high.cast_unsigned(),
                created: observed.created,
                length: observed.size.cast_unsigned(),
                modified: (observed.modified_seconds, observed.modified_nanos),
            })
        })
        .collect()
}
