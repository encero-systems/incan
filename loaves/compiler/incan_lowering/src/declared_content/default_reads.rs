//! Once-per-unit reads of immutable supplier occurrences, with an ordered ledger entry for every use.
//!
//! Indexed sources use their append-only unit ordinal, never a portable name shared by possible suppliers. Effective
//! applications additionally retain the checked signature, receiver closing and the native instance name minted from
//! complete type arguments and owned-callable slots. Only a uniquely selected source can enter this cache. Raw or
//! ambiguous held frames stay uncached. No pointer outlives a borrow and no payload hash is computed to find a key.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex};

use incan_mir_plan_native::SharedShape;
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParamDefault, DefaultComputation, LoafCallable, NominalDeclaration,
};

use super::{
    Kind, Source, Supplier, Taken, checked_computation, closing, closing_matches, computation_digest,
    constant_default_digest, frame_name, locked, partial_name, shape_digest,
};
use crate::program_context::ProgramContext;

/// One borrowed inline computation or one shared provider-owned computation, lent without per-use payload copies.
#[derive(Debug)]
pub(crate) enum DefaultRead<'a> {
    /// The inline declaration or exact held owner retains the payload through evaluation.
    Borrowed(&'a DefaultComputation),
    /// A selected provider payload has one shared unit owner, cloned only as an Arc handle per use.
    Shared(Arc<DefaultComputation>),
}

impl Deref for DefaultRead<'_> {
    type Target = DefaultComputation;

    /// Lend the immutable computation through either owner.
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(value) => value,
            Self::Shared(value) => value,
        }
    }
}

/// The exact source occurrence and application whose default was requested, within one immutable checked unit.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct DefaultKey {
    source: Source,
    application: String,
    signature: Option<String>,
    closing: String,
    slot: usize,
    held: bool,
}

/// An inline read stays with its checked frame; a provider payload moves into shared unit ownership once.
enum CachedComputation {
    Inline,
    Shared(Arc<DefaultComputation>),
}

/// A produced effective or source witness, with enough ownership to lend the same computation again.
struct CachedDefault {
    computation: CachedComputation,
    digest: String,
}

/// Demand-only default computations and content fingerprints; every entry dies with the unit's program owner.
#[derive(Default)]
pub(super) struct DefaultCache {
    defaults: BTreeMap<DefaultKey, CachedDefault>,
    constants: BTreeMap<(Source, usize), String>,
    witnesses: BTreeMap<(Source, Kind, usize), String>,
    shapes: BTreeMap<IncanType, String>,
    #[cfg(test)]
    work: [usize; 4],
}

/// An open method's immutable retained declaration, shared by its header and all consumers of its held defaults.
#[derive(Debug)]
pub(crate) struct HeldDefaults {
    frame: Body,
    witnesses: Mutex<BTreeMap<usize, String>>,
}

impl HeldDefaults {
    /// Retain the checked declaration view once; each slot's computation witness is produced only on demand.
    pub(crate) fn new(frame: &Body) -> Self {
        Self {
            frame: frame.declaration_view(),
            witnesses: Mutex::default(),
        }
    }

    /// Lend the declaration's local-type frame without copying its executable or default payloads per call.
    pub(crate) fn frame(&self) -> &Body {
        &self.frame
    }
}

/// Borrow an inline computation or share the already retained provider payload, copying only its fixed-size digest.
fn lend<'a>(cached: &CachedDefault, inline: &'a DefaultComputation) -> (DefaultRead<'a>, String) {
    let computation = match &cached.computation {
        CachedComputation::Inline => DefaultRead::Borrowed(inline),
        CachedComputation::Shared(value) => DefaultRead::Shared(Arc::clone(value)),
    };
    (computation, cached.digest.clone())
}

/// The default frame owned by one indexed source; other source kinds cannot supply parameter computations.
fn source_frame(context: &BodyIrModule, source: Source) -> Option<&Body> {
    match source {
        Source::Body(position) => context.bodies.get(position),
        Source::Partial(owner, preset) => context
            .nominal_declarations
            .get(owner)?
            .method_partial_defaults
            .get(preset)
            .map(|partial| partial.frame.as_ref()),
        Source::Callable(position) => context.loaf_callables.get(position)?.declaration_frame(),
        Source::Nominal(position) => context
            .nominal_declarations
            .get(position)?
            .field_default_body
            .as_deref(),
        _ => None,
    }
}

