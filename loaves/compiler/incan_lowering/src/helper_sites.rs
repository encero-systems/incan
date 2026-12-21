//! Identities for helpers synthesized at checked Body IR sites.

use std::fmt::Write as _;

use internal_models_native::namespace_nominal_records::ClosureBranch;
use internal_models_native::namespace_operation_sites::{LexicalComponent, OperationInput};

use crate::computed_statics::static_binding_suffix;
use crate::frame::Builder;

/// A checked position within the frame or enclosing statement. Indices address the original checked lists,
/// including entries lowering skips. Each nested list has a separate role.
#[derive(Clone, Copy)]
pub(crate) enum HelperSite {
    Statement(usize),
    Then,
    Else,
    Block,
    MatchArm(usize),
    RaceArm(usize),
    MatchGuard,
    ArmResult,
    Input(usize),
    CallInput(usize),
    FormatPart(usize),
    CollectionElement {
        local: usize,
        entry: usize,
        input: usize,
    },
    CollectionWrite(usize),
    Store(usize),
    Mutation {
        line: i64,
        column: i64,
        input: usize,
    },
    ReturnValue(usize),
    BinaryScalarInputs,
    ScalarInput(OperationInput),
    /// An admitted scalar index and the exact checked receiver and access it supplies.
    IndexInput(
        OperationInput,
        incan_semantics_core::body_ir::LocalId,
        incan_semantics_core::body_ir::OwnershipFact,
    ),
    Default(usize),
    Variant(usize),
}

impl HelperSite {
    /// Identify boundaries whose checked storage names their pointer adapters independently of other helpers.
    fn names_pointer_storage(self) -> bool {
        matches!(
            self,
            Self::CollectionElement { .. }
                | Self::CollectionWrite(_)
                | Self::Store(_)
                | Self::Mutation { .. }
                | Self::ReturnValue(_)
        )
    }

    /// Name a mutation input by the source position retained by its checked declaration.
    pub(crate) fn mutation(span: &incan_mir_plan_native::SourceSpan, input: usize) -> Self {
        Self::Mutation {
            line: span.line,
            column: span.column,
            input,
        }
    }

    /// Encode the typed path component as part of a native identifier.
    fn append(self, name: &mut String) {
        let _ = match self {
            Self::Statement(index) => write!(name, "_s{index}"),
            Self::Then => write!(name, "_then"),
            Self::Else => write!(name, "_else"),
            Self::Block
            | Self::ArmResult
            | Self::FormatPart(_)
            | Self::BinaryScalarInputs
            | Self::ScalarInput(_)
            | Self::IndexInput(..) => Ok(()),
            Self::MatchArm(index) => write!(name, "_m{index}"),
            Self::RaceArm(index) => write!(name, "_r{index}"),
            Self::MatchGuard => write!(name, "_guard"),
            Self::Input(index) | Self::CallInput(index) => write!(name, "_a{index}"),
            Self::CollectionElement { local, entry, input } => write!(name, "_collection{local}_e{entry}_a{input}"),
            Self::CollectionWrite(local) => write!(name, "_collection{local}_write"),
            Self::Store(local) => write!(name, "_store{local}"),
            Self::Mutation { line, column, input } => write!(name, "_write{line}_{column}_a{input}"),
            Self::ReturnValue(local) => write!(name, "_return{local}"),
            Self::Default(index) => write!(name, "_d{index}"),
            Self::Variant(index) => write!(name, "_v{index}"),
        };
    }

    /// Select only the structural components shared with the checked operation projection.
    fn lexical(self) -> Option<LexicalComponent> {
        Some(match self {
            Self::Statement(position) => LexicalComponent::Statement(position),
            Self::Then => LexicalComponent::Then,
            Self::Else => LexicalComponent::Else,
            Self::Block => LexicalComponent::Block,
            Self::MatchArm(arm) => LexicalComponent::MatchArm(arm),
            Self::MatchGuard => LexicalComponent::Guard,
            Self::ArmResult => LexicalComponent::ArmResult,
            Self::RaceArm(arm) => LexicalComponent::RaceArm(arm),
            Self::Default(slot) => LexicalComponent::Default(slot),
            _ => return None,
        })
    }

