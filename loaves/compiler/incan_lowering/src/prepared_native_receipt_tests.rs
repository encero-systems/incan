//! Extend the staged-cell contract with full receipt metadata and closed-model refusal controls.

use super::super::super::positioned_modules::ModuleLease;
use super::super::super::staged_products::{NativeProduct, StagedProducts};
use super::super::NativeFrame;
use super::{NativeBodies, PlanAdmissions, RuntimeRedirects};
use crate::runtime_calls::RuntimeRedirect;
use incan_mir_plan_native::{CalleeKind, PlanType};
use internal_models::{
    NativeAdmittedFunction, NativeAdmittedPlacement, NativeAdmittedProduct, NativeModuleLease, NativeModuleSelection,
    NativePlanAdmissions, NativeProductExtent, NativeSelectedModule, NativeSelectionScope, NativeSettledModule,
    NativeWholeAdmission, SettledNativeProduct,
};

/// Roundtrip each current settled product and nonempty module authority without opening executables or pages.
pub(crate) fn verify_native_receipt() -> Result<(), String> {
    let bodies = sample_bodies()?;
    let mut encoded = Vec::new();
    bodies.write_receipt(&mut encoded)?;
    let restored = NativeBodies::read_receipt(&encoded)?;
    assert_eq!(restored.len(), 3);
    assert_eq!(restored.input(0)?, Some("checked-input"));
    assert_eq!(restored.library_input(), Some([9; 32]));
    assert_eq!(restored.source_enums, 7);
    assert_eq!(restored.generation.as_deref(), Some("generation"));
    assert_eq!(restored.modules.len(), 1);
    assert_eq!(restored.admissions.modules().len(), 1);
    assert_eq!(restored.redirects.entries.get("runtime::original"), Some(&vec![0]));
    assert_eq!(restored.redirects.native.get("runtime::selected"), Some(&true));
    assert_eq!(restored.redirects.deferred.get("runtime::future"), Some(&false));
    assert!(
        matches!(&restored.redirects.bindings[0].replacement, CalleeKind::Planned(name) if name == "selected_runtime")
    );
    let mut repeated = Vec::new();
    restored.write_receipt(&mut repeated)?;
    assert_eq!(encoded, repeated);
    assert!(NativeBodies::read_receipt(b"\0\0\0\0\0\0\0").is_err());
    assert!(NativeBodies::read_receipt(&encoded[..encoded.len() - 1]).is_err());
    let mut trailing = encoded;
    trailing.push(0);
    assert!(NativeBodies::read_receipt(&trailing).is_err());
    verify_invalid_metadata()?;
    verify_selected_receipt_rows()?;
    verify_large_receipt()?;
    Ok(())
}

/// Preserve all current metadata alternatives without opening executables or the deliberately missing page.
fn sample_bodies() -> Result<NativeBodies, String> {
    let mut products = StagedProducts::default();
    let function = incan_mir_plan_native::Function::new(
        "unopened".into(),
        Vec::new(),
        PlanType::Unit,
        Vec::new(),
        Vec::new(),
        incan_mir_plan_native::source_span("receipt.incn", 3, 2),
    );
    let NativeProduct::Lowered(extent) = products.stage(&function, &[])? else {
        return Err("receipt fixture did not stage a bare row".into());
    };
    let frames = vec![
        NativeProduct::Lowered(extent),
        NativeProduct::Placed(extent),
        NativeProduct::Positioned { module: 0, member: 0 },
    ]
    .into_iter()
    .map(|product| NativeFrame {
        input: Some("checked-input".into()),
        product,
    })
    .collect::<Vec<_>>();
    let mut redirects = RuntimeRedirects::default();
    redirects.bindings.push(RuntimeRedirect {
        type_arguments: vec![PlanType::Int],
        replacement: CalleeKind::Planned("selected_runtime".into()),
        original: "runtime::original".into(),
        path: "runtime::selected".into(),
    });
    redirects.entries.insert("runtime::original".into(), vec![0]);
    redirects.native.insert("runtime::selected".into(), true);
    redirects.deferred.insert("runtime::future".into(), false);
    let mut runtime = redirects.capture_receipt()?;
    runtime.externals_checked = 8;
    runtime.futures_checked = 9;
    Ok(NativeBodies {
        frames: frames.into(),
        library_input: Some([9; 32]),
        redirects: RuntimeRedirects::restore_receipt(runtime)?,
        source_enums: 7,
        modules: vec![ModuleLease::restore_receipt(NativeModuleLease {
            owner: "owner".into(),
            file: "owner.incn".into(),
            digest: vec![3; 32],
        })?],
        generation: Some("generation".into()),
        admissions: PlanAdmissions::restore_receipt(sample_admissions())?,
        selected_pages: Vec::new(),
        products,
    })
}