/// Select exactly one indexed current template. A generic instance retains canonical source authority but has a
/// specialized signature; partials use their explicit owner/binding route instead of this target-method lookup.
fn template<'a>(
    context: &'a BodyIrModule,
    program: &ProgramContext,
    frame: &Body,
) -> Result<Option<(Source, &'a Body)>, String> {
    // ---- Current source occurrences ----
    let mut index = locked(&program.declared.index)?;
    index.follow(context);
    let mut sources = frame_name(frame)
        .and_then(|name| index.names.get(&name))
        .cloned()
        .unwrap_or_default();
    if !frame.type_parameters.is_empty()
        && let Some(identity) = &frame.canonical
    {
        sources.extend(
            program
                .body_indices
                .positions(identity)
                .iter()
                .copied()
                .map(Source::Body),
        );
    }
    sources.sort();
    sources.dedup();

    // ---- Unique checked template ----
    let expected = closing(frame)?;
    let mut selected = sources
        .into_iter()
        .filter(|source| !matches!(source, Source::Partial(..)))
        .filter_map(|source| {
            let current = source_frame(context, source)?;
            (current.canonical == frame.canonical && closing_matches(current, &expected)).then_some((source, current))
        });
    let first = selected.next();
    Ok(if selected.next().is_none() { first } else { None })
}

/// Digest a current indexed source through the same shared read used by its actual consumers.
pub(super) fn default_digest(
    program: &ProgramContext,
    frame: &Body,
    slot: usize,
    source: Source,
) -> Result<Option<String>, String> {
    let Some(CallableParamDefault::Source(_)) = frame.params.get(slot).map(|parameter| &parameter.default) else {
        return Ok(None);
    };
    program
        .read_default(frame, slot, Some(source), matches!(source, Source::Partial(..)))
        .map(|(_, digest)| Some(digest))
}

