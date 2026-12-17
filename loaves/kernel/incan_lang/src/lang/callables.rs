//! The canonical callable capability and its migration diagnostics.

/// The source declaration shared by all packages.
pub const NAME: &str = "Callable";

/// The method the checker derives from the callable's signature.
pub const METHOD_NAME: &str = "__call__";

/// The standard module that declares the capability.
pub const MODULE_PATH: &[&str] = &["std", "traits", "callable"];

/// The package that publishes the standard callable declaration. Its identity is part of the installed native
/// generation, so the compiler recognizes the declaration only from this package.
pub const PACKAGE: &str = super::stdlib::STDLIB_PRIMITIVES_LOAF;

/// Internal type constructor for the result of an open callable marker. Its sole argument is the checked callable
/// type, whose retained signature supplies the result when the enclosing function or method is instantiated.
pub const RESULT_PROJECTION: &str = "<callable-result>";

/// Internal result constructor distinguishing an async signature from a synchronous function returning an awaitable.
/// Its argument is the source payload. Native invocation constructs the future that carries that payload.
pub const ASYNC_OUTPUT: &str = "<async-output>";

/// Internal type constructor for the signature component of an open checked callable.
pub const SIGNATURE_PROJECTION: &str = "<callable-signature>";

/// Internal type constructor for the argument model of an open checked callable.
pub const ARGUMENTS_PROJECTION: &str = "<callable-arguments>";

/// Return the former input count of a retired source name, for migration diagnostics only.
pub fn retired_arity(name: &str) -> Option<usize> {
    match name {
        "Callable0" => Some(0),
        "Callable1" => Some(1),
        "Callable2" => Some(2),
        _ => None,
    }
}

/// Identify the standard declaration's module path.
pub fn module_path_matches(path: &[String]) -> bool {
    path.iter().map(String::as_str).eq(MODULE_PATH.iter().copied())
}

/// Surface parameter kind.
///
/// Rest parameters use the annotated element/value type at the source level, but downstream semantic layers bind the
/// local variable as the explicit container type described by RFC 038.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ParamKind {
    /// Ordinary fixed-arity parameter: `name: T`.
    Normal,
    /// Positional rest capture: `*name: T`, bound inside the function as `List[T]`.
    RestPositional,
    /// Keyword rest capture: `**name: T`, bound inside the function as `Dict[str, T]`.
    RestKeyword,
    /// A fixed parameter supplied by position, before `/`.
    PositionalOnly,
    /// A fixed parameter supplied by keyword, after `*` or `*args`.
    KeywordOnly,
}

impl ParamKind {
    /// Fixed slots bind one argument and may have an omission contract.
    pub fn is_fixed(self) -> bool {
        matches!(self, Self::Normal | Self::PositionalOnly | Self::KeywordOnly)
    }

    /// Whether this fixed slot is part of the positional argument sequence.
    pub fn accepts_position(self) -> bool {
        matches!(self, Self::Normal | Self::PositionalOnly)
    }

    /// Whether this fixed slot can be addressed by its declaration name.
    pub fn accepts_keyword(self) -> bool {
        matches!(self, Self::Normal | Self::KeywordOnly)
    }

    /// A named-only group uses a bare star unless a preceding positional rest slot already opened it.
    pub fn starts_bare_keyword_group(self, previous: Option<Self>) -> bool {
        self == Self::KeywordOnly && !matches!(previous, Some(Self::KeywordOnly | Self::RestPositional))
    }

    /// Return the written prefix shared by function declarations and function signatures.
    pub fn rest_prefix(self) -> &'static str {
        match self {
            Self::Normal | Self::PositionalOnly | Self::KeywordOnly => "",
            Self::RestPositional => "*",
            Self::RestKeyword => "**",
        }
    }
}

/// The checked source facts that determine slot routing independently of type storage.
pub trait SlotShape {
    /// A slot's role in the caller-facing signature.
    fn kind(&self) -> ParamKind;
    /// A name retained for argument models, including labels on positional-only parameters.
    fn keyword_or_label(&self) -> Option<&str>;
    /// Whether a caller may leave a fixed slot absent.
    fn omittable(&self) -> bool;
}

/// Map each caller slot to a slot of the supplied callable. Several positional slots can select a single rest pack.
/// The returned map preserves caller order; the adapter assembles it into the supplier's declaration order.
pub fn callable_slot_projection(supplied: &[impl SlotShape], required: &[impl SlotShape]) -> Option<Vec<usize>> {
    let mut fixed_positions = supplied
        .iter()
        .enumerate()
        .filter(|(_, param)| param.kind().accepts_position());
    let rest_positional = supplied
        .iter()
        .position(|param| param.kind() == ParamKind::RestPositional);
    let rest_keyword = supplied.iter().position(|param| param.kind() == ParamKind::RestKeyword);
    let open_keywords = required.iter().any(|slot| slot.kind() == ParamKind::RestKeyword);
    let mut bound = vec![false; supplied.len()];
    let mut projection = Vec::with_capacity(required.len());
    for expected in required {
        let slot = match expected.kind() {
            ParamKind::Normal | ParamKind::PositionalOnly => {
                fixed_positions.next().map(|(index, _)| index).or(rest_positional)?
            }
            ParamKind::KeywordOnly => supplied.iter().position(|actual| {
                actual.kind().accepts_keyword()
                    && actual.keyword_or_label().is_some()
                    && actual.keyword_or_label() == expected.keyword_or_label()
            })?,
            ParamKind::RestPositional if fixed_positions.next().is_none() => rest_positional?,
            ParamKind::RestPositional => return None,
            ParamKind::RestKeyword => rest_keyword?,
        };
        let actual = &supplied[slot];
        if expected.kind().is_fixed() {
            let keyword = expected
                .keyword_or_label()
                .filter(|_| expected.kind().accepts_keyword());
            if let Some(name) = keyword {
                if !actual.kind().accepts_keyword() || actual.keyword_or_label() != Some(name) {
                    return None;
                }
            } else if open_keywords && actual.kind().accepts_keyword() && actual.keyword_or_label().is_some() {
                return None;
            }
            if expected.omittable() && !actual.omittable() {
                return None;
            }
        }
        if actual.kind().is_fixed() && bound[slot] {
            return None;
        }
        bound[slot] = true;
        projection.push(slot);
    }
    if supplied
        .iter()
        .zip(bound)
        .any(|(param, bound)| !bound && param.kind().is_fixed() && !param.omittable())
    {
        return None;
    }
    Some(projection)
}