/// Build admitted function placement, exact product helpers and compact whole-page evidence under one selection.
fn sample_admissions() -> NativePlanAdmissions {
    NativePlanAdmissions {
        directory: Vec::new(),
        selection: Some(NativeModuleSelection {
            digest: vec![4; 32],
            scope: NativeSelectionScope {
                store_root: "store".into(),
                placement: "placement".into(),
                manifest: "manifest".into(),
                generation: 7,
                view: "view".into(),
                index: "index".into(),
                origin: "origin".into(),
                profile: "profile".into(),
            },
            modules: vec![NativeSelectedModule {
                module: "owner".into(),
                output: "output".into(),
                digest: "03".repeat(32),
                count: 1,
                positioned: true,
                rank: 0,
                certificate: "certificate".into(),
            }],
        }),
        modules: vec![NativeSettledModule {
            owner: "owner".into(),
            module: "owner".into(),
            complete: true,
            inspected: false,
            functions: vec![NativeAdmittedFunction {
                function: "entry".into(),
                identity: "identity".into(),
                references: vec![("model".into(), 5, "Widget".into())],
                placement: Some(NativeAdmittedPlacement {
                    key: "place-key".into(),
                    positions: vec![(2, 4), (5, 6)],
                }),
            }],
            products: vec![NativeAdmittedProduct {
                key: "product-key".into(),
                digest: "05".repeat(32),
                helpers: vec!["helper".into()],
            }],
            compact: Some(NativeWholeAdmission {
                module: "owner".into(),
                output: "output".into(),
                digest: "03".repeat(32),
                count: 1,
                selection: "04".repeat(32),
            }),
        }],
    }
}

/// Refuse malformed extent digests/overflow and duplicate or inconsistent selection/runtime admission metadata.
fn verify_invalid_metadata() -> Result<(), String> {
    let extent = |offset, size, digest| NativeProductExtent {
        offset,
        size,
        digest,
        cells: None,
    };
    assert!(NativeProduct::restore_receipt(SettledNativeProduct::Lowered(extent(0, 1, vec![1]))).is_err());
    assert!(NativeProduct::restore_receipt(SettledNativeProduct::Placed(extent(u64::MAX, 1, vec![1; 32]))).is_err());
    assert!(
        NativeProduct::restore_receipt(SettledNativeProduct::Retained(
            extent(0, 1, vec![1; 32]),
            0,
            Some(vec![1])
        ))
        .is_err()
    );
    let mut admissions = sample_admissions();
    let duplicate = sample_admissions().modules.pop().ok_or("fixture has no module")?;
    admissions.modules.push(duplicate);
    assert!(PlanAdmissions::restore_receipt(admissions).is_err());
    let mut admissions = sample_admissions();
    admissions.modules[0].owner = "different-owner".into();
    assert!(PlanAdmissions::restore_receipt(admissions).is_err());
    let mut admissions = sample_admissions();
    let duplicate = sample_admissions()
        .selection
        .ok_or("fixture has no selection")?
        .modules
        .pop()
        .ok_or("fixture has no selected module")?;
    admissions
        .selection
        .as_mut()
        .ok_or("fixture has no selection")?
        .modules
        .push(duplicate);
    assert!(PlanAdmissions::restore_receipt(admissions).is_err());
    let mut runtime = RuntimeRedirects::default().capture_receipt()?;
    runtime.entries.push(("missing-binding".into(), vec![0]));
    assert!(RuntimeRedirects::restore_receipt(runtime).is_err());
    let mut runtime = RuntimeRedirects::default().capture_receipt()?;
    runtime.native = vec![("duplicate".into(), true), ("duplicate".into(), false)];
    assert!(RuntimeRedirects::restore_receipt(runtime).is_err());
    Ok(())
}

