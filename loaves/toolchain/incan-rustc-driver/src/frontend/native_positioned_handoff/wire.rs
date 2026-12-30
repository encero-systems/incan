//! Adapt concrete settled native inputs to the Incan-owned positioned packet; the schema owns its encoding.

use internal_models_bindings::{complete_view, take_mapped_bytes};
use std::borrow::Borrow;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use incan_driver::loaf_publication::StagedLoafPublication;
use incan_driver::unit::{ToolchainAccess, UnitKind};
use incan_semantics_core::authority::{CapabilityGrantDeclaration, ScopeValueKind};
use incan_semantics_core::emitted_symbol::{decode_checked_declaration_bytes, encode_checked_declaration_bytes};

use super::PositionedNativeHandoff;
use crate::adapter::CheckedNativeReceipt;
use crate::library_exports::LibraryFacade;
use crate::library_native_reuse::Prepared;
use crate::native_shared::InstalledNative;
use crate::rustc_process::PlanRecordProducts;

#[path = "positions.rs"]
mod positions;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Capabilities = Option<Vec<(Vec<u8>, Vec<(String, i64)>)>>;

thread_local! {
    static CODEC: OnceCell<std::result::Result<internal_models::PositionedNativePacketCodec, String>> = const { OnceCell::new() };
}

/// Keep one thread's declared dictionary across packets without retaining any request mapping or source payload.
pub(super) fn with_codec<T>(run: impl FnOnce(&internal_models::PositionedNativePacketCodec) -> Result<T>) -> Result<T> {
    CODEC.with(|slot| {
        let codec =
            slot.get_or_init(|| incan_semantics_core::incan_call!(internal_models::prepare_positioned_native_codec()));
        match codec {
            Ok(codec) => run(codec),
            Err(reason) => Err(reason.clone().into()),
        }
    })
}

/// Move a packet into its prepared row writer; the production boundary never clones its source payloads.
pub(super) fn encode_packet(packet: internal_models::PositionedNativePacket) -> Result<Vec<u8>> {
    with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::encode_positioned_native_packet_rows(codec, packet)
        )?)
    })
}

/// Retain the moved byte allocation and explicitly reconstruct every source required by the current worker.
pub(super) fn decode_packet(mut encoded: Vec<u8>) -> Result<internal_models::PositionedNativePacket> {
    let owner = take_mapped_bytes(&mut encoded)?;
    let view = complete_view(&owner).ok_or("positioned native packet has no complete immutable view")?;
    with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::decode_positioned_native_packet_view(codec, &view)
        )?)
    })
}

