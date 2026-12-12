//! Link the driver to fixture carriers so it reads the same rustc metadata as a release seed.

use super::{allocate, construct, native_type, storage};
use crate::identity::loaded_test_sysroot;
use crate::plan::{Constant, FrozenValue, PlanType};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use rustc_abi::{FieldIdx, Size};
use rustc_driver::{Callbacks, Compilation};
use rustc_middle::mir::{
    self,
    interpret::{AllocId, GlobalAlloc, Pointer, Scalar, alloc_range},
};
use rustc_middle::ty::{self, TyCtxt};
use std::{fs, path::Path};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROVIDER: &str = r#"
pub mod frozen {
    pub struct FrozenList<T: 'static> { data: &'static [T] }
    pub struct FrozenBytes(&'static [u8]);
    pub struct FrozenSet<T: 'static> {
        data: &'static [T],
        #[cfg(indexed)] index: &'static [usize],
    }
    pub struct FrozenDict<K: 'static, V: 'static> {
        data: &'static [(K, V)],
        #[cfg(indexed)] index: &'static [usize],
    }
}
"#;

const CONSUMER: &str = r#"
extern crate incan_std_primitives;
pub struct Empty;
pub enum NotStruct { Value(&'static [i64]) }
pub struct WrongName<T: 'static> { data: &'static [T], slots: &'static [usize] }
pub struct WrongElement<T: 'static> { data: &'static [T], index: &'static [u8] }
pub struct WrongData<T: 'static> { data: &'static [(T, T)], index: &'static [usize] }
pub struct Mutable<T: 'static> { data: &'static [T], index: &'static mut [usize] }
pub struct Borrowed<'a, T: 'static> { data: &'static [T], index: &'a [usize] }
pub struct NotSlice<T: 'static> { data: &'static [T], index: &'static usize }
pub struct Extra<T: 'static> { data: &'static [T], index: &'static [usize], extra: u8 }
pub struct IndexedList<T: 'static> { data: &'static [T], index: &'static [usize] }
pub struct IndexedBytes { data: &'static [u8], index: &'static [usize] }
"#;

/// Bake top-level and nested collections against the released and next provider layouts.
#[test]
fn frozen_carriers_follow_linked_storage() -> TestResult {
    let sysroot = loaded_test_sysroot().map_err(|error| format!("{error:?}"))?;
    let scratch = tempfile::tempdir()?;
    let provider = scratch.path().join("provider.rs");
    let consumer = scratch.path().join("consumer.rs");
    let library = scratch.path().join("libincan_std_primitives.rlib");
    fs::write(&provider, PROVIDER)?;
    fs::write(&consumer, CONSUMER)?;
    for indexed in [false, true] {
        let mut args = rustc_args(&sysroot, &provider, "incan_std_primitives");
        args.extend(["-o".into(), library.to_string_lossy().into_owned()]);
        if indexed {
            args.extend(["--cfg".into(), "indexed".into()]);
        }
        compile(&args, &mut BuildProvider)?;

        let mut args = rustc_args(&sysroot, &consumer, "frozen_consumer");
        args.extend(["--extern".into(), format!("incan_std_primitives={}", library.display())]);
        let mut checks = Checks { indexed, result: None };
        compile(&args, &mut checks)?;
        checks.result.ok_or("fixture analysis did not run")??;
    }
    Ok(())
}

/// Use the pinned test sysroot for both the provider and the consumer session.
fn rustc_args(sysroot: &Path, source: &Path, name: &str) -> Vec<String> {
    [
        "rustc",
        "--edition=2024",
        "--crate-type=rlib",
        "--cap-lints=allow",
        "--sysroot",
        &sysroot.to_string_lossy(),
        "--crate-name",
        name,
        &source.to_string_lossy(),
    ]
    .map(str::to_owned)
    .into()
}

/// Fail the test if rustc refuses a fixture before the driver can inspect it.
fn compile(args: &[String], callbacks: &mut (dyn Callbacks + Send)) -> TestResult {
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(args, callbacks))
        .map_err(|_| "frozen carrier fixture compilation failed".into())
}

/// Let rustc finish code generation for the fixture library.
struct BuildProvider;

impl Callbacks for BuildProvider {}

struct Checks {
    indexed: bool,
    result: Option<TestResult>,
}

impl Callbacks for Checks {
    /// Inspect the admitted types and allocations while their rustc context is live.
    fn after_analysis(&mut self, _: &rustc_interface::interface::Compiler, tcx: TyCtxt<'_>) -> Compilation {
        self.result = Some(check_carriers(tcx, self.indexed));
        Compilation::Stop
    }
}

/// Verify each slice's length and the one-row bucket table, including recursive writes.
fn check_carriers(tcx: TyCtxt<'_>, indexed: bool) -> TestResult {
    let set = collection(CollectionTypeId::FrozenSet, vec![PlanType::Int]);
    let dict = collection(CollectionTypeId::FrozenDict, vec![PlanType::Int, PlanType::Bool]);
    let list = collection(CollectionTypeId::FrozenList, vec![PlanType::Int]);
    let integer = || FrozenValue::Scalar(Constant::Int(7));
    for (plan, rows, has_index) in [
        (&set, vec![integer()], indexed),
        (
            &dict,
            vec![integer(), FrozenValue::Scalar(Constant::Bool(true))],
            indexed,
        ),
        (&list, vec![integer()], false),
    ] {
        let mir::Rvalue::Aggregate(_, fields) = construct(tcx, plan, &rows)? else {
            return Err("expected a carrier aggregate".into());
        };
        assert_eq!(fields.len(), 1 + usize::from(has_index));
        let (data, _) = slice_operand(&fields[FieldIdx::from_usize(0)], 1)?;
        let mut slices = vec![(data, 1)];
        if has_index {
            let expected = [0_u128, 1, 0];
            let count = u64::try_from(expected.len())?;
            let (index, field) = slice_operand(&fields[FieldIdx::from_usize(1)], count)?;
            assert_eq!(super::slice_element(field), Some(tcx.types.usize));
            let GlobalAlloc::Memory(buckets) = tcx.global_alloc(index) else {
                return Err("expected a static allocation for the bucket table".into());
            };
            let word = tcx.data_layout.pointer_size();
            assert_eq!(buckets.inner().size(), word * count);
            assert_eq!(buckets.inner().align, tcx.data_layout.pointer_align().abi);
            let mut offset = Size::ZERO;
            for value in expected {
                let ordinal = buckets
                    .inner()
                    .read_scalar(&tcx, alloc_range(offset, word), false)
                    .map_err(|error| format!("{error:?}"))?;
                assert_eq!(ordinal, Scalar::from_uint(value, word));
                offset += word;
            }
            slices.push((index, count));
        }
        check_nested(tcx, plan, FrozenValue::Collection(plan.clone(), rows), &slices)?;
    }
    let bytes = tcx.allocate_bytes_dedup(&[0, 255], mir::interpret::CTFE_ALLOC_SALT);
    check_nested(
        tcx,
        &PlanType::FrozenBytes,
        FrozenValue::Bytes(vec![0, 255]),
        &[(bytes, 2)],
    )?;
    check_refusals(tcx, &set, &list)
}

/// Read the typed static slice emitted by the top-level constructor.
fn slice_operand<'tcx>(operand: &mir::Operand<'tcx>, count: u64) -> TestResult<(AllocId, ty::Ty<'tcx>)> {
    if let mir::Operand::Constant(value) = operand
        && let mir::Const::Val(mir::ConstValue::Slice { alloc_id, meta }, field) = value.const_
    {
        assert_eq!(meta, count);
        return Ok((alloc_id, field));
    }
    Err("expected a static slice operand".into())
}