impl ProgramContext {
    /// Read and judge one exact source/application once. Inline defaults keep borrowing; provider-owned defaults move
    /// into an Arc. A provider loan different from the inline frame needs one payload copy to join that shared owner.
    /// The cache retains only demanded defaults until the checked unit is released.
    fn read_default<'a>(
        &'a self,
        frame: &'a Body,
        slot: usize,
        source: Option<Source>,
        held: bool,
    ) -> Result<(DefaultRead<'a>, String), String> {
        // ---- Exact source/application lookup ----
        let parameter = frame.params.get(slot).ok_or("invalid Body IR default parameter slot")?;
        let inline = checked_computation(&parameter.default)?;
        let key = source
            .map(|source| {
                Ok::<_, String>(DefaultKey {
                    source,
                    application: frame.name.clone(),
                    signature: frame_name(frame),
                    closing: closing(frame)?,
                    slot,
                    held,
                })
            })
            .transpose()?;
        let mut cache = locked(&self.declared.reads)?;
        if let Some(cached) = key.as_ref().and_then(|key| cache.defaults.get(key)) {
            return Ok(lend(cached, inline));
        }

        // ---- One demand and fingerprint ----
        let computation = if held {
            Cow::Borrowed(inline)
        } else {
            #[cfg(test)]
            {
                cache.work[0] += 1;
            }
            self.recorded.source_default(frame, slot, inline)?
        };
        #[cfg(test)]
        {
            cache.work[1] += 1;
        }
        let digest = computation_digest(frame, &computation)?;
        if key.is_none() {
            let computation = match computation {
                Cow::Borrowed(value) => DefaultRead::Borrowed(value),
                Cow::Owned(value) => DefaultRead::Shared(Arc::new(value)),
            };
            return Ok((computation, digest));
        }

        // ---- Unit ownership for subsequent readers ----
        let computation = match computation {
            Cow::Borrowed(value) if std::ptr::eq(value, inline) => CachedComputation::Inline,
            value => CachedComputation::Shared(Arc::new(value.into_owned())),
        };
        let cached = CachedDefault { computation, digest };
        let result = lend(&cached, inline);
        if let Some(key) = key {
            cache.defaults.insert(key, cached);
        }
        Ok(result)
    }

    /// Take an unproven frame's actual default without caching it under a possibly shared declaration identity.
    pub(crate) fn take_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Taken<DefaultRead<'a>>, String> {
        self.take_computation(frame, slot, None, false)
    }

    /// Record the uniquely indexed source template separately from the effective closed computation. Distinct unit
    /// source ordinals never share a witness, even if their portable names or checked signatures happen to coincide.
    /// The caller supplies the indexed frame or its checked specialization; arbitrary held computations use the
    /// uncached take instead. This source/application relationship is valid only within the immutable checked unit.
    pub(crate) fn take_supplied_default<'a>(
        &'a self,
        context: &BodyIrModule,
        frame: &'a Body,
        slot: usize,
    ) -> Result<Taken<DefaultRead<'a>>, String> {
        let Some((source, template)) = template(context, self, frame)? else {
            return self.take_default(frame, slot);
        };
        let (actual, native) = self.read_default(frame, slot, Some(source), false)?;
        let (_, witness) = self.read_default(template, slot, Some(source), false)?;
        let supplier = Supplier {
            kind: Kind::Default,
            name: frame_name(template).unwrap_or_default(),
            closing: closing(template)?,
            slot,
            shape: None,
        };
        self.record_source(supplier, witness, native)?;
        Ok(Taken(actual))
    }

    /// Take an arbitrary held frame without aliasing it to a cached frame that merely has the same checked spelling.
    #[cfg(test)]
    pub(crate) fn take_held_default<'a>(
        &'a self,
        frame: &'a Body,
        slot: usize,
    ) -> Result<Taken<DefaultRead<'a>>, String> {
        self.take_computation(frame, slot, None, true)
    }

    /// Take a production open-method default from its exact shared immutable header owner, producing its witness once.
    pub(crate) fn take_held_source<'a>(
        &self,
        source: &'a HeldDefaults,
        slot: usize,
    ) -> Result<Taken<DefaultRead<'a>>, String> {
        let frame = source.frame();
        let parameter = frame.params.get(slot).ok_or("invalid held default slot")?;
        let computation = checked_computation(&parameter.default)?;
        let mut witnesses = locked(&source.witnesses)?;
        let digest = match witnesses.get(&slot) {
            Some(digest) => digest.clone(),
            None => {
                #[cfg(test)]
                {
                    locked(&self.declared.reads)?.work[1] += 1;
                }
                let digest = computation_digest(frame, computation)?;
                witnesses.insert(slot, digest.clone());
                digest
            }
        };
        let supplier = Supplier {
            kind: Kind::Default,
            name: frame_name(frame).unwrap_or_default(),
            closing: closing(frame)?,
            slot,
            shape: None,
        };
        self.record_taken(supplier, digest)?;
        Ok(Taken(DefaultRead::Borrowed(computation)))
    }

    /// Preserve the source binding of a same-owner partial while independently recording its effective application.
    /// The retained preset is held content: querying the target method's executable provider would select a different
    /// default. The caller must pass the retained preset or its checked specialization made from `template`. Missing
    /// or ambiguous source occurrences stay uncached and settlement still requires one exact witness.
    pub(crate) fn take_partial_default<'a>(
        &'a self,
        context: &BodyIrModule,
        owner: &NominalDeclaration,
        binding: &str,
        template: &Body,
        frame: &'a Body,
        slot: usize,
    ) -> Result<Taken<DefaultRead<'a>>, String> {
        // ---- The partial's declaring owner and binding ----
        let name = partial_name(owner, binding, template).unwrap_or_default();
        let sources = {
            let mut index = locked(&self.declared.index)?;
            index.follow(context);
            index.names.get(&name).cloned().unwrap_or_default()
        };
        let expected = closing(template)?;
        let mut sources = sources
            .into_iter()
            .filter(|source| source_frame(context, *source).is_some_and(|frame| closing_matches(frame, &expected)));
        let first = sources.next();
        let source = if sources.next().is_none() { first } else { None };

        // ---- Source authority and effective application stay separate ----
        let (actual, native) = self.read_default(frame, slot, source, true)?;
        let (_, witness) = self.read_default(template, slot, source, true)?;
        self.record_source(
            Supplier {
                kind: Kind::Default,
                name,
                closing: expected,
                slot,
                shape: None,
            },
            witness,
            native,
        )?;
        Ok(Taken(actual))
    }

    /// Record an actual raw computation independently of every other unproved held/source occurrence.
    fn take_computation<'a>(
        &'a self,
        frame: &'a Body,
        slot: usize,
        source: Option<Source>,
        held: bool,
    ) -> Result<Taken<DefaultRead<'a>>, String> {
        let (computation, digest) = self.read_default(frame, slot, source, held)?;
        let supplier = Supplier {
            kind: Kind::Default,
            name: frame_name(frame).unwrap_or_default(),
            closing: closing(frame)?,
            slot,
            shape: None,
        };
        self.record_taken(supplier, digest)?;
        Ok(Taken(computation))
    }

    /// Append the source/effective witness pair in use order, retaining every use even when the judgment was shared.
    fn record_source(&self, supplier: Supplier, witness: String, native: String) -> Result<(), String> {
        let ledger = self
            .declared
            .frame
            .as_ref()
            .ok_or("content of a declaration was taken outside the frame that would record it")?;
        locked(ledger)?.push((supplier, witness, native));
        Ok(())
    }

    /// Take a frameless constant under its exact indexed callable occurrence; raw unmatched callables stay uncached.
    pub(crate) fn take_constant_default<'a>(
        &self,
        context: &BodyIrModule,
        callable: &'a LoafCallable,
        slot: usize,
    ) -> Result<Taken<&'a CallableParamDefault>, String> {
        let default = callable
            .parameter_defaults
            .get(slot)
            .ok_or("missing provider default slot")?;
        let name = Supplier::declared(Kind::Default, Some(&callable.canonical), String::new(), slot).name;
        let source = {
            let mut index = locked(&self.declared.index)?;
            index.follow(context);
            index
                .names
                .get(&name)
                .into_iter()
                .flatten()
                .copied()
                .find(|source| match source {
                    Source::Callable(position) => context
                        .loaf_callables
                        .get(*position)
                        .is_some_and(|candidate| std::ptr::eq(candidate, callable)),
                    _ => false,
                })
        };
        let digest = self.constant_witness(default, slot, source)?;
        self.record_taken(
            Supplier::declared(Kind::Default, Some(&callable.canonical), String::new(), slot),
            digest,
        )?;
        Ok(Taken(default))
    }

    /// Fingerprint a frameless constant once for one immutable source slot.
    pub(super) fn constant_witness(
        &self,
        default: &CallableParamDefault,
        slot: usize,
        source: Option<Source>,
    ) -> Result<String, String> {
        let mut cache = locked(&self.declared.reads)?;
        if let Some(digest) = source.and_then(|source| cache.constants.get(&(source, slot))) {
            return Ok(digest.clone());
        }
        #[cfg(test)]
        {
            cache.work[2] += 1;
        }
        let digest = constant_default_digest(default)?;
        if let Some(source) = source {
            cache.constants.insert((source, slot), digest.clone());
        }
        Ok(digest)
    }

    /// Reuse a non-computation witness for one immutable checked source, contract, closing and selected slot.
    pub(super) fn cached_witness(
        &self,
        source: Source,
        supplier: &Supplier,
        produce: impl FnOnce() -> Result<String, String>,
    ) -> Result<String, String> {
        let key = (source, supplier.kind, supplier.slot);
        let mut cache = locked(&self.declared.reads)?;
        if let Some(digest) = cache.witnesses.get(&key) {
            return Ok(digest.clone());
        }
        #[cfg(test)]
        {
            cache.work[3] += 1;
        }
        let digest = produce()?;
        cache.witnesses.insert(key, digest.clone());
        Ok(digest)
    }

    /// Judge the stored shape once per complete closed type, sharing the existing shape allocation's lifetime.
    pub(super) fn cached_shape_witness(&self, ty: &IncanType, shape: &SharedShape) -> Result<String, String> {
        let mut cache = locked(&self.declared.reads)?;
        if let Some(digest) = cache.shapes.get(ty) {
            return Ok(digest.clone());
        }
        #[cfg(test)]
        {
            cache.work[3] += 1;
        }
        let digest = shape_digest(shape)?;
        cache.shapes.insert(ty.clone(), digest.clone());
        Ok(digest)
    }

    /// Counts source-default requests, computation fingerprints, constant fingerprints and other content fingerprints.
    #[cfg(test)]
    pub(crate) fn declared_content_work(&self) -> Result<[usize; 4], String> {
        Ok(locked(&self.declared.reads)?.work)
    }
}