    /// Name a checked literal closure through the same lexical path used by native emission.
    pub(crate) fn closure_suffix(branches: &[ClosureBranch], position: usize) -> String {
        let mut suffix = String::new();
        for branch in branches {
            Self::Statement(branch.statement).append(&mut suffix);
            let (region, nested) = LexicalComponent::from_closure_region(branch.region);
            match region {
                LexicalComponent::Then => Self::Then.append(&mut suffix),
                LexicalComponent::Else => Self::Else.append(&mut suffix),
                LexicalComponent::MatchArm(arm) => Self::MatchArm(arm).append(&mut suffix),
                _ => {}
            }
            if nested == Some(LexicalComponent::Guard) {
                Self::MatchGuard.append(&mut suffix);
            }
        }
        Self::Statement(position).append(&mut suffix);
        suffix
    }

    /// Name a helper belonging to one direct statement, before its enclosing frame emits native storage.
    pub(crate) fn suffix(self) -> String {
        let mut suffix = String::new();
        self.append(&mut suffix);
        suffix
    }
}

impl Builder {
    /// Lend the position of a copied static or indexed value while the original assignment or return materializes it.
    ///
    /// An index of a local the declaration read as a whole scalar list takes the declared index route, and a missing
    /// recipe there is refused. A closed instance decides with its template's types, as its shared declaration did.
    pub(crate) fn at_value_input<T>(
        &mut self,
        input: OperationInput,
        operand: &incan_semantics_core::body_ir::Operand,
        emit: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.operation_cursor.is_some()
            && let Some((local, fact)) = crate::frame_sequence_reads::checked_scalar_list_index(operand, |local| {
                self.declared_scalar_lists.contains(&local)
            })
        {
            return self.at_helper_site(HelperSite::IndexInput(input, local, fact), emit);
        }
        self.at_scalar_input(input, operand, emit)
    }

    /// Read the current index position without projecting into a key evaluation or a nested source scope.
    pub(crate) fn index_input(
        &self,
        receiver: incan_semantics_core::body_ir::LocalId,
        access: incan_semantics_core::body_ir::OwnershipFact,
    ) -> Option<OperationInput> {
        self.helper_sites
            .iter()
            .rev()
            .take_while(|site| site.lexical().is_none() && !matches!(site, HelperSite::Input(_)))
            .find_map(|site| match site {
                HelperSite::IndexInput(input, local, fact) if *local == receiver && *fact == access => Some(*input),
                _ => None,
            })
    }

    /// Identify an original binary statement with positioned scalar reads.
    pub(crate) fn has_binary_scalar_inputs(&self) -> bool {
        self.helper_sites
            .iter()
            .rev()
            .take_while(|site| site.lexical().is_none())
            .any(|site| matches!(site, HelperSite::BinaryScalarInputs))
    }

    /// Determine whether this expression is bound directly in the authored frame's statement list.
    pub(crate) fn at_direct_checked_statement(&self) -> bool {
        let mut sites = self.helper_sites.iter().filter_map(|site| site.lexical());
        matches!(sites.next(), Some(LexicalComponent::Statement(_))) && sites.next().is_none()
    }

    /// Lend the written scalar input position while its checked source place is materialized.
    pub(crate) fn at_scalar_input<T>(
        &mut self,
        input: OperationInput,
        operand: &incan_semantics_core::body_ir::Operand,
        emit: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.operation_cursor.is_some() && crate::frame_static_access::checked_scalar_read(operand).is_some() {
            self.at_helper_site(HelperSite::ScalarInput(input), emit)
        } else {
            emit(self)
        }
    }

    /// Read the scalar input marker from the current checked statement, across native-only helper positions.
    pub(crate) fn scalar_input(&self) -> Option<OperationInput> {
        self.helper_sites
            .iter()
            .rev()
            .take_while(|site| site.lexical().is_none())
            .find_map(|site| match site {
                HelperSite::ScalarInput(input) => Some(*input),
                _ => None,
            })
    }

    /// Associate a nested computation with its checked position, restoring the enclosing position on refusal as well.
    pub(crate) fn at_helper_site<T>(
        &mut self,
        site: HelperSite,
        emit: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.helper_sites.push(site);
        let parent = self
            .operation_cursor
            .as_mut()
            .and_then(|cursor| site.lexical().map(|component| cursor.enter(component)));
        let result = emit(self);
        if let Some(parent) = parent
            && let Some(cursor) = &mut self.operation_cursor
        {
            cursor.leave(parent);
        }
        self.helper_sites.pop();
        result
    }

    /// Require the declared native operation before emission creates any operand, effect, or temporary for it.
    pub(crate) fn require_operation(
        &self,
        input: OperationInput,
    ) -> Result<crate::operation_cursor::OperationClaim, String> {
        self.operation_cursor
            .as_ref()
            .and_then(|cursor| cursor.claim(input))
            .ok_or_else(|| self.missing_recipe(format_args!("input {input:?}")))
    }

