//! Native storage for the compiler's erased callable values.

use core::fmt;
use core::marker::Tuple;
use core::ptr;

mod environment {
    /// Clone the concrete value behind an erased callable using its original layout.
    pub trait CloneEnvironment {
        /// Transfer ownership of the cloned value while leaving its type erased.
        fn clone_data(&self) -> *mut ();
    }

    impl<F: Clone> CloneEnvironment for F {
        /// Allocate exactly as boxing the original concrete value would.
        fn clone_data(&self) -> *mut () {
            Box::into_raw(Box::new(self.clone())).cast()
        }
    }
}

/// A callable that may be invoked repeatedly through shared access.
///
/// A stored callable crosses threads with the value that holds it, as any other stored value does, so its
/// environment must be `Send`, and `Sync` when it is shared. The supertraits state that contract on the erased view,
/// so a callable erased into a `Shared` view must already satisfy it.
#[rustc_paren_sugar]
pub trait Shared<Args: Tuple>: Fn<Args> + Mutable<Args> + environment::CloneEnvironment + Sync {}

impl<Args: Tuple, F: Fn<Args> + Clone + Send + Sync> Shared<Args> for F {}

/// A callable that may be invoked repeatedly through exclusive access.
#[rustc_paren_sugar]
pub trait Mutable<Args: Tuple>: FnMut<Args> + Send {}

impl<Args: Tuple, F: FnMut<Args> + Send> Mutable<Args> for F {}

/// Own an erased callable using the layout of its box. The object supplies its own invocation and drop vtables.
#[repr(transparent)]
pub struct View<D: ?Sized>(pub Box<D>);

impl<D: ?Sized + environment::CloneEnvironment> Clone for View<D> {
    /// Clone the environment while keeping the original invocation and drop implementations.
    fn clone(&self) -> Self {
        clone_view(&*self.0)
    }
}

/// Clone a borrowed erased environment into an owned view of the same callable type.
pub fn clone_view<D: ?Sized + environment::CloneEnvironment>(original: &D) -> View<D> {
    let metadata = ptr::metadata(original);
    let data = environment::CloneEnvironment::clone_data(original);
    // SAFETY: the sealed clone implementation gives ownership of a Box<F> for the same concrete F
    // as the original allocation. Its existing metadata describes that exact F, including its drop glue.
    View(unsafe { Box::from_raw(ptr::from_raw_parts_mut(data, metadata)) })
}

impl<D: ?Sized> fmt::Debug for View<D> {
    /// Describe storage without inspecting or invoking the value in it.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<callable>")
    }
}

impl<Args: Tuple, D: ?Sized + FnMut<Args>> FnOnce<Args> for View<D> {
    type Output = D::Output;

    /// Invoke once and then drop the owned environment.
    extern "rust-call" fn call_once(mut self, args: Args) -> Self::Output {
        self.0.call_mut(args)
    }
}

impl<Args: Tuple, D: ?Sized + FnMut<Args>> FnMut<Args> for View<D> {
    /// Pass exclusive authority through to the environment.
    extern "rust-call" fn call_mut(&mut self, args: Args) -> Self::Output {
        self.0.call_mut(args)
    }
}

impl<Args: Tuple, D: ?Sized + Fn<Args>> Fn<Args> for View<D> {
    /// Invoke the environment using shared access.
    extern "rust-call" fn call(&self, args: Args) -> Self::Output {
        self.0.call(args)
    }
}
