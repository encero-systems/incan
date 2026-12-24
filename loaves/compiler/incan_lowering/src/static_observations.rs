//! Lower an observation of a checked static place inside its existing storage guard.

use incan_mir_plan_native::{
    Function, Local, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
    place as plan_place,
};
use incan_semantics_core::body_ir::{
    GlobalPlace, Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem, PlaceOperand,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::computed_statics::{declared_static_guard, has_native_static_cell, initialize_module_statics, static_owner};
use crate::decls::static_slot;
use crate::frame::{Builder, place_type, read_place, temporary, terminate_call, track_rvalue_moves};
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::models::field_path;
use crate::plan_indices::plan_index;
use crate::statements::finish_return;
use crate::static_guards::GuardedReadSignature;
use crate::static_storage::{snapshot_owns, static_carrier};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// One checked comparison with a statically addressable, guarded operand and a separately evaluated input.
pub(crate) struct GuardedComparison<'a> {
    /// Exact checked field path, with an empty path observing the whole cell.
    pub(crate) place: &'a SourcePlace,
    /// Input evaluated before taking the cell's guard.
    pub(crate) other: &'a SourceOperand,
    /// Whether the source had the guarded cell on the right.
    pub(crate) reversed: bool,
}

impl<'a> GuardedComparison<'a> {
    /// Identify the checked input eligible for guarded observation.
    pub(crate) fn candidate(left: &'a SourceOperand, right: &'a SourceOperand) -> Option<Self> {
        for (selected, other, reversed) in [(left, right, false), (right, left, true)] {
            let SourceOperand::Place(read) = selected else { continue };
            let Some(global) = read.place.global() else { continue };
            if global.identity.kind != SemanticSourceTargetKind::Static
                || copies_scalar_cell(read)
                || matches!(other, SourceOperand::Place(read) if read.place.global().is_some())
                || !read.place.projection.iter().all(|step| {
                    matches!(
                        step,
                        PlaceElem::Field {
                            canonical: Some(_),
                            structural: false,
                            ..
                        }
                    )
                })
            {
                continue;
            }
            return Some(Self {
                place: &read.place,
                other,
                reversed,
            });
        }
        None
    }
}

/// Whether a read copies the whole of a scalar cell that this module or a sibling stores. Its accessor already returns
/// the value without a guard.
fn copies_scalar_cell(read: &PlaceOperand) -> bool {
    use IncanPrimitiveType::{Bool, Float, Int};

    read.fact == OwnershipFact::Copy
        && read.place.projection.is_empty()
        && read.place.global().is_some_and(|cell| {
            matches!(cell.identity.origin, SymbolOrigin::Module(_))
                && matches!(cell.ty, IncanType::Primitive(Bool | Float | Int))
        })
}

/// A checked cell and a projection that can be observed through a shared loan of that cell.
pub(crate) struct StaticObservation {
    slot: usize,
    receiver: PlanType,
    place: Place,
    pub(crate) selected: PlanType,
    initialized: bool,
}

impl StaticObservation {
    /// Identify place shapes that can be observed through a cell's structural shared loan.
    pub(crate) fn selects_place(value: &SourcePlace) -> bool {
        value
            .global()
            .is_some_and(|global| global.identity.kind == SemanticSourceTargetKind::Static)
            && !value
                .projection
                .iter()
                .any(|step| matches!(step, PlaceElem::Index(_) | PlaceElem::Slice { .. }))
    }

    /// Resolve a static place once, without initializing it or acquiring its guard. Indexed operations retain
    /// their separate collection lowering so index evaluation never runs under the guard.
    pub(crate) fn for_place(builder: &Builder, value: &SourcePlace, span: &SourceSpan) -> Result<Option<Self>, String> {
        if !Self::selects_place(value) {
            return Ok(None);
        }
        Self::for_fields(builder, value, &value.projection, span)
    }

    /// Begin an indexed observation at a static or computed constant's root. The caller evaluates dynamic indices
    /// outside the guard. A baked literal has no cell and remains an ordinary local observation.
    pub(crate) fn for_root(builder: &Builder, value: &SourcePlace, span: &SourceSpan) -> Result<Option<Self>, String> {
        if !value.global().is_some_and(|global| {
            matches!(
                global.identity.kind,
                SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
            )
        }) {
            return Ok(None);
        }
        Self::for_fields(builder, value, &[], span)
    }

    /// Select an exclusive root for a native invocation; its projections are evaluated through ordinary element loans.
    pub(crate) fn for_mut_root(
        builder: &Builder,
        value: &SourcePlace,
        span: &SourceSpan,
    ) -> Result<Option<Self>, String> {
        let Some(mut observation) = Self::for_root(builder, value, span)? else {
            return Ok(None);
        };
        observation.receiver = mutable_receiver_type(observation.selected.clone())?;
        Ok(Some(observation))
    }

    /// Initialize this root before an invocation computes defaults or acquires any of its static guards.
    /// The observation remembers that emitted initialization, so its later guard does not emit it a second time.
    pub(crate) fn initialize(&mut self, builder: &mut Builder, span: &SourceSpan) -> Result<(), String> {
        if !self.initialized {
            let owner = static_owner(&builder.program.statics[self.slot]);
            initialize_module_statics(builder, &owner, span)?;
            self.initialized = true;
        }
        Ok(())
    }

    /// Resolve only structural fields of a checked native static cell into its observer frame.
    fn for_fields(
        builder: &Builder,
        value: &SourcePlace,
        fields: &[PlaceElem],
        span: &SourceSpan,
    ) -> Result<Option<Self>, String> {
        let Some(global) = value.global() else {
            return Ok(None);
        };
        let slot = static_slot(&builder.program.statics, global)?;
        if !has_native_static_cell(&builder.program.statics[slot]) {
            return Ok(None);
        }
        Self::for_cell(builder, global, slot, fields, span).map(Some)
    }