/// Compare each recursively written fat pointer with the matching top-level allocation and count.
fn check_nested(tcx: TyCtxt<'_>, plan: &PlanType, value: FrozenValue, slices: &[(AllocId, u64)]) -> TestResult {
    let carrier = native_type(tcx, plan)?;
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(carrier))
        .map_err(|error| format!("{error:?}"))?;
    let (outer, _) = allocate(tcx, carrier, 1, &[value])?;
    let GlobalAlloc::Memory(memory) = tcx.global_alloc(outer) else {
        return Err("expected a static allocation for the nested carrier".into());
    };
    let word = tcx.data_layout.pointer_size();
    assert_eq!(layout.fields.count(), slices.len());
    for (field, &(id, count)) in slices.iter().enumerate() {
        let offset = layout.fields.offset(field);
        let pointer = memory
            .inner()
            .read_scalar(&tcx, alloc_range(offset, word), true)
            .map_err(|error| format!("{error:?}"))?;
        let length = memory
            .inner()
            .read_scalar(&tcx, alloc_range(offset + word, word), false)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(pointer, Scalar::from_pointer(Pointer::new(id.into(), Size::ZERO), &tcx));
        assert_eq!(length, Scalar::from_uint(count, word));
    }
    Ok(())
}

/// Reject deviations in field count, name, data shape, element type, mutability, and lifetime.
fn check_refusals(tcx: TyCtxt<'_>, set: &PlanType, list: &PlanType) -> TestResult {
    for (name, plan, generic, reason) in [
        ("Empty", set, false, "carrier has no data field"),
        ("NotStruct", set, false, "carrier is not a struct"),
        ("WrongName", set, true, "second field must be"),
        ("WrongElement", set, true, "second field must be"),
        ("Mutable", set, true, "second field must be"),
        ("Borrowed", set, true, "second field must be"),
        ("NotSlice", set, true, "second field must be"),
        ("WrongData", set, true, "indexed set or dictionary data layout"),
        ("Extra", set, true, "carrier has more than two storage fields"),
        ("IndexedList", list, true, "indexed set or dictionary data layout"),
        (
            "IndexedBytes",
            &PlanType::FrozenBytes,
            false,
            "indexed set or dictionary data layout",
        ),
    ] {
        let def = tcx
            .hir_crate_items(())
            .free_items()
            .map(|item| item.owner_id.to_def_id())
            .find(|def| tcx.opt_item_name(*def).is_some_and(|symbol| symbol.as_str() == name))
            .ok_or_else(|| format!("missing fixture {name}"))?;
        let carrier = if generic {
            let args = ty::GenericArgs::for_item(tcx, def, |parameter, _| match parameter.kind {
                ty::GenericParamDefKind::Lifetime => tcx.lifetimes.re_erased.into(),
                _ => tcx.types.i64.into(),
            });
            ty::Ty::new_adt(tcx, tcx.adt_def(def), args)
        } else {
            tcx.type_of(def).instantiate_identity().skip_normalization()
        };
        let refusal = storage(tcx, carrier, plan)
            .err()
            .ok_or_else(|| format!("accepted {name}"))?;
        assert!(refusal.to_string().contains(reason), "{name}: {refusal}");
    }
    Ok(())
}

/// Use the same registered names as checked plans coming from Incan lowering.
fn collection(kind: CollectionTypeId, elements: Vec<PlanType>) -> PlanType {
    PlanType::FrozenCollection(collections::as_str(kind).into(), elements)
}
