//! Typed native projection of the checker-owned namespace. Incan owns the Crumb descriptions and row codec.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::body_ir::{IdentityScope, SharedIdentities};
use incan_semantics_core::executable_representation::ExecutableRepresentationError;
use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{CanonicalSymbolId, TraitTokenIdentity};

use crate::package_paths::PackagePathRefusal;

use crate::numeric_conversions::recorded_length;

/// Logical cells passed across the checked frontend to graph-adapter boundary. A field selector is a six-byte
/// Crumb member identity, represented as a u64 only while the native adapter carries the logical value.
#[derive(Clone, Debug, PartialEq)]
pub enum NamespaceCell {
    Text(String),
    Binary(Vec<u8>),
    Boolean(bool),
    Signed(i64),
    Unsigned(u64),
    /// The complete signed payload of a checked integer or decimal coefficient.
    WideSigned(i128),
    /// The complete payload of a checked unsigned integer.
    WideUnsigned(u128),
    Float(f64),
    None,
    Some(Box<Self>),
    List(Vec<Self>),
    Tuple(Vec<Self>),
    Map(Vec<(Self, Self)>),
    Record(Vec<(u64, Self)>),
    Variant(u64, Vec<(u64, Self)>),
}

/// Codec supplied by the native driver, whose dependency on the Incan compiler-record Loaf owns actual wire I/O.
pub trait NamespaceCrumb {
    /// Encode a projected namespace root as Crumb wire bytes.
    fn write(&self, root: NamespaceCell) -> Result<Vec<u8>, String>;
    /// Decode Crumb wire bytes into a namespace root cell.
    fn read(&self, encoded: &[u8]) -> Result<NamespaceCell, String>;
}

