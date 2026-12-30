//! Transfer admission metadata without opening positioned pages or copying their live cache.

use super::{AdmittedProduct, PlanAdmissions, PlanModuleSelection, SettledMembers, SettledModule};
use incan_mir_plan_native::{
    AdmittedFunction, AdmittedModule, AdmittedPlacement, EventPosition, EventReference, PlanModuleSelectionRecord,
    PlanSelectedModule, PlanSelectionScope, WholeModuleAdmission,
};
use internal_models::{
    NativeAdmittedFunction, NativeAdmittedPlacement, NativeAdmittedProduct, NativeModuleSelection,
    NativePlanAdmissions, NativeSelectedModule, NativeSelectionScope, NativeSettledModule, NativeWholeAdmission,
};
use internal_models_bindings::MappedView;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

thread_local! {
    static CODEC: OnceCell<Result<internal_models::NativeBodiesRowCodec, String>> = const { OnceCell::new() };
}

/// One owned module or one unopened module row retained by the immutable native request (#4619).
pub(crate) enum AdmissionModule {
    Owned(SettledModule),
    Stored {
        view: MappedView,
        offset: i64,
        size: i64,
        owner: String,
        count: usize,
        selected: OnceLock<Result<SettledModule, String>>,
    },
}

impl AdmissionModule {
    /// Count directory authority without opening any function references or placement positions.
    pub(crate) fn count(&self) -> usize {
        match self {
            Self::Owned(module) => module.members.note.functions.len(),
            Self::Stored { count, .. } => *count,
        }
    }

    /// Restore a selected module once; its function placements are decoded together, never other modules'.
    pub(crate) fn get(&self) -> Result<&SettledModule, String> {
        match self {
            Self::Owned(module) => Ok(module),
            Self::Stored {
                view,
                offset,
                size,
                owner,
                count,
                selected,
            } => selected
                .get_or_init(|| {
                    let value = PlanAdmissions::with_receipt_codec(|codec| {
                        incan_semantics_core::incan_call!(internal_models::read_native_bodies_module(
                            codec, view, *offset, *size,
                        ))
                    })?;
                    if value.owner != *owner || value.functions.len() != *count {
                        return Err(
                            "native module admission differs from its directory; rebuild the native request".into(),
                        );
                    }
                    restore_module(value)
                })
                .as_ref()
                .map_err(Clone::clone),
        }
    }

    /// Report whether a reopened module has been selected, for the existing receipt ownership regression.
    #[cfg(test)]
    pub(crate) fn selected(&self) -> bool {
        match self {
            Self::Owned(_) => true,
            Self::Stored { selected, .. } => selected.get().is_some(),
        }
    }
}

impl PlanAdmissions {
    /// Reuse one thread's exact dictionary for both frame and module admission row selection.
    pub(crate) fn with_receipt_codec<T>(
        run: impl FnOnce(&internal_models::NativeBodiesRowCodec) -> Result<T, String>,
    ) -> Result<T, String> {
        CODEC.with(|slot| {
            let codec =
                slot.get_or_init(|| incan_semantics_core::incan_call!(internal_models::prepare_native_bodies_codec()));
            match codec {
                Ok(codec) => run(codec),
                Err(reason) => Err(reason.clone()),
            }
        })
    }

    /// Attach unopened admission rows to compact directory authority without reconstructing module payloads.
    pub(crate) fn restore_stored_receipt(
        value: NativePlanAdmissions,
        view: MappedView,
        ranges: Vec<(i64, i64)>,
    ) -> Result<Self, String> {
        if !value.modules.is_empty() || value.directory.len() != ranges.len() {
            return Err("native module admission directory differs from its rows; rebuild the native request".into());
        }
        let mut modules = BTreeMap::new();
        for ((owner, count), (offset, size)) in value.directory.into_iter().zip(ranges) {
            let count = usize::try_from(count).map_err(|why| why.to_string())?;
            if modules
                .insert(
                    owner.clone(),
                    AdmissionModule::Stored {
                        view: view.clone(),
                        offset,
                        size,
                        owner,
                        count,
                        selected: OnceLock::new(),
                    },
                )
                .is_some()
            {
                return Err("native module admission contains a duplicate owner; rebuild the native request".into());
            }
        }
        Ok(Self {
            selection: value.selection.map(restore_selection).transpose()?,
            modules,
            frames: OnceLock::new(),
        })
    }