/// Exhaustively move the selected request into its declared boundary model; roster/body payloads stay unopened.
pub(super) fn encode<P: Borrow<StagedLoafPublication>, A: Borrow<Prepared>>(
    handoff: PositionedNativeHandoff<P, A>,
) -> Result<Vec<u8>> {
    let PositionedNativeHandoff {
        descriptor,
        arguments,
        native,
        externs,
        directories,
        rustc_args,
        access:
            ToolchainAccess {
                unstable_features,
                toolchain_components,
                sysroot_dependencies,
            },
        shared_native,
        installed:
            InstalledNative {
                store: installed_store,
                home: installed_home,
                externs: installed_externs,
                tools: installed_tools,
            },
        kind,
        overflow_checks,
        facades,
        report,
        products,
        capture,
        native_documentation,
        published_sources,
        project_root,
        staging,
        governed,
        tests,
        capabilities: grants,
        publication,
        archive_receipt,
        checked_sources,
        body_count,
    } = handoff;
    let [(roster_size, roster_digest), (bodies_size, bodies_digest)] = native.handoff_extents();
    let packet = internal_models::PositionedNativePacket {
        descriptor: descriptor.to_vec(),
        arguments: arguments,
        roster_size: i64::try_from(roster_size)?,
        roster_digest: roster_digest.to_vec(),
        bodies_size: i64::try_from(bodies_size)?,
        bodies_digest: bodies_digest.to_vec(),
        externs: externs
            .into_iter()
            .map(|(name, file)| Ok((name, path(file)?)))
            .collect::<Result<_>>()?,
        directories: paths(directories)?,
        rustc_args: rustc_args,
        features: unstable_features,
        components: toolchain_components,
        dependencies: sysroot_dependencies,
        shared_native: optional_path(shared_native)?,
        installed_store: optional_path(installed_store)?,
        installed_home: optional_path(installed_home)?,
        installed_externs: installed_externs.into_iter().collect(),
        installed_tools: paths(installed_tools)?,
        kind: match kind {
            UnitKind::Program => 0,
            UnitKind::Library => 1,
            UnitKind::Test => 2,
        },
        overflow_checks: overflow_checks,
        facades: facades.into_iter().map(LibraryFacade::into_handoff).collect(),
        report: optional_path(report)?,
        products: products
            .map(|products| -> Result<_> {
                let PlanRecordProducts { root, selection } = products;
                Ok((path(root)?, selection.map(|digest| digest.to_vec())))
            })
            .transpose()?,
        capture: optional_path(capture)?,
        documentation: positions::documentation(native_documentation)?,
        published_sources: positions::published(published_sources)?,
        project_root: path(project_root)?,
        staging: path(staging)?,
        governed: governed,
        tests: tests,
        capabilities: capabilities(grants),
        publication: publication.as_ref().map(|value| {
            let publication: &StagedLoafPublication = value.borrow();
            (
                publication.directory_name().to_owned(),
                publication
                    .handoff_members()
                    .map(|(name, written)| (name.to_owned(), written))
                    .collect(),
            )
        }),
        archive_receipt: archive_receipt.as_ref().map(|value| {
            let archive: &Prepared = value.borrow();
            let (key, reused) = archive.handoff_facts();
            (key.to_owned(), reused)
        }),
        checked_sources: checked_sources
            .into_iter()
            .map(|(file, text)| Ok((path(file)?, text)))
            .collect::<Result<_>>()?,
        body_count: body_count
            .map(|(file, count)| -> Result<_> { Ok((path(file)?, i64::try_from(count)?)) })
            .transpose()?,
    };
    encode_packet(packet)
}

/// Admit the sole current packet, then move its facts into the worker's existing checked native owners.
pub(super) fn decode(encoded: Vec<u8>) -> Result<PositionedNativeHandoff> {
    let packet = decode_packet(encoded)?;
    Ok(PositionedNativeHandoff {
        descriptor: digest(packet.descriptor)?,
        arguments: packet.arguments,
        native: CheckedNativeReceipt::from_handoff_extents([
            (usize::try_from(packet.roster_size)?, digest(packet.roster_digest)?),
            (usize::try_from(packet.bodies_size)?, digest(packet.bodies_digest)?),
        ]),
        externs: packet
            .externs
            .into_iter()
            .map(|(name, file)| (name, file.into()))
            .collect(),
        directories: packet.directories.into_iter().map(PathBuf::from).collect(),
        rustc_args: packet.rustc_args,
        access: ToolchainAccess {
            unstable_features: packet.features,
            toolchain_components: packet.components,
            sysroot_dependencies: packet.dependencies,
        },
        shared_native: packet.shared_native.map(PathBuf::from),
        installed: InstalledNative {
            store: packet.installed_store.map(PathBuf::from),
            home: packet.installed_home.map(PathBuf::from),
            externs: packet.installed_externs.into_iter().collect(),
            tools: packet.installed_tools.into_iter().map(PathBuf::from).collect(),
        },
        kind: match packet.kind {
            0 => UnitKind::Program,
            1 => UnitKind::Library,
            2 => UnitKind::Test,
            _ => return Err("positioned native handoff has an unknown unit kind; prepare the request again".into()),
        },
        overflow_checks: packet.overflow_checks,
        facades: packet
            .facades
            .into_iter()
            .map(|(name, path)| LibraryFacade::from_handoff(name, path))
            .collect(),
        report: packet.report.map(PathBuf::from),
        products: packet
            .products
            .map(|(root, selection)| -> Result<_> {
                Ok(PlanRecordProducts {
                    root: root.into(),
                    selection: selection.map(digest).transpose()?,
                })
            })
            .transpose()?,
        capture: packet.capture.map(PathBuf::from),
        native_documentation: positions::restore_documentation(packet.documentation)?,
        published_sources: positions::restore_published(packet.published_sources)?,
        project_root: packet.project_root.into(),
        staging: packet.staging.into(),
        governed: packet.governed,
        tests: packet.tests,
        capabilities: restore_capabilities(packet.capabilities)?,
        publication: packet
            .publication
            .map(|(directory, members)| StagedLoafPublication::from_handoff(directory, members))
            .transpose()?,
        archive_receipt: packet
            .archive_receipt
            .map(|(key, reused)| Prepared::from_handoff(key, reused)),
        checked_sources: packet
            .checked_sources
            .into_iter()
            .map(|(file, text)| (file.into(), text))
            .collect(),
        body_count: packet
            .body_count
            .map(|(file, count)| -> Result<_> { Ok((file.into(), usize::try_from(count)?)) })
            .transpose()?,
    })
}