/// Why a checked namespace or executable value cannot be projected, written, read or installed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CheckedNamespaceError {
    /// The compiler-record Crumb codec refused the bytes or the value; the message is the codec's own.
    #[error("{0}")]
    Codec(String),
    /// A namespace cell or record does not restore to the checked value its projection expects: a cell of the
    /// wrong shape, or restored fields that disagree with their own provenance.
    #[error("{0}")]
    Restore(String),
    /// Checked values disagree with each other, with their provider, with their digest or with their provenance, so
    /// they cannot be published or installed.
    #[error("{0}")]
    Invalid(String),
    /// A restored module's executable representation fails its portable admission checks.
    #[error("{0}")]
    Representation(#[from] ExecutableRepresentationError),
    /// A package identity has no stable path, or a stored path no current declaration: the record is not stored, or
    /// not restored, and its module is checked.
    #[error("{0}")]
    PackagePath(#[from] crate::package_paths::PackagePathRefusal),
}

impl From<CheckedNamespaceError> for String {
    /// Render a checked namespace failure as the message a String-reporting compiler stage carries.
    fn from(error: CheckedNamespaceError) -> Self {
        error.to_string()
    }
}

type Cell = NamespaceCell;
pub(crate) trait Project: Sized {
    /// Represent this value as a logical namespace cell for the Crumb writer.
    fn project(&self) -> Cell;
    /// Rebuild a value from the cell `project` produced, refusing a cell of the wrong shape.
    fn restore(value: Cell) -> Result<Self, String>;
    /// Whether an optional extension has the default value and can be omitted from its record.
    fn is_empty_extension(&self) -> bool {
        false
    }
    /// Represent a slice as a list cell of its projected items; bytes override this with one binary cell.
    fn project_list(values: &[Self]) -> Cell {
        Cell::List(values.iter().map(Self::project).collect())
    }
    /// Rebuild a list from a list cell, refusing any other cell or an item of the wrong shape.
    fn restore_list(value: Cell) -> Result<Vec<Self>, String> {
        let Cell::List(items) = value else {
            return Err("expected namespace list".into());
        };
        items.into_iter().map(Self::restore).collect()
    }
}

/// Implement [`Project`] for a scalar type that is one `Cell` variant holding a clone of itself.
///
/// `scalar!(String, Text)` expands to:
///
/// ```ignore
/// impl Project for String {
///     fn project(&self) -> Cell { Cell::Text(self.clone()) }
///     fn restore(value: Cell) -> Result<Self, String> {
///         match value {
///             Cell::Text(value) => Ok(value),
///             _ => Err("expected namespace String".into()),
///         }
///     }
/// }
/// ```
///
/// The impls differ only in type and variant, so a generic impl would need a per-type `Cell` conversion trait first.
macro_rules! scalar {
    ($ty:ty, $tag:ident) => {
        impl Project for $ty {
            /// Emit the ordinary fields and the collection only when it has checked values.
            fn project(&self) -> Cell {
                Cell::$tag(self.clone())
            }
            /// Restore both authenticated shapes, using an empty collection when the extension is absent.
            fn restore(value: Cell) -> Result<Self, String> {
                match value {
                    Cell::$tag(value) => Ok(value),
                    _ => Err(concat!("expected namespace ", stringify!($ty)).into()),
                }
            }
        }
    };
}
scalar!(String, Text);
scalar!(bool, Boolean);
scalar!(i64, Signed);
scalar!(u64, Unsigned);
scalar!(f64, Float);
impl Project for i128 {
    /// Carry the exact checked bits into Crumb's signed logical integer domain.
    fn project(&self) -> Cell {
        Cell::WideSigned(*self)
    }

    /// Restore the same value whether the wire reader could hold it in a narrow cell or needed all 128 bits.
    fn restore(value: Cell) -> Result<Self, String> {
        match value {
            Cell::Signed(number) => Ok(number.into()),
            Cell::WideSigned(number) => Ok(number),
            _ => Err("expected checked signed integer".into()),
        }
    }
}
impl Project for u128 {
    /// Carry the exact checked bits into Crumb's unsigned logical integer domain.
    fn project(&self) -> Cell {
        Cell::WideUnsigned(*self)
    }

    /// Restore an unsigned integer in its complete domain.
    fn restore(value: Cell) -> Result<Self, String> {
        match value {
            Cell::Unsigned(number) => Ok(number.into()),
            Cell::WideUnsigned(number) => Ok(number),
            _ => Err("expected checked unsigned integer".into()),
        }
    }
}
impl Project for u32 {
    /// Carry the value in Crumb's 64-bit unsigned cell, which holds every `u32`.
    fn project(&self) -> Cell {
        Cell::Unsigned(u64::from(*self))
    }

    /// Restore a `u32`, refusing a cell past its range.
    fn restore(value: Cell) -> Result<Self, String> {
        u64::restore(value)?
            .try_into()
            .map_err(|_| "namespace integer exceeds u32".into())
    }
}
impl Project for usize {
    /// Carry a position or count in Crumb's 64-bit unsigned cell, which holds it as a recorded length.
    fn project(&self) -> Cell {
        Cell::Unsigned(recorded_length(*self))
    }

    /// Restore a `usize`, refusing a cell past this target's range.
    fn restore(value: Cell) -> Result<Self, String> {
        u64::restore(value)?
            .try_into()
            .map_err(|_| "namespace integer exceeds usize".into())
    }
}
impl Project for u8 {
    fn project(&self) -> Cell {
        Cell::Unsigned(u64::from(*self))
    }
    fn restore(value: Cell) -> Result<Self, String> {
        u64::restore(value)?
            .try_into()
            .map_err(|_| "namespace integer exceeds u8".into())
    }
    fn project_list(values: &[Self]) -> Cell {
        Cell::Binary(values.to_vec())
    }
    fn restore_list(value: Cell) -> Result<Vec<Self>, String> {
        match value {
            Cell::Binary(bytes) => Ok(bytes),
            _ => Err("expected namespace bytes".into()),
        }
    }
}
impl Project for [u8; 32] {
    fn project(&self) -> Cell {
        Cell::Binary(self.to_vec())
    }
    fn restore(value: Cell) -> Result<Self, String> {
        u8::restore_list(value)?
            .try_into()
            .map_err(|_| "namespace expansion identity needs 32 bytes".into())
    }
}
impl<T: Project> Project for Box<T> {
    /// Project the boxed value itself; the box leaves no trace on the wire.
    fn project(&self) -> Cell {
        (**self).project()
    }
    /// Restore the inner value and box it.
    fn restore(value: Cell) -> Result<Self, String> {
        T::restore(value).map(Box::new)
    }
}
impl<T: Project> Project for Vec<T> {
    /// An empty collection carries no extension fact.
    fn is_empty_extension(&self) -> bool {
        self.is_empty()
    }

    /// Project through the item type's `project_list`, so a byte vector becomes one binary cell.
    fn project(&self) -> Cell {
        T::project_list(self)
    }
    /// Restore through the item type's `restore_list`, the inverse of its `project_list`.
    fn restore(value: Cell) -> Result<Self, String> {
        T::restore_list(value)
    }
}
impl Project for incan_semantics_core::body_ir::CallableResultDependency {
    /// An absent extension represents an unknown dependency.
    fn is_empty_extension(&self) -> bool {
        self.is_unknown()
    }

    /// An empty list holds no proof. A one-element list carries either independence or an exact input slot.
    fn project(&self) -> Cell {
        match self {
            Self::Unknown => Cell::List(Vec::new()),
            Self::Independent => Cell::List(vec![Cell::None]),
            Self::Retains(slot) => Cell::List(vec![Some(*slot).project()]),
        }
    }

    /// Restore the single authenticated result fact, refusing a list with conflicting proofs.
    fn restore(value: Cell) -> Result<Self, String> {
        match Vec::<Option<usize>>::restore(value)?.as_slice() {
            [] => Ok(Self::Unknown),
            [None] => Ok(Self::Independent),
            [Some(slot)] => Ok(Self::Retains(*slot)),
            _ => Err("expected at most one checked callable result dependency".into()),
        }
    }
}

impl<T: Project> Project for Option<T> {
    /// Project `None` as the none cell and a present value as a some cell around its projection.
    fn project(&self) -> Cell {
        self.as_ref()
            .map_or(Cell::None, |value| Cell::Some(Box::new(value.project())))
    }
    /// Restore an option from a none or some cell, refusing any other cell.
    fn restore(value: Cell) -> Result<Self, String> {
        match value {
            Cell::None => Ok(None),
            Cell::Some(v) => T::restore(*v).map(Some),
            _ => Err("expected namespace option".into()),
        }
    }
}
/// Shared native tables use their ordinary typed field representation on the wire.
impl<T: Project> Project for std::sync::Arc<T> {
    /// Project the single shared value without copying its native table.
    fn project(&self) -> Cell {
        self.as_ref().project()
    }

    /// Allocate the checked table once for the namespace and its installed dependency interfaces.
    fn restore(value: Cell) -> Result<Self, String> {
        T::restore(value).map(std::sync::Arc::new)
    }
}
impl<A: Project, B: Project> Project for (A, B) {
    /// Project a pair as a two-item tuple cell.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![self.0.project(), self.1.project()])
    }
    /// Restore a pair from a tuple cell, refusing any other cell or an item count other than two.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Tuple(items) = value else {
            return Err("expected namespace pair".into());
        };
        let [a, b] = items.try_into().map_err(|_| "namespace pair needs two values")?;
        Ok((A::restore(a)?, B::restore(b)?))
    }
}
impl<T: Project + Ord> Project for BTreeSet<T> {
    /// Project the set as a list cell in ascending order.
    fn project(&self) -> Cell {
        Cell::List(self.iter().map(T::project).collect())
    }
    /// Restore a set from a list cell, refusing items that are not strictly ascending.
    fn restore(value: Cell) -> Result<Self, String> {
        let items = T::restore_list(value)?;
        if !items.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err("namespace set is not strictly ordered".into());
        }
        Ok(items.into_iter().collect())
    }
}
impl<K: Project + Ord, T: Project> Project for BTreeMap<K, T> {
    /// Project each key and its binding without substituting a text rendering of the key.
    fn project(&self) -> Cell {
        Cell::Map(
            self.iter()
                .map(|(key, value)| (key.project(), value.project()))
                .collect(),
        )
    }
    /// Restore the typed map and refuse duplicate keys in their semantic domain.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Map(entries) = value else {
            return Err("expected namespace map".into());
        };
        let mut result = Self::new();
        for (key, value) in entries {
            let key = K::restore(key)?;
            if result.insert(key, T::restore(value)?).is_some() {
                return Err("duplicate namespace map key".into());
            }
        }
        Ok(result)
    }
}
impl Project for IdentityScope {
    /// Encode checked and native bindings in their common, sorted nominal map form.
    fn project(&self) -> Cell {
        Cell::Map(
            self.iter()
                .map(|(name, binding)| (name.project(), binding.project()))
                .collect(),
        )
    }

