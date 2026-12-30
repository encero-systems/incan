//! Complete current packet controls carried by the existing retired-handoff fixture case.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_driver::loaf_publication::StagedLoafPublication;
use incan_driver::unit::{ToolchainAccess, UnitKind};
use incan_semantics_core::authority::{CapabilityGrantDeclaration, ScopeValueKind};
use incan_semantics_core::executable_representation::{PublicationSource, PublishedFile};
use incan_semantics_core::native_positions::NativePositionMap;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

use super::{PositionedNativeHandoff, publish_companions, wire};
use crate::adapter::CheckedNativeReceipt;
use crate::library_exports::LibraryFacade;
use crate::library_native_reuse::Prepared;
use crate::native_shared::InstalledNative;
use crate::rustc_process::PlanRecordProducts;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Supply every packet fact, including a real Unicode source index and all public grant dimension kinds.
fn fixture() -> Result<PositionedNativeHandoff> {
    let text = "# documentation\r\ndef visible():\r\n    return \"é日😀\"\r\n";
    let end = text.find('\n').ok_or("fixture has no documentation line")? + 1;
    let positions = NativePositionMap::from_checked_source(text, [], [0..end])?;
    let published = Arc::new(PublishedFile::from_source(&PublicationSource {
        file: "src/lib.incn",
        text,
        positions: &positions,
    })?);
    let manifest = internal_models::TestManifest { tests: Vec::new() };
    let tests = incan_semantics_core::incan_call!(internal_models::encode_test_manifest(&manifest))?;
    let capability = CapabilityGrantDeclaration {
        identity: CanonicalSymbolId::module_declaration(
            vec!["fixture".into()],
            "read",
            SemanticSourceTargetKind::Capability,
            HirSourceSpan::new(1, 4),
        ),
        scope: BTreeMap::from([
            ("name".into(), ScopeValueKind::Text),
            ("count".into(), ScopeValueKind::Integer),
            ("enabled".into(), ScopeValueKind::Boolean),
            ("root".into(), ScopeValueKind::PhysicalPath),
        ]),
    };
    Ok(PositionedNativeHandoff {
        descriptor: [1; 32],
        arguments: vec!["unit".into(), "fixture".into()],
        native: CheckedNativeReceipt::from_handoff_extents([(123, [2; 32]), (456, [3; 32])]),
        externs: vec![("runtime".into(), "native/runtime.rlib".into())],
        directories: vec!["native".into()],
        rustc_args: vec!["-Copt-level=2".into()],
        access: ToolchainAccess {
            unstable_features: vec!["rustc_private".into()],
            toolchain_components: vec!["rustc-dev".into()],
            sysroot_dependencies: vec!["rustc_driver".into()],
        },
        shared_native: Some("shared".into()),
        installed: InstalledNative {
            store: Some("carriers".into()),
            home: Some("home".into()),
            externs: BTreeSet::from(["runtime".into()]),
            tools: vec!["linker".into()],
        },
        kind: UnitKind::Test,
        overflow_checks: true,
        facades: vec![LibraryFacade::from_handoff("visible".into(), "crate::visible".into())],
        report: Some("report".into()),
        products: Some(PlanRecordProducts {
            root: "records".into(),
            selection: Some([4; 32]),
        }),
        capture: Some("capture".into()),
        native_documentation: BTreeMap::from([("src/lib.incn".into(), positions)]),
        published_sources: BTreeMap::from([
            ("source/fixture/src/lib.incn".into(), Arc::clone(&published)),
            ("source/fixture/src/other.incn".into(), published),
        ]),
        project_root: "project".into(),
        staging: "checked-unit-fixture".into(),
        governed: true,
        tests: Some(tests),
        capabilities: Some(vec![capability]),
        publication: Some(StagedLoafPublication::from_handoff(
            ".incan-loaf-fixture".into(),
            vec![("fixture.incnlib".into(), true)],
        )?),
        archive_receipt: Some(Prepared::from_handoff("native-key".into(), false)),
        checked_sources: vec![("generated.incn".into(), "def checked() -> int:\n    return 3\n".into())],
        body_count: Some(("body-counts.crumb".into(), 7)),
    })
}