/// Preserve the existing exact UTF-8 native path contract, refusing an unrepresentable path explicitly.
fn path(path: PathBuf) -> Result<String> {
    path.into_os_string().into_string().map_err(|_| {
        "positioned native path has no UTF-8 spelling; prepare the request with representable paths".into()
    })
}

/// Convert each path once at the concrete Incan model boundary.
fn paths(paths: Vec<PathBuf>) -> Result<Vec<String>> {
    paths.into_iter().map(path).collect()
}

/// Preserve the absence of an optional selected path.
fn optional_path(value: Option<PathBuf>) -> Result<Option<String>> {
    value.map(path).transpose()
}

/// Require every issued descriptor, extent and selected product digest to retain its exact width.
fn digest(value: Vec<u8>) -> Result<[u8; 32]> {
    value
        .try_into()
        .map_err(|_| "positioned native handoff has an invalid digest width; prepare the request again".into())
}

/// Keep each grant's existing canonical identity protocol and its scope rules as separately typed facts.
fn capabilities(value: Option<Vec<CapabilityGrantDeclaration>>) -> Capabilities {
    value.map(|grants| {
        grants
            .into_iter()
            .map(|grant| {
                (
                    encode_checked_declaration_bytes(&grant.identity),
                    grant
                        .scope
                        .into_iter()
                        .map(|(name, kind)| {
                            (
                                name,
                                match kind {
                                    ScopeValueKind::Text => 0,
                                    ScopeValueKind::Integer => 1,
                                    ScopeValueKind::Boolean => 2,
                                    ScopeValueKind::PhysicalPath => 3,
                                },
                            )
                        })
                        .collect(),
                )
            })
            .collect()
    })
}

/// Restore unique scope dimensions without parsing the public JSON authority catalog.
fn restore_capabilities(value: Capabilities) -> Result<Option<Vec<CapabilityGrantDeclaration>>> {
    value
        .map(|grants| {
            grants
                .into_iter()
                .map(|(identity, dimensions)| {
                    let mut scope = BTreeMap::new();
                    for (name, kind) in dimensions {
                        let kind = match kind {
                            0 => ScopeValueKind::Text,
                            1 => ScopeValueKind::Integer,
                            2 => ScopeValueKind::Boolean,
                            3 => ScopeValueKind::PhysicalPath,
                            _ => {
                                return Err(
                                    "positioned native grant has an unknown scope rule; prepare the request again"
                                        .into(),
                                );
                            }
                        };
                        if scope.insert(name, kind).is_some() {
                            return Err(
                                "positioned native grant repeats a scope dimension; prepare the request again".into(),
                            );
                        }
                    }
                    Ok(CapabilityGrantDeclaration {
                        identity: decode_checked_declaration_bytes(&identity)?,
                        scope,
                    })
                })
                .collect()
        })
        .transpose()
}
