//! Rust declarations for #4177 that require native associated projections and explicit lifetime binders.

use std::marker::PhantomData;

/// A Rust associated type selected by a concrete trait reference.
pub trait Payload {
    /// The projected type obligated by a later implementation.
    type Item;
}

impl Payload for i64 {
    type Item = i64;
}

impl Payload for bool {
    type Item = bool;
}

/// A marker with a written implementation only for the integer payload.
pub trait Admitted {}

impl Admitted for i64 {}

/// Check a native argument whose associated type must satisfy a marker.
pub trait Projected<T> {
    /// Return whether the admitted path was reached.
    fn verify(&self, value: T) -> bool;
}

impl<T: Payload> Projected<T> for i64
where
    T::Item: Admitted,
{
    /// Return the witness only for a payload admitted by the Rust projection.
    fn verify(&self, _value: T) -> bool {
        true
    }
}

/// An invariant pair that keeps the two region arguments distinct.
pub struct RegionPair<'left, 'right>(PhantomData<fn(&'left (), &'right ()) -> (&'left (), &'right ())>);

/// Admit a pair only when its first region outlives its second.
pub trait Ordered {
    /// Return whether the selected implementation was reached.
    fn ordered(&self) -> bool;
}

impl<'left: 'right, 'right> Ordered for RegionPair<'left, 'right> {
    /// Return the witness once the native region predicate is satisfied.
    fn ordered(&self) -> bool {
        true
    }
}

/// Construct a pair whose two slots carry the same named native region.
pub fn tied<'slot>(_value: &'slot i64) -> RegionPair<'slot, 'slot> {
    RegionPair(PhantomData)
}

/// Construct a pair whose Rust result declaration supplies no relative ordering between its two regions.
pub fn independent<'left, 'right>(_left: &'left i64, _right: &'right i64) -> RegionPair<'left, 'right> {
    RegionPair(PhantomData)
}

/// A layout whose Sized obligation comes from an associated type in a private field.
pub struct ProjectedLayout<T: Payload>(T::Item);

/// Return an inhabited closed instance of that layout.
pub fn layout() -> ProjectedLayout<i64> {
    ProjectedLayout(4)
}

/// A projected payload with a method-bearing bound, requiring its exact native owner during normalization.
pub trait Ready {
    /// Supply the concrete payload for the native projection regression.
    fn value() -> Self;
}

impl Ready for i64 {
    /// Return the fixed payload checked by the Incan consumer.
    fn value() -> Self {
        7
    }
}

/// A native generic result whose argument must be fully closed before lowering.
pub struct Envelope<T> {
    /// The projected value stored without an Incan wrapper.
    pub value: T,
}

/// Select a native output whose implementation depends on another associated output.
pub trait Emit {
    /// The closed payload argument of the result.
    type Output;
    /// Produce the native result at the implementation's selected output.
    fn emit(&self) -> Envelope<Self::Output>;
}

/// A concrete receiver whose implementation has a qualified bound subject.
pub struct ProjectionOwner<T>(PhantomData<T>);

impl<T: Payload> Emit for ProjectionOwner<T>
where
    <T as Payload>::Item: Ready,
{
    type Output = <T as Payload>::Item;

    /// Construct the result using the same projected type that authorizes this implementation.
    fn emit(&self) -> Envelope<Self::Output> {
        Envelope {
            value: <T::Item as Ready>::value(),
        }
    }
}

/// Return a closed receiver without any third-party package dependency.
pub fn projection_owner() -> ProjectionOwner<i64> {
    ProjectionOwner(PhantomData)
}
