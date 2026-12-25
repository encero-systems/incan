//! Package declarations named by stable paths: a checker writes the path of each package declaration it reached, and a
//! Loaf index resolves a path to the identity its library declares now.

mod interfaces;
mod member_signatures;
mod resolve;
mod write;

pub use interfaces::{PackageInterface, PackageInterfaces, package_interfaces, package_interfaces_current};
pub use resolve::PackagePathRefusal;
pub use write::{PackagePathBook, PackagePathWriter};
pub use crate::typechecker::{PackageRows, ResolvedRows, current_identity, stored_identity};
