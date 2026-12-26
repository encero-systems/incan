//! The rustc arguments that send a development link through the driver's stable linker, chosen by target.
//!
//! The stable linker (`incan-link`) names every object and archive by its content before it runs the target's own
//! linker. How rustc reaches it differs by linker flavor: Darwin's `ld` is run directly, Linux links through the C
//! driver, and Windows through `link.exe` or `rust-lld`. One function per subject keeps those three in one place.

use std::path::Path;

use rustc_target::spec::{Os, Target, TargetTuple};

use super::stable_link::{NATIVE_LINKER_ARGUMENT, STORE_ARGUMENT};

/// How a target's development link reaches its native linker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkRoute {
    /// Rustc runs the stable linker in place of `ld`; it finds the SDK's `ld` itself.
    Darwin,
    /// Rustc runs the stable linker in place of the C driver, which it then runs.
    Gnu,
    /// Rustc runs the stable linker in place of `link.exe`, which it then runs.
    Msvc,
}

impl LinkRoute {
    /// The route of `target`, read from the compiler's own description of that target; `None` for a target that has
    /// no development link, whose link rustc runs as it would without one.
    pub(crate) fn of(target: &str) -> Option<Self> {
        let target = described(target)?;
        if target.is_like_darwin {
            Some(Self::Darwin)
        } else if target.is_like_msvc {
            Some(Self::Msvc)
        } else if target.os == Os::Linux {
            Some(Self::Gnu)
        } else {
            None
        }
    }

    /// The rustc arguments that run `linker` (the stable linker) for this route, with `store` as its content store
    /// and `native` as the program it runs after it. Darwin names no program: the stable linker selects the SDK's
    /// `ld`. Linux and Windows refuse a link with none, since rustc would otherwise run the stable linker as if it
    /// were the C driver or `link.exe`.
    pub(crate) fn arguments(self, linker: &Path, native: Option<&Path>, store: &Path) -> Result<Vec<String>, String> {
        let flavor = match self {
            Self::Darwin => "ld",
            Self::Gnu => "gcc",
            Self::Msvc => "msvc",
        };
        let mut arguments = vec![
            format!("-Clinker={}", linker.display()),
            format!("-Clinker-flavor={flavor}"),
        ];
        if self != Self::Darwin {
            let native = native.ok_or_else(|| match self {
                Self::Msvc => "a Windows development link has no selected linker".to_owned(),
                _ => "governed development link has no selected C driver".to_owned(),
            })?;
            arguments.push(format!("-Clink-arg={NATIVE_LINKER_ARGUMENT}{}", native.display()));
        }
        arguments.push(format!("-Clink-arg={STORE_ARGUMENT}{}", store.display()));
        Ok(arguments)
    }
}

/// Whether a development executable of `target` loads its natives from shared carriers. Windows has no run-time
/// search path written into a program, so a carrier, or the standard library's DLL, would not be found when the
/// program starts wherever it is copied to; there the natives link statically, as they do in a release build.
pub(crate) fn shares_carriers(target: &str) -> bool {
    !described(target).is_some_and(|target| target.is_like_msvc)
}

/// The compiler's own description of the built-in target `target`; `None` for a name rustc has no built-in target by
/// (a target file, or a test's stand-in), which then keeps the Unix names and arguments it had before.
pub(crate) fn described(target: &str) -> Option<Target> {
    rustc_target::spec::TARGETS
        .contains(&target)
        .then(|| Target::expect_builtin(&TargetTuple::from_tuple(target)))
}

#[cfg(test)]
mod tests {
    use super::{LinkRoute, described, shares_carriers};
    use crate::adapter::stable_link::{NATIVE_LINKER_ARGUMENT, STORE_ARGUMENT};
    use std::path::Path;

    /// Each target reaches its own linker flavor, and Windows names its linker and the store the way a link reads them.
    #[test]
    fn every_development_link_target_passes_the_store_and_its_linker() -> Result<(), String> {
        assert_eq!(LinkRoute::of("aarch64-apple-darwin"), Some(LinkRoute::Darwin));
        assert_eq!(LinkRoute::of("x86_64-unknown-linux-gnu"), Some(LinkRoute::Gnu));
        assert_eq!(LinkRoute::of("x86_64-pc-windows-msvc"), Some(LinkRoute::Msvc));
        assert_eq!(LinkRoute::of("aarch64-pc-windows-msvc"), Some(LinkRoute::Msvc));
        assert_eq!(LinkRoute::of("x86_64-pc-windows-gnu"), None);
        let linker = Path::new(r"C:\incan\bin\incan-link.exe");
        let native = Path::new(r"C:\Program Files\Microsoft Visual Studio\VC\bin\link.exe");
        let store = Path::new(r"C:\work\out\cache\objects\C\home\bakery\native-shared");
        assert_eq!(
            LinkRoute::Msvc.arguments(linker, Some(native), store)?,
            [
                format!("-Clinker={}", linker.display()),
                "-Clinker-flavor=msvc".into(),
                format!("-Clink-arg={NATIVE_LINKER_ARGUMENT}{}", native.display()),
                format!("-Clink-arg={STORE_ARGUMENT}{}", store.display()),
            ]
        );
        assert!(LinkRoute::Msvc.arguments(linker, None, store).is_err());
        assert!(LinkRoute::Gnu.arguments(linker, None, store).is_err());
        let darwin = LinkRoute::Darwin.arguments(Path::new("/l"), None, Path::new("/s"))?;
        assert_eq!(
            darwin,
            [
                "-Clinker=/l",
                "-Clinker-flavor=ld",
                &format!("-Clink-arg={STORE_ARGUMENT}/s")
            ]
        );
        Ok(())
    }

    /// Apple and Linux development executables load shared carriers; Windows ones link their natives statically.
    #[test]
    fn only_targets_with_run_paths_share_carriers() {
        assert!(shares_carriers("aarch64-apple-darwin"));
        assert!(shares_carriers("x86_64-unknown-linux-gnu"));
        assert!(!shares_carriers("x86_64-pc-windows-msvc"));
        assert!(shares_carriers("incan-test-target"));
        assert!(described("incan-test-target").is_none());
        assert!(LinkRoute::of("incan-test-target").is_none());
    }
}
