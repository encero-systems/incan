//! A checked ordinary roster that can lower one executable without opening its siblings.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::{
    Callee, EnumDeclaration, ExternalFunction, GenericLoan, ModelDeclaration, NativeAttribute, Parameter, PlanType,
    SourceSpan, fold_function_slots,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::{CompilerNodeId, IncanType};

use super::{PreparedLowering, prepared_lowering};
use crate::async_::{BoxedFutureDeclaration, declare_async_entry, evaluator_name};
use crate::decls::publish_local_layouts;
use crate::decorator_caches::DecoratorFrame;
use crate::entry_frames::{AsyncRunner, IntegerEntry};
use crate::frame_instances::merge_externals;
use crate::function_frames::{FrameDeclaration, FrameSelection, LoweredFrame};
use crate::generators::{GeneratorConstructor, declare_generator_constructor};
use crate::method_refusals::FrameRefusal;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::plan_indices::plan_index;
use crate::program_context::ProgramContext;
use crate::program_entries::{async_entry_name, async_export_name, no_emitted_frames, ordinary_body};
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
    /// Generated callback operation, selected before either containing or injected executable is lowered.
    pub injected_call: Option<&'a Callee>,
    /// Generated callee rustc boxes directly under the constructor ABI.
    pub future_callee: Option<&'a Callee>,
}

/// The native layout and linkage tables settled by ordinary declaration preparation.
pub struct OrdinaryDeclarationTables {
    /// Ordered model layouts.
    pub models: Vec<ModelDeclaration>,
    /// Source enums followed by the intrinsic carriers they share with this invocation.
    pub enums: Vec<EnumDeclaration>,
    /// Externals selected by the initial declaration producers.
    pub externals: Vec<ExternalFunction>,
    /// Number of source enums, the placement base for callable declarations and their bodies.
    pub source_enums: i64,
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
    pending: Vec<PendingFrame>,
}

/// One ordinary declaration in its source scope, still waiting for its executable reader.
struct PendingFrame {
    name: Arc<str>,
    body: usize,
    source: usize,
    declaration: Option<OrdinaryRecipe>,
}

/// One selected checked body or an independent wrapper generated entirely from its declaration.
enum OrdinaryRecipe {
    Checked(Result<FrameDeclaration, FrameRefusal>),
    BoxedFuture(BoxedFutureDeclaration),
    AsyncRunner(AsyncRunner),
    IntegerEntry(IntegerEntry),
    GeneratorConstructor(Result<GeneratorConstructor, String>),
}

impl OrdinaryRecipe {
    /// Identify a generated executable by its complete declaration and profile, independently of its source body.
    fn generated_input(&self, overflow_checks: bool) -> Result<Option<String>, String> {
        let digest = match self {
            Self::BoxedFuture(export) => {
                semantic_digest(&("incan.checked-future-constructor/1", export, overflow_checks))
            }
            Self::AsyncRunner(entry) => semantic_digest(&("incan.checked-async-entry/1", entry, overflow_checks)),
            Self::IntegerEntry(entry) => semantic_digest(&("incan.checked-integer-entry/1", entry, overflow_checks)),
            Self::GeneratorConstructor(constructor) => semantic_digest(&(
                "incan.checked-generator-constructor/1",
                constructor.as_ref().map_err(Clone::clone)?,
                overflow_checks,
            )),
            Self::Checked(_) => return Ok(None),
        };
        digest.map(Some).map_err(|why| why.to_string())
    }
}

