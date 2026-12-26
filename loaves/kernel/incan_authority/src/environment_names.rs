//! When two environment variable names are one variable.
//!
//! Unix compares names byte by byte. Windows finds a variable under any spelling of its name's case and keeps the
//! spelling it had first, so code that filters, merges or grants variables by name compares them as the lookup does.
//! This is the one implementation: grants decide by it, and the standard library and Oven call it.

/// Whether `a` and `b` name the same environment variable on this host.
pub fn same_environment_name(a: &str, b: &str) -> bool {
    environment_name_key(a) == environment_name_key(b)
}

/// The form of `name` that is equal for every spelling of one variable, for use in a set or a map.
///
/// Unix returns the name unchanged. Windows replaces each UTF-16 unit by its uppercase in the system's own table,
/// which is what the lookup compares. The table maps one unit to one unit in every language: `é` and `É` are one name,
/// `ß` and `SS` are two, and characters beyond the first 65,536 have no case. It is for comparing only: the program
/// sets and reads a variable by its own spelling.
pub fn environment_name_key(name: &str) -> String {
    #[cfg(not(windows))]
    {
        name.to_owned()
    }
    #[cfg(windows)]
    {
        #[link(name = "ntdll", kind = "raw-dylib")]
        unsafe extern "system" {
            /// The uppercase of one UTF-16 unit in the system's table, or the unit itself.
            fn RtlUpcaseUnicodeChar(unit: u16) -> u16;
        }
        if name.is_ascii() {
            return name.to_ascii_uppercase();
        }
        // SAFETY: the call takes and returns a plain integer.
        let units: Vec<u16> = name
            .encode_utf16()
            .map(|unit| unsafe { RtlUpcaseUnicodeChar(unit) })
            .collect();
        // The table leaves the halves of a character pair alone, so the result is as valid as the name.
        String::from_utf16_lossy(&units)
    }
}

#[cfg(test)]
mod tests {
    use super::{environment_name_key, same_environment_name};

    /// Spellings that differ in case are one variable on Windows alone; other names never are.
    #[test]
    fn a_name_is_compared_as_the_host_compares_it() {
        for (a, b) in [("Path", "PATH"), ("größe_é", "GRÖßE_É"), ("имя", "ИМЯ")] {
            assert_eq!(same_environment_name(a, b), cfg!(windows), "{a} {b}");
            assert_eq!(environment_name_key(a) == environment_name_key(b), cfg!(windows));
            assert!(same_environment_name(a, a));
        }
        for (a, b) in [("PATH", "PATHS"), ("straße", "STRASSE"), ("a_b", "a-b"), ("𐐨", "𐐀")] {
            assert!(!same_environment_name(a, b), "{a} {b}");
        }
        if cfg!(unix) {
            assert_eq!(environment_name_key("Path é"), "Path é");
        }
    }

    /// The real lookup finds a variable exactly under the names the comparison takes for the same one: for every
    /// character of one UTF-16 unit, asked under each case spelling Unicode gives it and under its key.
    #[cfg(windows)]
    #[test]
    fn the_comparison_agrees_with_the_system_lookup() -> Result<(), Box<dyn std::error::Error>> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            /// Set one variable of this process, or remove it when `value` is null; 0 on failure.
            fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
            /// Write a variable's value into `value` and return its length; 0 when there is no such variable.
            fn GetEnvironmentVariableW(name: *const u16, value: *mut u16, size: u32) -> u32;
        }
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let found = |name: &str| {
            let mut value = [0_u16; 4];
            // SAFETY: the name ends in a zero and the buffer is writable for its size.
            unsafe { GetEnvironmentVariableW(wide(name).as_ptr(), value.as_mut_ptr(), 4) == 1 }
        };
        let mut folded = 0;
        for letter in (1..=u32::from(u16::MAX)).filter_map(char::from_u32) {
            // `=` ends a name.
            if letter == '=' {
                continue;
            }
            let name = format!("incan-name-test-{letter}");
            let value = wide("x");
            // SAFETY: both texts end in a zero. The name is this test's own, and no other test reads it.
            if unsafe { SetEnvironmentVariableW(wide(&name).as_ptr(), value.as_ptr()) } == 0 {
                return Err(format!("{letter:?}: {}", std::io::Error::last_os_error()).into());
            }
            let upper: String = letter.to_uppercase().collect();
            let lower: String = letter.to_lowercase().collect();
            let key = environment_name_key(&letter.to_string());
            for other in [upper, lower, key] {
                let asked = format!("INCAN-name-test-{other}");
                assert_eq!(
                    found(&asked),
                    same_environment_name(&name, &asked),
                    "{letter:?} {other:?}"
                );
                folded += u32::from(other != letter.to_string() && found(&asked));
            }
            // SAFETY: as above; a null value removes the variable.
            unsafe { SetEnvironmentVariableW(wide(&name).as_ptr(), std::ptr::null()) };
        }
        assert!(folded > 1_000, "only {folded} spellings were folded");
        Ok(())
    }
}