    /// Admit the same flat map and duplicate-key checks used for other checked typed maps.
    fn restore(value: Cell) -> Result<Self, String> {
        BTreeMap::<String, CanonicalSymbolId>::restore(value).map(Self::from)
    }
}

impl Project for TraitTokenIdentity {
    /// Project the original canonical identity for a type token in a checked namespace.
    fn project(&self) -> Cell {
        (**self).project()
    }

    /// Restore the canonical identity through the same namespace schema.
    fn restore(value: Cell) -> Result<Self, String> {
        CanonicalSymbolId::restore(value).map(Self::from)
    }
}

/// Arrange a record's fields in the order of the `expected` member identities and return their cells. Fields may arrive
/// in any order; a field count other than `N` or a missing identity is refused.
fn read_fields<const N: usize>(fields: Vec<(u64, Cell)>, expected: [u64; N]) -> Result<[Cell; N], String> {
    let mut fields: [(u64, Cell); N] = fields.try_into().map_err(|_| "incorrect namespace field count")?;
    for (index, id) in expected.into_iter().enumerate() {
        if fields[index].0 != id {
            let remaining = index + 1;
            let offset = fields[remaining..]
                .iter()
                .position(|(candidate, _)| *candidate == id)
                .ok_or("incorrect namespace field identity")?;
            fields.swap(index, remaining + offset);
        }
    }
    Ok(fields.map(|(_, value)| value))
}