    /// Capture established selection and admission facts; the shared staged-file cache is intentionally not read.
    pub(crate) fn capture_receipt(&self) -> Result<NativePlanAdmissions, String> {
        // The staged-file cache is rebuilt lazily in the receiving request, never serialized or inspected here.
        let Self {
            selection,
            modules,
            frames: _,
        } = self;
        Ok(NativePlanAdmissions {
            selection: selection.as_ref().map(capture_selection),
            directory: Vec::new(),
            modules: modules
                .iter()
                .map(|(owner, value)| {
                    let SettledModule { members, compact } = value.get()?;
                    let SettledMembers { note, products } = members.as_ref();
                    let AdmittedModule {
                        module,
                        complete,
                        inspected,
                        functions,
                    } = note;
                    Ok(NativeSettledModule {
                        owner: owner.clone(),
                        module: module.clone(),
                        complete: *complete,
                        inspected: *inspected,
                        functions: functions.iter().map(capture_function).collect(),
                        products: products
                            .iter()
                            .map(|product| {
                                let AdmittedProduct { key, digest, helpers } = product;
                                NativeAdmittedProduct {
                                    key: key.clone(),
                                    digest: digest.clone(),
                                    helpers: helpers.clone(),
                                }
                            })
                            .collect(),
                        compact: compact.as_ref().map(|compact| {
                            let WholeModuleAdmission {
                                module,
                                output,
                                digest,
                                count,
                                selection,
                            } = compact;
                            NativeWholeAdmission {
                                module: module.clone(),
                                output: output.clone(),
                                digest: digest.clone(),
                                count: *count,
                                selection: selection.clone(),
                            }
                        }),
                    })
                })
                .collect::<Result<_, String>>()?,
        })
    }

    /// Restore the exact admission decisions with a fresh lazy cache; reject duplicate module owners and mismatched
    /// rows.
    pub(crate) fn restore_receipt(value: NativePlanAdmissions) -> Result<Self, String> {
        if !value.directory.is_empty() {
            return Err("owned native admissions unexpectedly contain a stored directory".into());
        }
        let mut modules = BTreeMap::new();
        for value in value.modules {
            let owner = value.owner.clone();
            let module = restore_module(value)?;
            if modules.insert(owner, AdmissionModule::Owned(module)).is_some() {
                return Err("native module admission contains a duplicate owner; rebuild the native request".into());
            }
        }
        Ok(Self {
            selection: value.selection.map(restore_selection).transpose()?,
            modules,
            frames: OnceLock::new(),
        })
    }
}

/// Validate and move one selected module's authority without opening executable or page payloads.
fn restore_module(value: NativeSettledModule) -> Result<SettledModule, String> {
    if value.owner != value.module || value.functions.len() != value.products.len() {
        return Err("native module admission has mismatched owner or products; rebuild the native request".into());
    }
    let members = SettledMembers {
        note: AdmittedModule {
            module: value.module,
            complete: value.complete,
            inspected: value.inspected,
            functions: value.functions.into_iter().map(restore_function).collect(),
        },
        products: value
            .products
            .into_iter()
            .map(|product| AdmittedProduct {
                key: product.key,
                digest: product.digest,
                helpers: product.helpers,
            })
            .collect(),
    };
    let compact = value.compact.map(|compact| WholeModuleAdmission {
        module: compact.module,
        output: compact.output,
        digest: compact.digest,
        count: compact.count,
        selection: compact.selection,
    });
    Ok(SettledModule {
        members: Arc::new(members),
        compact,
    })
}

