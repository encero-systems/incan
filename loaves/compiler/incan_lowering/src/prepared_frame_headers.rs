//! What a lowered frame declares to the native session.

use std::collections::BTreeMap;

use incan_semantics_core::wire_digest::WireDigest;

use incan_mir_plan_native::{Callee, ExternalFunction, Function, FunctionSlot, NativeBodyUse, PlanType};

use super::staged_products::NativeProduct;
use crate::declared_content::DeclaredContent;

/// One frame's declaration, read from its lowered product. Nothing else declares a lowered frame.
pub(super) struct FrameHeader {
    declaration: FunctionSlot,
    effects: Vec<Callee>,
    rust_items: Vec<String>,
}

impl From<&Function> for FrameHeader {
    /// Index the uses the product's declaration selects, in the order the product makes them.
    fn from(product: &Function) -> Self {
        let declaration = FunctionSlot::from(product.declaration());
        let (mut effects, mut rust_items) = (Vec::new(), Vec::new());
        for used in declaration.native_uses() {
            match used {
                NativeBodyUse::Call(callee) => effects.push(callee.clone()),
                NativeBodyUse::RustItem(path) => rust_items.push(path.to_owned()),
            }
        }
        Self {
            declaration,
            effects,
            rust_items,
        }
    }
}

impl FrameHeader {
    /// The declared function: its ABI, its locals and the blocks that hold only its native uses.
    pub(super) fn declaration(&self) -> &Function {
        &self.declaration
    }

    /// Lend the callable's native signature. An implicit yield is its first parameter, as in the product.
    pub(super) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        let declared = self.declaration();
        crate::OrdinaryFrameSignature {
            name: &declared.name,
            parameters: &declared.parameters,
            yield_parameter: None,
            return_type: &declared.return_type,
            span: &declared.span,
            is_async: declared.is_async,
            attributes: &declared.attributes,
            signature_lifetimes: &declared.signature_lifetimes,
            generic_loans: &declared.generic_loans,
            retained_result_source: declared.retained_result_source,
            injected_call: None,
            native_effects: &self.effects,
            rust_items: &self.rust_items,
            future_callee: declared.future_callee.as_ref(),
        }
    }

    /// Lend the carrier of every local the product has, its return slot and parameters first.
    pub(super) fn local_types(&self) -> impl Iterator<Item = &PlanType> {
        self.declaration.locals.iter().map(|local| &local.ty)
    }
}

/// One frame ready to enter the unit's roster: its declaration and whatever its product reaches.
pub(super) struct DeclaredFrame {
    pub(super) function: DeclaredFunction,
    /// Each native function the frame and its helpers call, once, before any runtime facade redirects it.
    pub(super) externals: Vec<ExternalFunction>,
    /// The functions this frame's lowering synthesizes, in the order its product holds them.
    pub(super) helpers: Vec<DeclaredFunction>,
    /// The content of other declarations that the frame holds, as part of its native input.
    pub(super) taken: Option<String>,
}

impl DeclaredFrame {
    /// Declare a restored frame and attach one independently staged product per owner and helper.
    /// Without rows the frame's product settles after the unit is declared; partial groups are refused.
    pub(super) fn retained(
        function: &Function,
        externals: Vec<ExternalFunction>,
        helpers: &[Function],
        rows: Option<Vec<NativeProduct>>,
        taken: &DeclaredContent,
    ) -> Result<Self, String> {
        if rows.as_ref().is_some_and(|rows| rows.len() != helpers.len() + 1) {
            return Err("restored frame has a different staged helper count; rebuild the native request".into());
        }
        let declared = |(position, function): (usize, &Function)| {
            Ok::<_, String>(DeclaredFunction {
                header: FrameHeader::from(function),
                product: rows.as_ref().map(|rows| rows[position]),
            })
        };
        Ok(Self {
            function: declared((0, function))?,
            externals: distinct_calls(externals)?,
            helpers: (1..).zip(helpers).map(declared).collect::<Result<_, _>>()?,
            taken: taken.input()?,
        })
    }
}

/// Keep each native call's first declaration. Hash each complete ABI once and compare only its collision bucket;
/// the request-local index retains fixed-size digests and declaration positions, never copied type trees.
pub(super) fn distinct_calls(externals: Vec<ExternalFunction>) -> Result<Vec<ExternalFunction>, String> {
    let mut distinct: Vec<ExternalFunction> = Vec::new();
    let mut signatures: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
    for external in externals {
        let signature = (
            &external.path,
            &external.type_arguments,
            &external.parameters,
            &external.return_type,
        );
        let digest = postcard::to_io(&signature, WireDigest::new(std::io::sink()))
            .map_err(|why| format!("cannot index native call signature: {why}"))?
            .finish()
            .1;
        let positions = signatures.entry(digest).or_default();
        if !positions
            .iter()
            .any(|&position| same_call(&distinct[position], &external))
        {
            positions.push(distinct.len());
            distinct.push(external);
        }
    }
    Ok(distinct)
}

#[cfg(test)]
thread_local! {
    /// Equality checks made by one test's call deduplication.
    static CALL_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Compare the complete call contract; source positions do not distinguish declarations.
fn same_call(first: &ExternalFunction, other: &ExternalFunction) -> bool {
    #[cfg(test)]
    CALL_COMPARISONS.with(|count| count.set(count.get() + 1));
    first.path == other.path
        && first.type_arguments == other.type_arguments
        && first.parameters == other.parameters
        && first.return_type == other.return_type
}

/// One declared function, and where its product lies once it is settled.
pub(super) struct DeclaredFunction {
    pub(super) header: FrameHeader,
    pub(super) product: Option<NativeProduct>,
}

impl DeclaredFunction {
    /// Copy what the function declares, as another build can store it.
    pub(super) fn declaration(&self) -> Function {
        self.header.declaration().clone()
    }

    /// Name the declared native symbol.
    pub(super) fn name(&self) -> &str {
        &self.header.declaration().name
    }
}

#[cfg(test)]
mod tests {
    use super::{CALL_COMPARISONS, distinct_calls};
    use incan_mir_plan_native::{ExternalFunction, PlanType, source_span};

    /// Distinct generic applications need no pairwise scan; duplicates retain their first span and full ABI.
    #[test]
    fn external_calls_are_indexed_by_the_complete_signature() -> Result<(), String> {
        let mut calls = Vec::new();
        for size in 0..64 {
            let first = ExternalFunction {
                loan_contract: Default::default(),
                path: "crate::read".into(),
                type_arguments: vec![PlanType::NativeArray(vec![PlanType::Int], size)],
                parameters: vec![PlanType::StringRef],
                return_type: PlanType::Int,
                span: source_span("calls.incn", size + 1, 1),
            };
            calls.push(first.clone());
            let mut repeated = first;
            repeated.span.line += 100;
            calls.push(repeated);
        }
        let mut changed = calls.first().ok_or("no fixture calls")?.clone();
        changed.return_type = PlanType::Bool;
        calls.push(changed);
        let count = calls.len();
        CALL_COMPARISONS.with(|checks| checks.set(0));
        let distinct = distinct_calls(calls)?;
        let checks = CALL_COMPARISONS.with(std::cell::Cell::get);
        assert_eq!(distinct.len(), 65);
        assert_eq!(distinct[0].span.line, 1);
        assert_eq!(distinct[63].span.line, 64);
        assert_eq!(distinct[64].return_type, PlanType::Bool);
        assert!(checks <= count, "{checks} comparisons for {count} calls");
        Ok(())
    }
}