/// Preserve exact declared bytes and public projection while refusing damaged or unsupported selected facts.
pub(super) fn qualify() -> Result<()> {
    // ---- Current facts: one typed encode/read retains the complete packet and public authority view. ----
    let expected = fixture()?;
    let expected_grants = serde_json::to_vec(&expected.capabilities)?;
    let expected_positions = expected.native_documentation.clone();
    let expected_sources = expected.published_sources.clone();
    let encoded = wire::encode(expected)?;
    assert!(encoded.starts_with(b"INCR\x01"));
    let restored = wire::decode(encoded.clone())?;
    assert_eq!(restored.native.handoff_extents(), [(123, [2; 32]), (456, [3; 32])]);
    assert_eq!(restored.native_documentation, expected_positions);
    assert_eq!(restored.published_sources, expected_sources);
    assert_eq!(serde_json::to_vec(&restored.capabilities)?, expected_grants);
    let directory = tempfile::tempdir()?;
    let output = directory.path().join("fixture");
    let grants = restored.capabilities.as_ref().map(serde_json::to_vec).transpose()?;
    publish_companions(&output, restored.tests.clone(), grants.clone())?;
    let mut catalog = output.as_os_str().to_os_string();
    catalog.push(incan_semantics_core::authority::AUTHORITY_CATALOG_SUFFIX);
    assert_eq!(
        std::fs::read(std::path::PathBuf::from(catalog))?,
        grants.ok_or("fixture lost its grants")?
    );
    assert_eq!(wire::encode(restored)?, encoded);

    // ---- Selected refusals: old bytes, damaged frames and invalid typed facts never reach native compilation. ----
    assert!(wire::decode(b"obsolete positioned packet".to_vec()).is_err());
    assert!(wire::decode(encoded[..encoded.len() - 1].to_vec()).is_err());
    verify_selected_rows(&encoded)?;
    let mut packet = wire::decode_packet(encoded.clone())?;
    // These repeated negative encodes clone only this tiny fixture so each owning FFI call can move its input.
    packet.descriptor.clear();
    let damaged = wire::encode_packet(packet.clone())?;
    assert!(wire::decode(damaged).is_err());
    packet.descriptor = vec![1; 32];
    packet.kind = 99;
    let unsupported = wire::encode_packet(packet.clone())?;
    assert!(wire::decode(unsupported).is_err());
    packet.kind = 2;
    let source = packet
        .published_sources
        .first_mut()
        .ok_or("fixture has no source index")?;
    source.characters.first_mut().ok_or("fixture has no Unicode width")?.1 = 1;
    let malformed = wire::encode_packet(packet.clone())?;
    assert!(wire::decode(malformed).is_err());
    Ok(())
}

/// Count independent row directories and prove corruption in an unrelated file stays unopened until selected.
fn verify_selected_rows(encoded: &[u8]) -> Result<()> {
    use internal_models_bindings::{complete_view, take_mapped_bytes};

    // This small regression owns a snapshot so corruption can preserve every admitted framing extent.
    let mut owned = encoded.to_vec();
    let owner = take_mapped_bytes(&mut owned)?;
    let view = complete_view(&owner).ok_or("fixture has no immutable view")?;
    let (metadata, documentation, sources, checked) = wire::with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::open_positioned_native_packet(codec, &view)
        )?)
    })?;
    assert!(metadata.documentation.is_empty());
    assert!(metadata.published_sources.is_empty());
    assert!(metadata.checked_sources.is_empty());
    assert_eq!((documentation.len(), sources.len(), checked.len()), (1, 2, 1));
    let (first, size) = *sources.first().ok_or("fixture has no first source row")?;
    let (unselected, _) = *sources.get(1).ok_or("fixture has no second source row")?;
    let selected = wire::with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::read_positioned_native_source(codec, &view, first, size)
        )?)
    })?;
    assert_eq!(selected.file, "source/fixture/src/lib.incn");
    let mut corrupt = encoded.to_vec();
    let index = usize::try_from(unselected)?;
    *corrupt.get_mut(index).ok_or("fixture source row exceeds packet")? = 0;
    let owner = take_mapped_bytes(&mut corrupt)?;
    let view = complete_view(&owner).ok_or("damaged fixture has no immutable view")?;
    let (_, _, sources, _) = wire::with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::open_positioned_native_packet(codec, &view)
        )?)
    })?;
    let selected = wire::with_codec(|codec| {
        Ok(incan_semantics_core::incan_call!(
            internal_models::read_positioned_native_source(codec, &view, first, size)
        )?)
    })?;
    assert_eq!(selected.file, "source/fixture/src/lib.incn");
    let (offset, size) = *sources.get(1).ok_or("damaged fixture lost source directory")?;
    assert!(
        wire::with_codec(|codec| {
            Ok(incan_semantics_core::incan_call!(
                internal_models::read_positioned_native_source(codec, &view, offset, size)
            )?)
        })
        .is_err()
    );
    Ok(())
}
