//! The development linker: gives each object and archive input a content-derived path, then runs `ld`. In plan mode
//! (`--incan-link-plan`) it records the link of a target whose host links instead, and links nothing.
//!
//! A small program of its own, installed beside the driver and never relinked per edit: a development link starts it
//! instead of the driver, so it pays neither the driver's start nor the first-run check of a new executable.
#![deny(clippy::unwrap_used, clippy::expect_used)]

#[path = "adapter/link_plan.rs"]
mod link_plan;
#[path = "adapter/stable_link.rs"]
mod stable_link;

use std::process::ExitCode;

/// Rewrite the link inputs and run `ld`, preserving its status; a failure before `ld` reports itself and exits 1. A
/// plan-mode link records its plan beside the output and exits 0, or reports why it cannot and exits 1.
fn main() -> ExitCode {
    if let Err(error) = incan_driver::invocation_trace::initialize() {
        eprintln!("incan-link: {error}");
        return ExitCode::from(1);
    }
    let arguments = match stable_link::received(std::env::args().skip(1).collect()) {
        Ok(arguments) => arguments,
        Err(error) => {
            eprintln!("incan-link: cannot read the link's arguments: {error}");
            return ExitCode::from(1);
        }
    };
    match link_plan::requested(&arguments) {
        Ok(false) => {}
        Ok(true) => match link_plan::record(&arguments) {
            Ok(_) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("incan-link: cannot record the link plan: {error}");
                return ExitCode::from(1);
            }
        },
        Err(error) => {
            eprintln!("incan-link: cannot read the link's arguments: {error}");
            return ExitCode::from(1);
        }
    }
    match stable_link::run(&arguments) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1).max(1)),
        Err(error) => {
            eprintln!("incan-link: {error}");
            ExitCode::from(1)
        }
    }
}