    /// Name the frame and lexical position where an emitted operation found no declared recipe.
    pub(crate) fn missing_recipe(&self, operation: std::fmt::Arguments<'_>) -> String {
        let path: Vec<_> = self.helper_sites.iter().filter_map(|site| site.lexical()).collect();
        format!(
            "missing native operation recipe for {} at {path:?} {operation}",
            self.name
        )
    }

    /// Identify a direct call argument without using its source byte offset or a generated helper name.
    pub(crate) fn checked_call_input(&self) -> Option<OperationInput> {
        match self.helper_sites.last() {
            Some(HelperSite::CallInput(slot)) => Some(OperationInput::BoundParameter(*slot)),
            _ => None,
        }
    }

    /// Borrow the formatter selected for the nearest active interpolation part.
    pub(crate) fn checked_format_part(&self) -> Option<crate::operation_cursor::OperationClaim> {
        let HelperSite::FormatPart(position) = self.helper_sites.last()? else {
            return None;
        };
        self.operation_cursor
            .as_ref()?
            .claim(OperationInput::FormatPart(*position))
    }

    /// Borrow the already placed helper ABI named by the selected operation, without constructing its body.
    pub(crate) fn recipe_helper(
        &self,
        effects: &[incan_mir_plan_native::operation_recipe::OperationEffect],
        effect: usize,
    ) -> Result<std::sync::Arc<crate::closure_evaluator::LiftedDeclaration>, String> {
        use incan_mir_plan_native::operation_recipe::OperationEffect;
        let Some(OperationEffect::Helper { position, .. }) = effects.get(effect) else {
            return Err("native operation recipe expected a declared helper effect".into());
        };
        self.operation_helpers
            .as_ref()
            .and_then(|helpers| helpers.get(position))
            .cloned()
            .ok_or_else(|| "native operation helper is absent from the declared owner".into())
    }

    /// Borrow a helper declared for this frame by its checked name, when the frame was lowered from a declaration.
    pub(crate) fn declared_helper(&self, name: &str) -> Option<&crate::closure_evaluator::LiftedDeclaration> {
        self.operation_helpers
            .as_deref()?
            .values()
            .map(|helper| helper.as_ref())
            .find(|helper| helper.signature().name == name)
    }

    /// Name a helper by its owner, role and checked position. Native block or local allocation and the order in which
    /// other helpers are requested cannot change the name. An empty path denotes a synthetic frame's own operation.
    pub(crate) fn helper_site_suffix(&self) -> String {
        let sites = self
            .helper_sites
            .iter()
            .copied()
            .filter(|site| !site.names_pointer_storage());
        Self::format_helper_sites(sites)
    }

    /// Use the selected storage boundary for its forwarding pair, retaining any nested variant or field path.
    pub(crate) fn pointer_helper_site_suffix(&self) -> String {
        if let Some(position) = self.helper_sites.iter().rposition(|site| site.names_pointer_storage()) {
            return Self::format_helper_sites(self.helper_sites[position..].iter().copied());
        }
        self.helper_site_suffix()
    }

    /// Encode the checked path components without using native local or block positions.
    fn format_helper_sites(sites: impl Iterator<Item = HelperSite>) -> String {
        let mut suffix = String::new();
        for site in sites {
            site.append(&mut suffix);
        }
        if suffix.is_empty() {
            suffix.push_str("_entry");
        }
        suffix
    }

    /// Identify a static helper's checked target independently of the unit's joined cell index.
    pub(crate) fn static_helper_suffix(&self, slot: usize) -> String {
        format!("{}{}", self.static_binding(slot), self.helper_site_suffix())
    }

    /// Identify a static helper that every input of one checked statement shares, such as the copier of one field.
    /// Its declaration knows the statement but not the input, so the input's position is left out.
    pub(crate) fn static_statement_suffix(&self, slot: usize) -> String {
        let statement = self
            .helper_sites
            .iter()
            .copied()
            .filter(|site| site.lexical().is_some());
        format!("{}{}", self.static_binding(slot), Self::format_helper_sites(statement))
    }

    /// Name a static by its checked storage and the decorated binding that owns it.
    fn static_binding(&self, slot: usize) -> String {
        static_binding_suffix(&self.program.statics[slot], &self.program.decorated_bindings)
    }
}
