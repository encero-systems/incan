//! A call site reads its own external row, or the declaration's shared row when lowering folded the site into it.

use super::external_row;
use crate::plan::{ExternalFunction, PlanType};

/// One declaration of `native::extent` at a line, with its checked result.
fn at(line: i64, return_type: PlanType) -> ExternalFunction {
    ExternalFunction {
        path: "native::extent".into(),
        type_arguments: vec![PlanType::Int],
        parameters: Vec::new(),
        return_type,
        span: incan_mir_plan_native::source_span("sites.incn", line, 5),
    }
}

/// A site folded into a single-ABI declaration reads the shared row; a site of a declaration with several ABIs
/// reads only its own row, and a missing one selects nothing. A signature lookup reads the first declared row.
#[test]
fn a_folded_call_site_reads_only_a_single_abi_row() {
    let shared = [at(1, PlanType::Int)];
    assert_eq!(external_row(&shared, Some([].into_iter()), [0].into_iter()), Some(0));
    assert_eq!(external_row(&shared, Some([0].into_iter()), [0].into_iter()), Some(0));
    let several = [at(1, PlanType::Int), at(2, PlanType::Bool)];
    assert_eq!(
        external_row(&several, Some([1].into_iter()), [0, 1].into_iter()),
        Some(1)
    );
    assert_eq!(external_row(&several, Some([].into_iter()), [0, 1].into_iter()), None);
    assert_eq!(
        external_row(&several, None::<std::iter::Empty<usize>>, [0, 1].into_iter()),
        Some(0)
    );
    assert_eq!(external_row(&several, Some([].into_iter()), [].into_iter()), None);
}
