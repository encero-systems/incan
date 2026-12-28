//! Cross-target compilation (RFC 163).
//!
//! Procedural macros run on the build host under rustc's ordinary loading rules. A cross-built library can be a link
//! input of a target program, but is not an installed library supply for a compiler on another host. The first target
//! toolchain rebuilds that supply natively, so it records the macros of its own host without experimental dual loading.

use std::path::PathBuf;

/// Keep cross sessions on the ordinary host procedural-macro route, including when a forwarded option requests dual
/// loading.
pub(crate) fn configure(config: &mut rustc_interface::interface::Config) {
    config.opts.unstable_opts.dual_proc_macros = false;
}

/// Whether forwarded compiler arguments select a target other than this compiler's host.
pub(crate) fn selects_other_target(arguments: &[String]) -> bool {
    let host = rustc_session::config::host_tuple();
    let mut forwarded = arguments.iter();
    while let Some(argument) = forwarded.next() {
        let selected = match argument.strip_prefix("--target=") {
            Some(target) => Some(target.to_owned()),
            None if argument == "--target" => forwarded.next().cloned(),
            None => None,
        };
        if selected.is_some_and(|target| target != host) {
            return true;
        }
    }
    false
}

/// Whether two artifacts of one crate are a procedural macro's builds for two hosts: dynamic libraries of different
/// platforms, as a cross unit names them. Builds for two targets of one platform are not told apart this way.
pub(crate) fn host_and_target_builds(left: &std::path::Path, right: &std::path::Path) -> bool {
    let dynamic = |path: &std::path::Path| {
        path.extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| matches!(*extension, "dylib" | "so" | "dll"))
            .map(str::to_owned)
    };
    matches!((dynamic(left), dynamic(right)), (Some(one), Some(other)) if one != other)
}

/// The `--extern` arguments of a unit's crates, in their given order, once per distinct path. A procedural macro of a
/// cross build is named twice, by its host and its target build: rustc's dual loading takes from one crate name's
/// paths the build the host runs and the build the target records.
pub(crate) fn extern_arguments(externs: &[(String, PathBuf)]) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut emitted = std::collections::BTreeSet::new();
    for (name, path) in externs {
        let rendered = format!("{name}={}", path.display());
        if emitted.insert(rendered.clone()) {
            arguments.push("--extern".to_owned());
            arguments.push(rendered);
        }
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::{extern_arguments, selects_other_target};
    use std::path::PathBuf;

    /// Only a forwarded target other than the host selects a cross build.
    #[test]
    fn another_forwarded_target_selects_a_cross_build() {
        let host = rustc_session::config::host_tuple().to_owned();
        let other = if host == "x86_64-unknown-linux-gnu" {
            "aarch64-apple-darwin"
        } else {
            "x86_64-unknown-linux-gnu"
        };
        let forwarded = |target: &str| vec!["--rustc-arg".to_owned(), format!("--target={target}")];
        assert!(selects_other_target(&forwarded(other)));
        assert!(!selects_other_target(&forwarded(&host)));
        assert!(!selects_other_target(&["--library".to_owned()]));
    }

    /// Every distinct path is one exact `--extern`; a crate with a host and a target build is named by both.
    #[test]
    fn dual_builds_are_passed_as_exact_paths() {
        let externs = vec![
            ("serde".to_owned(), PathBuf::from("/units/serde/libserde.rlib")),
            ("derive".to_owned(), PathBuf::from("/host/derive/libderive.dylib")),
            ("derive".to_owned(), PathBuf::from("/target/derive/libderive.so")),
            ("serde".to_owned(), PathBuf::from("/units/serde/libserde.rlib")),
        ];
        assert_eq!(
            extern_arguments(&externs),
            [
                "--extern",
                "serde=/units/serde/libserde.rlib",
                "--extern",
                "derive=/host/derive/libderive.dylib",
                "--extern",
                "derive=/target/derive/libderive.so",
            ]
        );
    }
}
