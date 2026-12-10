//! A checked ordinary roster that can lower one executable without opening its siblings.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{EnumDeclaration, GenericLoan, NativeAttribute, Parameter, PlanType, SourceSpan};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::{CompilerNodeId, IncanType};

use super::{PreparedLowering, prepared_lowering};
use crate::async_::evaluator_name;
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::{FrameDeclaration, FrameSelection, LoweredFrame};
use crate::method_refusals::FrameRefusal;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::program_context::ProgramContext;
use crate::program_entries::{no_emitted_frames, ordinary_body};
use crate::{LoweringError, SourceInputs};

/// A checked frame's declaration inputs, lent without granting executable reads.
pub struct OrdinaryFrameSignature<'a> {
    /// Symbol of the evaluator or generator producer.
    pub name: &'a str,
    /// Checked parameter storage in declaration order.
    pub parameters: &'a [Parameter],
    /// The generator producer has a separate leading yield parameter.
    pub yield_parameter: Option<&'a Parameter>,
    /// The evaluator's native result.
    pub return_type: &'a PlanType,
    /// Checked source position of the declaration.
    pub span: &'a SourceSpan,
    /// Whether rustc owns an injected coroutine shell for this evaluator.
    pub is_async: bool,
    /// Source-selected native macros.
    pub attributes: &'a [NativeAttribute],
    /// Ordered source reference binders of its inputs and result.
    pub signature_lifetimes: &'a [Vec<String>],
    /// Generic loan provenance consumed by the native signature query.
    pub generic_loans: &'a [GenericLoan],
    /// Input slot whose loan a returned native value preserves.
    pub retained_result_source: i64,
}

/// One checked unit's selected ordinary frame declarations and their shared prepared lowering inputs.
pub struct PreparedOrdinaryFrames {
    context: Arc<BodyIrModule>,
    program: ProgramContext,
    intrinsics: Vec<EnumDeclaration>,
    unions: Vec<IncanType>,
    sources: Vec<String>,
    files: Vec<String>,
    checked_witnesses: BTreeMap<CompilerNodeId, String>,
    pending: BTreeMap<String, PendingFrame>,
}

/// One ordinary declaration in its source scope, still waiting for its executable reader.
struct PendingFrame {
    body: usize,
    source: usize,
    declaration: Result<FrameDeclaration, FrameRefusal>,
}

impl PreparedOrdinaryFrames {
    /// Prepare held ordinary declarations against the same checked layout authority as normal lowering.
    ///
    /// The caller can lend declaration projections with already leased executable sources. This stage never opens
    /// their executable rows. Computed statics, synthesized wrappers and closed instances have their own producers.
    pub fn prepare(
        modules: &[BodyIrModule],
        inputs: SourceInputs,
        entry: i64,
        kind: &str,
    ) -> Result<Self, LoweringError> {
        if !matches!(kind, "program" | "library" | "test") {
            return Err(format!("unsupported unit kind {kind}").into());
        }
        let selected = inputs.unit(entry, kind);
        let PreparedLowering {
            context,
            mut program,
            intrinsics,
            unions,
            owners,
            ..
        } = prepared_lowering(modules, &selected, false)?;
        program.dependency_diagnostics = Arc::clone(&inputs.dependency_diagnostics);
        let mut prepared = Self {
            context,
            program,
            intrinsics,
            unions,
            sources: inputs.sources,
            files: inputs.files,
            checked_witnesses: inputs.scalar_bodies.into_iter().collect(),
            pending: BTreeMap::new(),
        };
        prepared.declare(&owners, kind)?;
        Ok(prepared)
    }

    /// Bind an ordinary owner once using its canonical module order and checked native frame name.
    fn declare(&mut self, owners: &[String], kind: &str) -> Result<(), String> {
        let emitted = no_emitted_frames();
        let mut pending = BTreeMap::new();
        let positions = self.program.body_indices.modules()?;
        for (source, owner) in owners.iter().enumerate() {
            let Some(bodies) = positions.get(owner) else {
                continue;
            };
            for &body in bodies {
                let selected = self.frame(body, source);
                if !ordinary_body(&self.context, selected.body, &emitted, kind) {
                    continue;
                }
                let declaration = selected.declare(&self.intrinsics);
                let name = match &declaration {
                    Ok(declaration) => declaration.native_owner().to_owned(),
                    Err(_) => evaluator_name(&self.context, selected.body),
                };
                if pending
                    .insert(
                        name,
                        PendingFrame {
                            body,
                            source,
                            declaration,
                        },
                    )
                    .is_some()
                {
                    return Err("ordinary frame roster repeats a native declaration".into());
                }
            }
        }
        self.pending = pending;
        Ok(())
    }

    /// Borrow the declaration and placement tables of exactly this frame, before reading its executable.
    fn frame(&self, body: usize, source: usize) -> FrameSelection<'_> {
        FrameSelection {
            module: &self.context,
            program: &self.program,
            body: &self.context.bodies[body],
            unions: &self.unions,
            source: &self.sources[source],
            file: &self.files[source],
            type_arguments: &[],
            role: DecoratorFrame::Normal,
        }
    }

    /// Lend a selected ABI before opening its body or consuming the declaration.
    pub fn signature(&self, owner: &str) -> Result<OrdinaryFrameSignature<'_>, LoweringError> {
        let frame = self
            .pending
            .get(owner)
            .ok_or_else(|| format!("no pending ordinary frame for {owner}"))?;
        let body = &self.context.bodies[frame.body];
        frame
            .declaration
            .as_ref()
            .map_err(|why| why.in_frame(&body.name, &self.files[frame.source]))?
            .ordinary_signature()
            .map_err(LoweringError::from)
    }

    /// Fingerprint the selected checked authority without opening its executable or inspecting its output.
    ///
    /// The checker witness carries its source and dependency inputs. The executable identity independently binds
    /// those inputs to the frame supplied under the selected declaration scope.
    pub fn body_input(&self, owner: &str) -> Result<Option<String>, String> {
        let selected = self
            .pending
            .get(owner)
            .ok_or_else(|| format!("no pending ordinary frame for {owner}"))?;
        let frame = self.frame(selected.body, selected.source);
        let Some(identity) = self.program.recorded.executable_identity(frame.body)? else {
            return Ok(None);
        };
        let digest = semantic_digest(&(
            "incan.checked-native-body/1",
            &frame.body.canonical,
            &frame.body.direct_call_id,
            self.checked_witnesses.get(&frame.body.direct_call_id),
            identity,
            frame.file,
            self.program.overflow_checks,
        ))
        .map_err(|why| why.to_string())?;
        Ok(Some(digest))
    }

    /// Consume the selected frame and return its product and requests. The body lease ends before the caller
    /// converts or publishes the native product.
    pub fn lower(&mut self, owner: &str, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        let PendingFrame {
            body,
            source,
            declaration,
        } = self
            .pending
            .remove(owner)
            .ok_or_else(|| format!("no pending ordinary frame for {owner}"))?;
        let frame = self.frame(body, source);
        let name = frame.body.name.as_str();
        let file = frame.file;
        frame
            .with_declaration(&self.intrinsics, declaration)
            .open(demand)?
            .lower()
            .map_err(|refusal| refusal.in_frame(name, file))
    }
}