/// Capture only the independent selection descriptor's checked metadata, never its page payloads.
fn capture_selection(value: &PlanModuleSelection) -> NativeModuleSelection {
    let PlanModuleSelection {
        digest,
        record: PlanModuleSelectionRecord { scope, modules },
    } = value;
    let PlanSelectionScope {
        store_root,
        placement,
        manifest,
        generation,
        view,
        index,
        origin,
        profile,
    } = scope;
    NativeModuleSelection {
        digest: digest.to_vec(),
        scope: NativeSelectionScope {
            store_root: store_root.clone(),
            placement: placement.clone(),
            manifest: manifest.clone(),
            generation: *generation,
            view: view.clone(),
            index: index.clone(),
            origin: origin.clone(),
            profile: profile.clone(),
        },
        modules: modules
            .iter()
            .map(|value| {
                let PlanSelectedModule {
                    module,
                    output,
                    digest,
                    count,
                    positioned,
                    rank,
                    certificate,
                } = value;
                NativeSelectedModule {
                    module: module.clone(),
                    output: output.clone(),
                    digest: digest.clone(),
                    count: *count,
                    positioned: *positioned,
                    rank: *rank,
                    certificate: certificate.clone(),
                }
            })
            .collect(),
    }
}

/// Preserve canonical module order and fixed selection digest before an admitted worker may reopen selected pages.
fn restore_selection(value: NativeModuleSelection) -> Result<PlanModuleSelection, String> {
    if value.modules.windows(2).any(|pair| pair[0].module >= pair[1].module) {
        return Err("native module selection has unordered or duplicate modules; rebuild the native request".into());
    }
    let scope = value.scope;
    Ok(PlanModuleSelection {
        digest: value
            .digest
            .try_into()
            .map_err(|_| "native module selection digest must have 32 bytes; rebuild the native request")?,
        record: PlanModuleSelectionRecord {
            scope: PlanSelectionScope {
                store_root: scope.store_root,
                placement: scope.placement,
                manifest: scope.manifest,
                generation: scope.generation,
                view: scope.view,
                index: scope.index,
                origin: scope.origin,
                profile: scope.profile,
            },
            modules: value
                .modules
                .into_iter()
                .map(|value| PlanSelectedModule {
                    module: value.module,
                    output: value.output,
                    digest: value.digest,
                    count: value.count,
                    positioned: value.positioned,
                    rank: value.rank,
                    certificate: value.certificate,
                })
                .collect(),
        },
    })
}

/// Copy the compact authenticated function metadata while its shared admission note remains live.
fn capture_function(value: &AdmittedFunction) -> NativeAdmittedFunction {
    let AdmittedFunction {
        function,
        identity,
        references,
        placement,
    } = value;
    NativeAdmittedFunction {
        function: function.clone(),
        identity: identity.clone(),
        references: references
            .iter()
            .map(|value| {
                let EventReference { kind, index, name } = value;
                (kind.clone(), *index, name.clone())
            })
            .collect(),
        placement: placement.as_ref().map(|value| {
            let AdmittedPlacement { key, positions } = value;
            NativeAdmittedPlacement {
                key: key.clone(),
                positions: positions
                    .iter()
                    .map(|value| {
                        let EventPosition { line, column } = value;
                        (*line, *column)
                    })
                    .collect(),
            }
        }),
    }
}

/// Move admitted field values back to the existing owner without reselecting any function body.
fn restore_function(value: NativeAdmittedFunction) -> AdmittedFunction {
    AdmittedFunction {
        function: value.function,
        identity: value.identity,
        references: value
            .references
            .into_iter()
            .map(|(kind, index, name)| EventReference { kind, index, name })
            .collect(),
        placement: value.placement.map(|value| AdmittedPlacement {
            key: value.key,
            positions: value
                .positions
                .into_iter()
                .map(|(line, column)| EventPosition { line, column })
                .collect(),
        }),
    }
}
