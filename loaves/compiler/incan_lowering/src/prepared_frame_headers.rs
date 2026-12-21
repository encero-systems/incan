//! What a lowered frame declares to the native session.

use incan_mir_plan_native::{Callee, ExternalFunction, Function, FunctionSlot, NativeBodyUse, PlanType};

use super::staged_products::{NativeProduct, ProductExtent};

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
}

impl DeclaredFrame {
    /// Declare a frame from an earlier build's product, and name the staged record that holds it. Without a record the
    /// frame's product settles after the unit is declared.
    pub(super) fn retained(
        function: &Function,
        externals: Vec<ExternalFunction>,
        helpers: &[Function],
        record: Option<ProductExtent>,
    ) -> Self {
        let declared = |(position, function): (usize, &Function)| DeclaredFunction {
            header: FrameHeader::from(function),
            product: record.map(|record| NativeProduct::Retained {
                record,
                function: position,
            }),
        };
        Self {
            function: declared((0, function)),
            externals: distinct_calls(externals),
            helpers: (1..).zip(helpers).map(declared).collect(),
        }
    }
}

/// Keep each native call's first declaration. A frame that calls one function many times declares it once.
pub(super) fn distinct_calls(externals: Vec<ExternalFunction>) -> Vec<ExternalFunction> {
    let mut distinct: Vec<ExternalFunction> = Vec::new();
    for external in externals {
        let declared = distinct.iter().any(|first| {
            first.path == external.path
                && first.type_arguments == external.type_arguments
                && first.parameters == external.parameters
                && first.return_type == external.return_type
        });
        if !declared {
            distinct.push(external);
        }
    }
    distinct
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