/// Selected frames and modules are restored once; other corrupted extents remain unopened until selected.
fn verify_selected_receipt_rows() -> Result<(), String> {
    use super::super::frame_rows::NativeFrames;

    let mut bodies = sample_bodies()?;
    let mut admissions = sample_admissions();
    let mut unopened = sample_admissions().modules.pop().ok_or("fixture has no module")?;
    unopened.owner = "unselected".into();
    unopened.module = "unselected".into();
    unopened.compact = None;
    admissions.modules.push(unopened);
    bodies.admissions = PlanAdmissions::restore_receipt(admissions)?;
    let mut encoded = Vec::new();
    bodies.write_receipt(&mut encoded)?;
    let restored = NativeBodies::read_receipt(&encoded)?;
    let NativeFrames::Stored { ranges, selected, .. } = &restored.frames else {
        return Err("receipt did not retain positioned frame rows".into());
    };
    assert!(selected.iter().all(|row| row.get().is_none()));
    assert!(restored.admissions.modules().values().all(|row| !row.selected()));
    assert_eq!(restored.input(0)?, Some("checked-input"));
    assert_eq!(restored.input(0)?, Some("checked-input"));
    assert_eq!(selected.iter().filter(|row| row.get().is_some()).count(), 1);
    let module = restored
        .admissions
        .modules()
        .get("owner")
        .ok_or("missing admission owner")?;
    assert_eq!(module.count(), 1);
    assert!(std::ptr::eq(module.get()?, module.get()?));
    assert_eq!(
        restored
            .admissions
            .modules()
            .values()
            .filter(|row| row.selected())
            .count(),
        1
    );
    let (offset, _) = *ranges.get(2).ok_or("fixture has no third frame")?;
    let offset = usize::try_from(offset).map_err(|why| why.to_string())?;
    // Keep the fixture's original bytes for corruption below; production transfers its full issued allocation.
    let (_, _, _, admission_ranges) = NativeFrames::open(encoded.clone(), super::MAGIC.len())?;
    let (admission_offset, _) = *admission_ranges.get(1).ok_or("fixture has no second module row")?;
    let admission_offset = usize::try_from(admission_offset).map_err(|why| why.to_string())?;
    // Destroy two unopened selectors, leaving the exact dictionary and directory lengths intact.
    for offset in [offset, admission_offset] {
        let position = super::MAGIC.len().checked_add(offset).ok_or("row position overflow")?;
        *encoded.get_mut(position).ok_or("fixture row lies outside receipt")? = 0;
    }
    let restored = NativeBodies::read_receipt(&encoded)?;
    assert!(restored.admissions.modules().values().all(|row| !row.selected()));
    assert_eq!(restored.input(0)?, Some("checked-input"));
    assert!(
        restored
            .admissions
            .modules()
            .get("owner")
            .ok_or("missing good admission")?
            .get()
            .is_ok()
    );
    let bad = restored
        .admissions
        .modules()
        .get("unselected")
        .ok_or("missing bad admission")?;
    assert!(!bad.selected());
    assert!(bad.get().is_err());
    assert!(bad.selected());
    assert!(bad.get().is_err());
    assert!(restored.input(2).is_err());
    assert!(NativeBodies::read_receipt(b"incan.settled-native-bodies/1\n").is_err());
    Ok(())
}

/// Roundtrip a 10,240-function unit with 327,680 placement points under independent extent-sized passes.
/// The test exceeds the source function census of Oven; receipt-derived counts remain an integration proof.
fn verify_large_receipt() -> Result<(), String> {
    const FUNCTIONS: usize = 10_240;
    const POINTS: i64 = 32;

    let mut bodies = sample_bodies()?;
    bodies.frames = (0..FUNCTIONS)
        .map(|position| NativeFrame {
            input: Some(format!("input-{position}")),
            product: NativeProduct::Positioned { module: 0, member: 0 },
        })
        .collect::<Vec<_>>()
        .into();
    let mut admissions = sample_admissions();
    let module = admissions.modules.get_mut(0).ok_or("fixture has no admitted module")?;
    module.functions = (0..FUNCTIONS)
        .map(|position| NativeAdmittedFunction {
            function: format!("function-{position}"),
            identity: format!("identity-{position}"),
            references: Vec::new(),
            placement: Some(NativeAdmittedPlacement {
                key: format!("placement-{position}"),
                positions: (0..POINTS).map(|point| (point + 1, point + 2)).collect(),
            }),
        })
        .collect();
    module.products = (0..FUNCTIONS)
        .map(|position| NativeAdmittedProduct {
            key: format!("product-{position}"),
            digest: "05".repeat(32),
            helpers: Vec::new(),
        })
        .collect();
    module.compact = None;
    bodies.admissions = PlanAdmissions::restore_receipt(admissions)?;
    let mut encoded = Vec::new();
    bodies.write_receipt(&mut encoded)?;
    let restored = NativeBodies::read_receipt(&encoded)?;
    assert_eq!(restored.len(), FUNCTIONS);
    assert!(restored.admissions.modules().values().all(|row| !row.selected()));
    assert_eq!(restored.input(FUNCTIONS - 1)?, Some("input-10239"));
    assert!(restored.admissions.modules().values().all(|row| !row.selected()));
    let metadata = restored.admissions.capture_receipt()?;
    let module = metadata
        .modules
        .first()
        .ok_or("large receipt lost its admitted module")?;
    assert_eq!(module.functions.len(), FUNCTIONS);
    assert_eq!(
        module
            .functions
            .iter()
            .filter_map(|row| row.placement.as_ref())
            .map(|row| row.positions.len())
            .sum::<usize>(),
        FUNCTIONS * usize::try_from(POINTS).map_err(|why| why.to_string())?
    );
    Ok(())
}
