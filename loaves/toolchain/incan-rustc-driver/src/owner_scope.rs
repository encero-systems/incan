//! The label by which Oven finds the compiler processes of one home in the system's process list.

/// How the label starts; the rest names the scope's folder and the slot this process serves.
const LABEL: &str = "--owner-scope=";

/// The arguments without a label at their end. Windows has no other name that a starter could give a process, so it
/// is passed as a real last argument. It says nothing to the compiler; anywhere else it is an argument like others.
pub(crate) fn without_label(arguments: &[String]) -> &[String] {
    match arguments {
        [rest @ .., last] if last.starts_with(LABEL) => rest,
        _ => arguments,
    }
}