    /// Resolve native field placement for an already selected guarded cell.
    fn for_cell(
        builder: &Builder,
        global: &GlobalPlace,
        slot: usize,
        fields: &[PlaceElem],
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let root = static_carrier(builder, global)?;
        let receiver = shared_receiver_type(root.clone())?;
        let fields = field_path(builder.tables(), root.clone(), fields, fields.len())?;
        let selected = fields.last().map_or_else(|| root.clone(), |field| field.ty.clone());
        let projection = if fields.is_empty() {
            Projection::Deref(root)
        } else {
            Projection::DerefFields(fields)
        };
        Ok(Self {
            slot,
            receiver,
            place: Place {
                local: 1,
                projection,
                span: span.clone(),
            },
            selected,
            initialized: false,
        })
    }

    /// Run one operation on the selected place. The caller evaluates inputs before locking. The helper borrows
    /// the static and returns an owned result, so the guard ends before the caller can run any further source code.
    pub(crate) fn emit(
        self,
        builder: &mut Builder,
        result: PlanType,
        inputs: Vec<(PlanType, Operand)>,
        span: &SourceSpan,
        observe: impl FnOnce(&mut Builder, Place) -> Result<Operand, String>,
    ) -> Result<Place, String> {
        self.emit_access(builder, result, inputs, false, span, observe)
    }

    /// Keep the root's exclusive guard for the complete invocation and release it before the owned result escapes.
    pub(crate) fn emit_mut(
        self,
        builder: &mut Builder,
        result: PlanType,
        inputs: Vec<(PlanType, Operand)>,
        span: &SourceSpan,
        observe: impl FnOnce(&mut Builder, Place) -> Result<Operand, String>,
    ) -> Result<Place, String> {
        self.emit_access(builder, result, inputs, true, span, observe)
    }

    /// Declare one shared or exclusive producer guard with the observer's already selected root carrier.
    fn emit_access(
        self,
        builder: &mut Builder,
        result: PlanType,
        inputs: Vec<(PlanType, Operand)>,
        mutable: bool,
        span: &SourceSpan,
        observe: impl FnOnce(&mut Builder, Place) -> Result<Operand, String>,
    ) -> Result<Place, String> {
        let signature = GuardedReadSignature::observation(
            &builder.name,
            &builder.static_helper_suffix(self.slot),
            self.receiver.clone(),
            inputs.iter().map(|(ty, _)| ty.clone()),
            result,
            span,
        );
        let callee = declared_static_guard(
            &builder.program.statics[self.slot],
            self.slot,
            signature.name.clone(),
            mutable,
        )?;
        self.emit_declared(
            builder,
            &signature,
            callee,
            inputs.into_iter().map(|(_, operand)| operand).collect(),
            span,
            observe,
        )
    }

    /// Call an observer through the ABI its declaration selected, under the static's guard.
    pub(crate) fn emit_declared(
        mut self,
        builder: &mut Builder,
        signature: &GuardedReadSignature,
        callee: incan_mir_plan_native::CalleeKind,
        inputs: Vec<Operand>,
        span: &SourceSpan,
        observe: impl FnOnce(&mut Builder, Place) -> Result<Operand, String>,
    ) -> Result<Place, String> {
        self.initialize(builder, span)?;
        let GuardedReadSignature {
            name,
            parameters,
            result,
            ..
        } = signature;
        builder.guarded_methods.insert(name.clone());
        let locals = std::iter::once(result)
            .chain(parameters.iter().map(|parameter| &parameter.ty))
            .map(|ty| Local {
                ty: ty.clone(),
                span: span.clone(),
            })
            .collect();
        let frame = SyntheticFrame {
            locals,
            parameter_count: plan_index(parameters.len()),
            file: builder.file.clone(),
            module_identity: builder.module_identity.clone(),
            unions: std::mem::take(&mut builder.unions),
            intrinsics: std::mem::take(&mut builder.intrinsics),
            name: name.clone(),
            owned: Vec::new(),
        };
        let mut observer = synthetic_builder(builder.program.clone(), frame);
        observer.new_block(span);
        let emitted = observe(&mut observer, self.place).and_then(|value| {
            track_rvalue_moves(&mut observer, &RvalueKind::Use(value.clone()));
            finish_return(&mut observer, value, span)
        });
        builder.unions = std::mem::take(&mut observer.unions);
        builder.adopt_carriers(&mut observer);
        emitted?;
        builder.externals.append(&mut observer.externals);
        builder.synthesized.append(&mut observer.synthesized);
        builder.guarded_methods.append(&mut observer.guarded_methods);
        builder.synthesized.push(Function::new(
            name.clone(),
            parameters.clone(),
            result.clone(),
            observer.locals,
            observer.blocks,
            span.clone(),
        ));
        let output = temporary(builder, result.clone(), span);
        terminate_call(builder, callee, inputs, output.clone(), span);
        if snapshot_owns(result) {
            builder.owned.push(output.local);
        }
        Ok(output)
    }
}

/// The first ordinary argument borrows storage from the caller for the duration of a guarded observation.
pub(crate) fn observed_argument(span: &SourceSpan) -> Place {
    plan_place(2, span)
}

/// Borrow an observed place exactly once to pass it to a read-only native operation.
pub(crate) fn borrow_observed_place(
    builder: &mut Builder,
    source: Place,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let reference = shared_receiver_type(place_type(&builder.locals, &source))?;
    let target = temporary(builder, reference, span);
    builder.emit(plan_assign(target.clone(), RvalueKind::Borrow(source), span));
    Ok(read_place(target, false, span))
}
