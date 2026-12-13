//! Source-selected text ingress roots and their declaration-owned runtime and instance requests.

use std::sync::Arc;

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, FunctionSlot};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;

use crate::checked_json::{CheckedIngress, visit_checked_deserialize};
use crate::function_frames::LoweredFrame;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::NominalInstance;
use crate::string_conversion::{StringConversionRoot, visit_string_conversions};
use crate::type_parameters::Instance;
use crate::{OrdinaryFrameSignature, RecordedLayouts};

/// One generated callable whose executable depends on its checked ingress declaration.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum GeneratedRoot {
    CheckedJson(CheckedIngress),
    StringConversion(StringConversionRoot),
}

impl GeneratedRoot {
    /// Lend the root's complete native signature.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        match self {
            Self::CheckedJson(root) => root.signature(),
            Self::StringConversion(root) => root.signature(),
        }
    }

    /// Record exactly the checked hook or newtype recipe and the applicable compilation profile.
    pub(crate) fn input(&self, overflow_checks: bool) -> Result<String, String> {
        semantic_digest(&("incan.checked-generated-ingress/1", self, overflow_checks)).map_err(|why| why.to_string())
    }

    /// Lend the external calls already selected by the checked declaration.
    fn externals(&self) -> &[ExternalFunction] {
        match self {
            Self::CheckedJson(root) => std::slice::from_ref(root.external()),
            Self::StringConversion(root) => root.externals(),
        }
    }

    /// Open just this generated executable using the settled carrier positions.
    pub(crate) fn lower(
        self,
        constructors: &Arc<ConstructorIndex>,
        module: &BodyIrModule,
        intrinsics: &[EnumDeclaration],
    ) -> Result<LoweredFrame, String> {
        let (function, externals) = match self {
            Self::CheckedJson(root) => {
                let (function, external) = root.lower(constructors, module, intrinsics)?;
                (function, vec![external])
            }
            Self::StringConversion(root) => root.lower(constructors, module, intrinsics)?,
        };
        Ok((function, externals, Vec::new(), Vec::new()))
    }
}

/// Ordered products of the checked ingress roster. Runtime merges keep each producer's original order.
#[derive(Default)]
pub(crate) struct GeneratedRoots {
    pub(crate) functions: Vec<FunctionSlot>,
    pub(crate) checked_runtime: Vec<ExternalFunction>,
    pub(crate) conversion_runtime: Vec<ExternalFunction>,
    pub(crate) instances: Vec<Instance>,
}

/// Admit the ingress roster in the same order for eager publication and independent executable demand.
#[allow(clippy::too_many_arguments)]
pub(crate) fn generated_roots(
    constructors: &Arc<ConstructorIndex>,
    module: &BodyIrModule,
    instances: &[NominalInstance],
    file: &str,
    intrinsics: &mut Vec<EnumDeclaration>,
    start: usize,
    recorded: &RecordedLayouts,
    unions: &[IncanType],
    trace: bool,
    mut pending: Option<&mut Vec<GeneratedRoot>>,
) -> Result<GeneratedRoots, String> {
    let mut products = GeneratedRoots::default();
    let mut admit = |root: GeneratedRoot, carriers: &[EnumDeclaration], runtime: &mut Vec<ExternalFunction>| {
        if let Some(pending) = &mut pending {
            runtime.extend_from_slice(root.externals());
            pending.push(root);
        } else {
            let (function, externals, _, _) = root.lower(constructors, module, carriers)?;
            products.functions.push(function.into());
            runtime.extend(externals);
        }
        Ok(())
    };
    super::trace_lowering(trace, "checked deserialize");
    visit_checked_deserialize(
        constructors,
        module,
        instances,
        file,
        intrinsics,
        start,
        recorded,
        unions,
        &mut products.instances,
        |root, carriers| {
            admit(
                GeneratedRoot::CheckedJson(root),
                carriers,
                &mut products.checked_runtime,
            )
        },
    )?;
    super::trace_lowering(trace, "string conversions");
    visit_string_conversions(
        constructors,
        module,
        file,
        intrinsics,
        start,
        unions,
        |root, carriers| {
            admit(
                GeneratedRoot::StringConversion(root),
                carriers,
                &mut products.conversion_runtime,
            )
        },
    )?;
    Ok(products)
}