impl PendingFrame {
    /// Reserve a single executable slot without replacing a previously admitted owner.
    fn admit(self, names: &mut BTreeSet<Arc<str>>, pending: &mut Vec<Self>) -> Result<(), String> {
        if !names.insert(Arc::clone(&self.name)) {
            return Err("ordinary frame roster repeats a native declaration".into());
        }
        pending.push(self);
        Ok(())
    }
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
    ) -> Result<(Self, OrdinaryDeclarationTables), LoweringError> {
        if !matches!(kind, "program" | "library" | "test") {
            return Err(format!("unsupported unit kind {kind}").into());
        }
        let selected = inputs.unit(entry, kind);
        let PreparedLowering {
            entry,
            context,
            mut program,
            intrinsics,
            unions,
            owners,
            mut inventories,
            ..
        } = prepared_lowering(modules, &selected, false)?;
        let source_enums = plan_index(inventories.enums.len());
        inventories.enums.extend(intrinsics.iter().cloned());
        if kind == "library" {
            publish_local_layouts(&mut inventories.models, &mut inventories.enums);
        }
        program.dependency_diagnostics = Arc::clone(&inputs.dependency_diagnostics);
        let mut prepared = Self {
            context,
            program,
            intrinsics,
            unions,
            sources: inputs.sources,
            files: inputs.files,
            checked_witnesses: inputs.scalar_bodies.into_iter().collect(),
            pending: Vec::new(),
        };
        prepared.declare(&owners, entry, kind, &inputs.tests, &mut inventories.externals)?;
        fold_function_slots(
            &mut [],
            &mut inventories.models,
            &mut inventories.enums,
            &mut inventories.externals,
            source_enums,
        )?;
        let declarations = OrdinaryDeclarationTables {
            models: inventories.models,
            enums: inventories.enums,
            externals: inventories.externals,
            source_enums,
        };
        Ok((prepared, declarations))
    }

    /// Bind an ordinary owner once using its canonical module order and checked native frame name.
    fn declare(
        &mut self,
        owners: &[String],
        entry_source: usize,
        kind: &str,
        tests: &[String],
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<(), String> {
        let emitted = no_emitted_frames();
        let mut pending = Vec::new();
        let mut names = BTreeSet::new();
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
                let mut declaration = selected.declare(&self.intrinsics);
                let prologue = if let Ok(frame) = &mut declaration {
                    selected.declare_locals(&self.intrinsics, frame)?;
                    frame.prologue_externals(&self.context, selected.source, selected.file)
                } else {
                    Vec::new()
                };
                let name: Arc<str> = match &declaration {
                    Ok(declaration) => Arc::from(declaration.native_owner()),
                    Err(_) => Arc::from(evaluator_name(&self.context, selected.body)),
                };
                let constructor = declaration
                    .as_ref()
                    .is_ok_and(FrameDeclaration::has_generator_constructor)
                    .then(|| {
                        declare_generator_constructor(
                            &self.program.constructors,
                            &self.context,
                            selected.body,
                            selected.source,
                            selected.file,
                            &self.intrinsics,
                        )
                    });
                let export = declaration
                    .as_ref()
                    .ok()
                    .and_then(FrameDeclaration::async_evaluator)
                    .and_then(|evaluator| {
                        async_export_name(&self.context, selected.body, kind)
                            .map(|name| evaluator.exported_constructor(name))
                    });
                let async_entry = declaration
                    .as_ref()
                    .ok()
                    .and_then(FrameDeclaration::async_evaluator)
                    .and_then(|evaluator| {
                        async_entry_name(&self.context, selected.body, source == entry_source, tests)
                            .map(|name| declare_async_entry(evaluator, &self.intrinsics, &name))
                    });
                let entry = declaration.as_mut().ok().and_then(FrameDeclaration::take_integer_entry);
                PendingFrame {
                    name,
                    body,
                    source,
                    declaration: Some(OrdinaryRecipe::Checked(declaration)),
                }
                .admit(&mut names, &mut pending)?;
                if let Some(export) = export {
                    PendingFrame {
                        name: Arc::from(export.signature().name),
                        body,
                        source,
                        declaration: Some(OrdinaryRecipe::BoxedFuture(export)),
                    }
                    .admit(&mut names, &mut pending)?;
                }
                if let Some(entry) = entry {
                    PendingFrame {
                        name: Arc::from(entry.signature().name),
                        body,
                        source,
                        declaration: Some(OrdinaryRecipe::IntegerEntry(entry)),
                    }
                    .admit(&mut names, &mut pending)?;
                }
                if let Some(entry) = async_entry {
                    let (runner, constructor) = entry?;
                    merge_externals(externals, vec![runner.external().clone()])?;
                    PendingFrame {
                        name: Arc::from(runner.signature().name),
                        body,
                        source,
                        declaration: Some(OrdinaryRecipe::AsyncRunner(runner)),
                    }
                    .admit(&mut names, &mut pending)?;
                    PendingFrame {
                        name: Arc::from(constructor.signature().name),
                        body,
                        source,
                        declaration: Some(OrdinaryRecipe::BoxedFuture(constructor)),
                    }
                    .admit(&mut names, &mut pending)?;
                }
                merge_externals(externals, prologue)?;
                if let Some(constructor) = constructor {
                    let name = match &constructor {
                        Ok(constructor) => Arc::from(constructor.name()),
                        Err(_) => Arc::from(crate::classes::function_name(&self.context, selected.body)),
                    };
                    PendingFrame {
                        name,
                        body,
                        source,
                        declaration: Some(OrdinaryRecipe::GeneratorConstructor(constructor)),
                    }
                    .admit(&mut names, &mut pending)?;
                }
            }
        }
        self.pending = pending;
        Ok(())
    }

    /// Lend the native owner names in the same canonical order used for declaration and body positions.
    pub fn owners(&self) -> impl ExactSizeIterator<Item = &str> {
        self.pending.iter().map(|frame| frame.name.as_ref())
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
    pub fn signature(&self, position: usize) -> Result<OrdinaryFrameSignature<'_>, LoweringError> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        let body = &self.context.bodies[frame.body];
        match frame.declaration.as_ref().ok_or("ordinary frame was already claimed")? {
            OrdinaryRecipe::Checked(declaration) => declaration
                .as_ref()
                .map_err(|why| why.in_frame(&body.name, &self.files[frame.source]))?
                .ordinary_signature()
                .map_err(LoweringError::from),
            OrdinaryRecipe::GeneratorConstructor(constructor) => {
                Ok(constructor.as_ref().map_err(Clone::clone)?.signature())
            }
            OrdinaryRecipe::BoxedFuture(export) => Ok(export.signature()),
            OrdinaryRecipe::AsyncRunner(entry) => Ok(entry.signature()),
            OrdinaryRecipe::IntegerEntry(entry) => Ok(entry.signature()),
        }
    }

    /// Lend the initial checked local carrier order without opening a pending executable.
    ///
    /// A generated wrapper declares its storage in its signature. An authored frame can lend more locals from
    /// its authenticated layout record, before executable lowering creates any additional temporaries.
    pub fn local_types(&self, position: usize) -> Result<Option<impl Iterator<Item = &PlanType>>, String> {
        let frame = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        Ok(
            match frame.declaration.as_ref().ok_or("ordinary frame was already claimed")? {
                OrdinaryRecipe::Checked(Ok(declaration)) => declaration.local_types(),
                _ => None,
            },
        )
    }

    /// Fingerprint the selected checked authority without opening its executable or inspecting its output.
    ///
    /// The checker witness carries its source and dependency inputs. The executable identity independently binds
    /// those inputs to the frame supplied under the selected declaration scope.
    pub fn body_input(&self, position: usize) -> Result<Option<String>, String> {
        let selected = self.pending.get(position).ok_or("missing ordinary frame declaration")?;
        let recipe = selected
            .declaration
            .as_ref()
            .ok_or("ordinary frame was already claimed")?;
        if let Some(digest) = recipe.generated_input(self.program.overflow_checks)? {
            return Ok(Some(digest));
        }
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
    pub fn lower(&mut self, position: usize, demand: NamespaceBodyDemand) -> Result<LoweredFrame, LoweringError> {
        let PendingFrame {
            name,
            body,
            source,
            declaration,
        } = self
            .pending
            .get_mut(position)
            .ok_or("missing ordinary frame declaration")?;
        let declaration = declaration
            .take()
            .ok_or_else(|| format!("ordinary frame {name} was already claimed"))?;
        let declaration = match declaration {
            OrdinaryRecipe::Checked(declaration) => declaration,
            OrdinaryRecipe::GeneratorConstructor(constructor) => {
                return Ok((constructor?.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::BoxedFuture(export) => {
                return Ok((export.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::AsyncRunner(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
            OrdinaryRecipe::IntegerEntry(entry) => {
                return Ok((entry.lower(), Vec::new(), Vec::new(), Vec::new()));
            }
        };
        let (body, source) = (*body, *source);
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
