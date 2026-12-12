use proc_macro::TokenStream;
use std::io;
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

/// Read an explicit compiler input without using rustc's dependency tracking.
#[proc_macro]
pub fn read_value(_: TokenStream) -> TokenStream {
    let owner = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let path = owner.join("value.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    text.parse().unwrap_or_else(|error| panic!("{error}"))
}

/// Require the host to refuse Internet and Unix connects and a file outside the consuming unit.
#[proc_macro]
pub fn restricted(_: TokenStream) -> TokenStream {
    let owner = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let input = owner.join("value.txt");
    let request = std::fs::read_to_string(&input).unwrap_or_else(|error| panic!("{}: {error}", input.display()));
    if let Some(directory) = request.trim().strip_prefix("directory:") {
        match std::fs::read_dir(directory) {
            Ok(_) => panic!("{directory}: read succeeded"),
            Err(error) => panic!("{directory}: {error}"),
        }
    }
    let home = owner.join("../fixture-home/profile.txt");
    assert!(matches!(std::fs::read_to_string(home), Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    assert!(matches!(TcpStream::connect("127.0.0.1:9"), Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    let endpoint = if cfg!(target_os = "macos") {
        "/var/run/syslog"
    } else {
        "ipc.sock"
    };
    assert!(matches!(UnixStream::connect(endpoint), Err(error)
        if error.kind() == io::ErrorKind::PermissionDenied));
    "41".parse().unwrap_or_else(|error| panic!("{error}"))
}
