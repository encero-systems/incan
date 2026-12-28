//! Names of the fixed, compiler-owned RFC 104 host declarations.

use super::{STDLIB_NAMESPACES, STDLIB_ROOT, STDLIB_RUNTIME};

/// Reserved policy-path root for capabilities declared by the bundled runtime.
pub const HOST_CAPABILITY_NAMESPACE: &str = "host";

/// A checked declaration from the bundled host capability namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCapability {
    /// Read a process environment key.
    EnvironmentRead,
    /// Read a filesystem path.
    FileRead,
    /// Change a filesystem path.
    FileWrite,
    /// Start an executable.
    ProcessSpawn,
    /// Send an outbound HTTP request.
    HttpRequest,
    /// Read a clock.
    ClockRead,
    /// Draw from the host random source.
    Random,
    /// Invoke a named model.
    ModelInvoke,
    /// Invoke a named tool.
    ToolInvoke,
}

impl HostCapability {
    /// Identify a bundled declaration after the checker has proved its package and source module.
    pub fn from_declaration(package: &str, module: &[String], name: &str) -> Option<Self> {
        let owner = STDLIB_NAMESPACES
            .iter()
            .find(|module| module.name == STDLIB_RUNTIME)?
            .package?;
        if package != owner {
            return None;
        }
        let module = match module {
            [std, rest @ ..] if std == STDLIB_ROOT => rest,
            _ => module,
        };
        match module {
            [runtime, host] if runtime == STDLIB_RUNTIME && host == HOST_CAPABILITY_NAMESPACE && name == "random" => {
                Some(Self::Random)
            }
            [runtime, host, group] if runtime == STDLIB_RUNTIME && host == HOST_CAPABILITY_NAMESPACE => {
                match (group.as_str(), name) {
                    ("env", "read") => Some(Self::EnvironmentRead),
                    ("fs", "read") => Some(Self::FileRead),
                    ("fs", "write") => Some(Self::FileWrite),
                    ("process", "spawn") => Some(Self::ProcessSpawn),
                    ("http", "request") => Some(Self::HttpRequest),
                    ("clock", "read") => Some(Self::ClockRead),
                    ("model", "invoke") => Some(Self::ModelInvoke),
                    ("tool", "invoke") => Some(Self::ToolInvoke),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The reserved spelling accepted by a launch policy.
    pub const fn policy_path(self) -> &'static str {
        match self {
            Self::EnvironmentRead => "host.env.read",
            Self::FileRead => "host.fs.read",
            Self::FileWrite => "host.fs.write",
            Self::ProcessSpawn => "host.process.spawn",
            Self::HttpRequest => "host.http.request",
            Self::ClockRead => "host.clock.read",
            Self::Random => "host.random",
            Self::ModelInvoke => "host.model.invoke",
            Self::ToolInvoke => "host.tool.invoke",
        }
    }

    /// Whether this declaration's string scope matches a physical filesystem object.
    pub const fn is_physical_scope(self, dimension: &str) -> bool {
        match self {
            Self::FileRead | Self::FileWrite => matches!(dimension.as_bytes(), b"path"),
            Self::ProcessSpawn => matches!(dimension.as_bytes(), b"executable"),
            _ => false,
        }
    }
}
