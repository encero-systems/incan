//! The runtime finds the caller cells the rustc driver writes into a Windows program.
//!
//! The driver writes them in `adapter/native_caller_locations.rs`, as the assembly this program repeats: the section
//! line, the 16-byte header, one 24-byte cell for each caller, the file offsets and the file names. A change there
//! belongs here too. This is a program of its own because the runtime itself permits no unsafe code.

#![cfg(all(windows, target_pointer_width = "64"))]

use std::panic::Location;

use incan_std_primitives::__private::{main_executable_base, main_executable_headers};

#[path = "../src/panic_hook/native_cells.rs"]
mod native_cells;

/// The bytes before the first cell: the witness, the table's length and the number of cells.
const HEADER_BYTES: usize = 16;

/// Write the table of one compiled crate as the driver does, with two cells of one file.
macro_rules! table {
    ($symbol:literal, $file:literal, $length:literal) => {
        std::arch::global_asm!(concat!(
            ".section .incnloc,\"dw\"\n",
            ".p2align 3\n.globl ",
            $symbol,
            "\n",
            $symbol,
            ":\n.ascii \"INCLOC01\"\n",
            ".long L",
            $symbol,
            "_end-",
            $symbol,
            "\n.long 2\n",
            ".quad L",
            $symbol,
            "_file_0\n.quad ",
            $length,
            "\n.long 3\n.long 7\n",
            ".quad L",
            $symbol,
            "_file_0\n.quad ",
            $length,
            "\n.long 40\n.long 1\n",
            ".long L",
            $symbol,
            "_file_0-",
            $symbol,
            "\n",
            ".long L",
            $symbol,
            "_file_0-",
            $symbol,
            "\n",
            "L",
            $symbol,
            "_file_0:\n.ascii \"",
            $file,
            "\"\n.byte 0\n",
            ".p2align 3\nL",
            $symbol,
            "_end:\n.text\n",
        ));
    };
}

table!("incan_test_cells_a", "<src/main.incn>", "15");
table!("incan_test_cells_b", "<src/library/other.incn>", "24");

unsafe extern "C" {
    /// The first table.
    static incan_test_cells_a: [u8; 0];
    /// The second table, as another crate of the program contributes one.
    static incan_test_cells_b: [u8; 0];
}

/// Every cell of every table lies in the section found in memory and reads as the caller location it was written for;
/// the bytes around the tables and an ordinary caller location do not.
#[test]
fn the_cells_the_driver_writes_are_found_and_read() -> Result<(), &'static str> {
    let headers = main_executable_headers().ok_or("no headers")?;
    let base = main_executable_base().ok_or("no base")?;
    let section = native_cells::live_section(headers, base).ok_or("no cell section")?;
    let tables = [&raw const incan_test_cells_a, &raw const incan_test_cells_b];
    for (table, file) in tables.into_iter().zip(["<src/main.incn>", "<src/library/other.incn>"]) {
        for (slot, position) in [(3, 7), (40, 1)].into_iter().enumerate() {
            let cell = table
                .cast::<u8>()
                .wrapping_add(HEADER_BYTES + slot * size_of::<Location>());
            assert!(native_cells::contains(section, cell.addr()));
            // SAFETY: the driver writes each cell in the layout of a caller location, checked when it compiles, and
            // the assembly above repeats it. The section stays mapped for the life of the program.
            let location = unsafe { &*cell.cast::<Location<'static>>() };
            assert_eq!(
                (location.file(), (location.line(), location.column())),
                (file, position)
            );
        }
    }
    assert!(!native_cells::contains(section, section.0 - 1));
    assert!(!native_cells::contains(section, section.0 + section.1));
    assert!(!native_cells::contains(
        section,
        std::ptr::from_ref(Location::caller()).addr()
    ));
    Ok(())
}