/// Implement [`Project`] for a model whose fields are each projected under a fixed member identity.
///
/// `model!(Point { x: 0x1, y: 0x2 })` expands to:
///
/// ```ignore
/// impl Project for Point {
///     fn project(&self) -> Cell {
///         let Self { x, y } = self;
///         Cell::Record(vec![(0x1, x.project()), (0x2, y.project())])
///     }
///     fn restore(value: Cell) -> Result<Self, String> {
///         let Cell::Record(fields) = value else { return Err("expected namespace model Point".into()) };
///         let [x, y] = read_fields(fields, [0x1, 0x2])?;
///         Ok(Self { x: Project::restore(x)?, y: Project::restore(y)? })
///     }
/// }
/// ```
///
/// Project named fields under their member identities and default explicitly omitted invocation fields.
macro_rules! model {
    ($ty:ty { $($f:ident : $id:expr),* $(,)? } $(default [$($omitted:ident),+])?) => {
        impl Project for $ty {
            /// Project the persisted fields while checking that every model field is accounted for.
            fn project(&self) -> Cell {
                let Self { $($f),* $($(, $omitted: _)+)? } = self;
                Cell::Record(vec![$(($id, $f.project())),*])
            }

            /// Restore the exact persisted fields and initialize the invocation-only fields to their defaults.
            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(fields) = value else {
                    return Err(concat!("expected namespace model ", stringify!($ty)).into());
                };
                let [$($f),*] = read_fields(fields, [$($id),*])?;
                Ok(Self { $($f: Project::restore($f)?),* $($(, $omitted: Default::default())+)? })
            }
        }
    };
}

/// Project the required fields and emit the collection extension only when it has checked values.
macro_rules! model_with_empty {
    ($ty:ty { $($f:ident : $id:literal),* $(,)? ; $extra:ident : $extra_id:literal $(,)? }) => {
        impl Project for $ty {
            fn project(&self) -> Cell {
                let Self { $($f),*, $extra } = self;
                let mut fields = vec![$(($id, $f.project())),*];
                if !$extra.is_empty_extension() {
                    fields.push(($extra_id, $extra.project()));
                }
                Cell::Record(fields)
            }

            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(mut fields) = value else {
                    return Err(concat!("expected namespace model ", stringify!($ty)).into());
                };
                let $extra = fields
                    .iter()
                    .position(|(id, _)| *id == $extra_id)
                    .map(|index| Project::restore(fields.swap_remove(index).1))
                    .transpose()?
                    .unwrap_or_default();
                let [$($f),*] = read_fields(fields, [$($id),*])?;
                Ok(Self { $($f: Project::restore($f)?),*, $extra })
            }
        }
    };
}
/// Implement [`Project`] for a sum type: each variant is a tagged `Cell::Variant` whose payload fields, positional
/// or named, travel under fixed member identities.
///
/// `sum!(Shape { Circle = 1 { radius: 0x1 }, Pair = 2 (left: 0x1, right: 0x2) })` expands to:
///
/// ```ignore
/// impl Project for Shape {
///     fn project(&self) -> Cell {
///         match self {
///             Self::Circle { radius } => Cell::Variant(1, vec![(0x1, radius.project())]),
///             Self::Pair(left, right) => Cell::Variant(2, vec![(0x1, left.project()), (0x2, right.project())]),
///         }
///     }
///     fn restore(value: Cell) -> Result<Self, String> {
///         let Cell::Variant(tag, fields) = value else { return Err("expected namespace sum Shape".into()) };
///         match tag {
///             1 => {
///                 let [radius] = read_fields(fields, [0x1])?;
///                 Ok(Self::Circle { radius: Project::restore(radius)? })
///             }
///             2 => {
///                 let [left, right] = read_fields(fields, [0x1, 0x2])?;
///                 Ok(Self::Pair(Project::restore(left)?, Project::restore(right)?))
///             }
///             _ => Err("unknown namespace alternative for Shape".into()),
///         }
///     }
/// }
/// ```
macro_rules! sum { ($ty:ty { $($v:ident = $tag:literal $( ( $($p:ident : $pid:literal),* ) )? $( { $($f:ident : $fid:literal),* } )? ),* $(,)? }) => {impl Project for $ty {
    /// Project the alternative as a variant cell: its tag, and its payload fields under their member identities.
    fn project(&self)->Cell { match self {$(Self::$v $( ( $($p),* ) )? $( { $($f),* } )? => Cell::Variant($tag,vec![$($(( $pid, $p.project() )),*)? $($(( $fid, $f.project() )),*)?]),)*} }
    /// Restore the alternative its variant tag names, refusing an unknown tag or a payload with the wrong fields.
    fn restore(value:Cell)->Result<Self,String>{let Cell::Variant(tag,fields)=value else{return Err(concat!("expected namespace sum ",stringify!($ty)).into())};match tag { $($tag=>{let [$($($p),*)? $($($f),*)?]=read_fields(fields,[$($($pid),*)? $($($fid),*)?])?;Ok(Self::$v $( ( $(Project::restore($p)?),* ) )? $( { $($f:Project::restore($f)?),* } )?)},)* _=>Err(concat!("unknown namespace alternative for ",stringify!($ty)).into())} }
}}; }

mod atoms;
/// Independently selected diagnostic and stored-callable facts.
pub mod auxiliary;
pub(crate) mod callable_fields;
pub(crate) mod contract_projection;
mod declarations;
mod executable;
pub mod executable_frames;
pub(crate) mod install_projection;
pub(crate) mod package_rows;
pub(crate) mod package_tables;
mod publication;
pub use atoms::{to_atom, to_cell};
pub(crate) use declarations::source_span_field_ids;
#[cfg(test)]
pub(super) use executable::verify_executable_codec;
pub use executable::{
    executable_body_value, executable_module_value, restore_executable_body_value, restore_executable_module_value,
};

impl super::CheckedNamespaceInterface {
    /// Project the checked declarations into their compiler-owned Crumb schemas.
    pub fn to_bytes(&self, codec: &impl NamespaceCrumb) -> Result<Vec<u8>, CheckedNamespaceError> {
        codec.write(self.wire_value()?).map_err(CheckedNamespaceError::Codec)
    }

    /// The complete checked value, before selecting its stored or semantic projection. Its package identities keep
    /// their spans, and its package path table is empty.
    pub fn wire_value(&self) -> Result<NamespaceCell, CheckedNamespaceError> {
        self.validate().map_err(CheckedNamespaceError::Invalid)?;
        let mut root = self.project();
        let NamespaceCell::Record(fields) = &mut root else {
            return Err(CheckedNamespaceError::Invalid("a namespace root is a record".into()));
        };
        fields.push((package_rows::PACKAGE_PATHS, NamespaceCell::List(Vec::new())));
        Ok(root)
    }

    /// Admit the bounded typed Crumb before installing any identities or checked tables in a consumer.
    pub fn from_bytes(bytes: &[u8], codec: &impl NamespaceCrumb) -> Result<Self, CheckedNamespaceError> {
        Self::from_wire_value(codec.read(bytes).map_err(CheckedNamespaceError::Codec)?)
    }

    /// Validate and hydrate an already decoded compiler-owned Crumb projection. One that names package declarations by
    /// path is refused: only a restore that resolves its paths reads it.
    pub fn from_wire_value(root: NamespaceCell) -> Result<Self, CheckedNamespaceError> {
        Self::from_stored_wire_value(root, |_| {
            Err(PackagePathRefusal::Unreadable(
                "a namespace naming package declarations by path is restored without Loaves".into(),
            ))
        })
    }

    /// The value a stored record keeps, with the libraries its package path table names: each package identity names a
    /// row of the table, which `path` fills, in place of its span. The table is written even when empty, since a stored
    /// frame describes it. Declarations of `own_package` keep their source spans and never demand dependency paths.
    pub fn stored_wire_value(
        &self,
        path: impl Fn(&CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal>,
        own_package: Option<&str>,
    ) -> Result<(NamespaceCell, BTreeSet<String>), CheckedNamespaceError> {
        self.validate().map_err(CheckedNamespaceError::Invalid)?;
        let (mut root, paths) = package_rows::project_with_package_paths(|| self.project(), path, own_package)?;
        let libraries = paths
            .iter()
            .filter_map(|path| Some(path.package()?.0.to_owned()))
            .collect::<BTreeSet<_>>();
        let NamespaceCell::Record(fields) = &mut root else {
            return Err(CheckedNamespaceError::Invalid("a namespace root is a record".into()));
        };
        fields.push((package_rows::PACKAGE_PATHS, paths.project()));
        Ok((root, libraries))
    }

    /// Restore a stored record whose package identities name rows of its package path table, each resolved by
    /// `resolve` against the library as it is now.
    pub fn from_stored_wire_value(
        root: NamespaceCell,
        resolve: impl Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal>,
    ) -> Result<Self, CheckedNamespaceError> {
        let NamespaceCell::Record(mut fields) = root else {
            return Err(CheckedNamespaceError::Restore(
                "expected namespace model CheckedNamespaceInterface".into(),
            ));
        };
        let paths = match fields.iter().position(|(id, _)| *id == package_rows::PACKAGE_PATHS) {
            Some(index) => Vec::<PackageDeclarationPath>::restore(fields.swap_remove(index).1)
                .map_err(CheckedNamespaceError::Restore)?,
            None => Vec::new(),
        };
        let value =
            package_rows::restore_with_package_paths(&paths, resolve, || restore(NamespaceCell::Record(fields)))?;
        value.validate().map_err(CheckedNamespaceError::Invalid)?;
        Ok(value)
    }
}

/// Restore a checked namespace interface from its root namespace cell.
pub(super) fn restore(value: NamespaceCell) -> Result<super::CheckedNamespaceInterface, String> {
    super::CheckedNamespaceInterface::restore(value)
}

/// Project the complete checked nominal scope, including positioned identities, for the graph scope writer.
pub fn executable_scope_value(scope: &SharedIdentities) -> NamespaceCell {
    scope.project()
}

/// Restore one authenticated nominal map as a single shared handle for its executable owners.
pub fn restore_executable_scope_value(value: NamespaceCell) -> Result<SharedIdentities, CheckedNamespaceError> {
    SharedIdentities::restore(value).map_err(CheckedNamespaceError::Restore)
}
