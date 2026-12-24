//! Target-aware Clang verification for the bounded checked C binding foundation.
//!
//! The frontend owns C binding semantics. This module deliberately receives only a checked descriptor and renders a
//! non-executable C translation unit for one selected target. It never reads headers to discover symbols, guesses a
//! signature, or searches the host for a matching library.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use incan_frontend::typechecker::{CBindingDescriptor, CBindingEnum, CBindingStruct, CBindingType};
use incan_lang::lang::c_abi::ScalarTypeId;

use super::c_abi_capabilities::{
    SelectedCapability, require, selected_android_platform, selected_toolchain, selected_windows_sdk,
};
use crate::unit::UnitCAbiTarget;

type EnumValueProbeRequest = (String, String, String);

/// The Clang and declared target triple of the Windows x86-64 ABI.
const WINDOWS_TRIPLE: &str = "x86_64-pc-windows-msvc";

/// The most signatures one symbol's Windows probe spells: each 32-bit position has two spellings there, so a symbol
/// with more than ten of them is refused rather than probed with thousands of alternatives.
const MAX_SIGNATURE_SPELLINGS: usize = 1024;

/// A Clang-compatible target supplied by the checked C foundation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CAbiTarget {
    /// GNU-compatible Linux x86-64 ABI.
    LinuxX86_64,
    /// Windows x86-64 ABI of the Microsoft C runtime.
    WindowsX86_64,
    /// Apple arm64 ABI.
    MacosArm64,
    /// Android arm64 ABI with its NDK API level.
    AndroidArm64 {
        /// Android API level selected for the Clang target triple.
        api_level: u32,
    },
    /// iOS arm64 ABI with its minimum deployment target and device/simulator SDK selection.
    IosArm64 {
        /// Minimum iOS version selected for the Clang target triple.
        deployment_target: String,
        /// Whether verification targets the simulator ABI rather than a physical device ABI.
        simulator: bool,
    },
}

impl CAbiTarget {
    /// Stable target triple passed to Clang.
    pub fn triple(&self) -> String {
        match self {
            Self::LinuxX86_64 => "x86_64-unknown-linux-gnu".to_string(),
            Self::WindowsX86_64 => WINDOWS_TRIPLE.to_string(),
            Self::MacosArm64 => "arm64-apple-macos11".to_string(),
            Self::AndroidArm64 { api_level } => format!("aarch64-linux-android{api_level}"),
            Self::IosArm64 {
                deployment_target,
                simulator: false,
            } => format!("arm64-apple-ios{deployment_target}"),
            Self::IosArm64 {
                deployment_target,
                simulator: true,
            } => format!("arm64-apple-ios{deployment_target}-simulator"),
        }
    }

    /// Target that matches the compiler host running this invocation.
    pub fn host() -> Option<Self> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            return Some(Self::MacosArm64);
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            return Some(Self::LinuxX86_64);
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            return Some(Self::WindowsX86_64);
        }
        #[allow(unreachable_code)]
        None
    }

    /// The Clang ABI target of one declared `[[interop.c.targets]]` entry, as 0.5's `--interop-target` verified it.
    /// An unsupported target is a verifier failure that belongs to no binding.
    pub fn declared(target: &UnitCAbiTarget) -> Result<Self, CAbiVerificationError> {
        match (
            target.target.as_str(),
            target.api_level,
            target.deployment_target.as_deref(),
        ) {
            ("x86_64-unknown-linux-gnu", None, None) => Ok(Self::LinuxX86_64),
            (WINDOWS_TRIPLE, None, None) => Ok(Self::WindowsX86_64),
            ("aarch64-apple-darwin", None, None) => Ok(Self::MacosArm64),
            ("aarch64-linux-android", Some(api_level), None) => Ok(Self::AndroidArm64 { api_level }),
            ("aarch64-apple-ios", None, Some(deployment_target)) => Ok(Self::IosArm64 {
                deployment_target: deployment_target.to_string(),
                simulator: false,
            }),
            ("aarch64-apple-ios-sim", None, Some(deployment_target)) => Ok(Self::IosArm64 {
                deployment_target: deployment_target.to_string(),
                simulator: true,
            }),
            _ => Err(CAbiVerificationError::toolchain(format!(
                "interop target `{}` is not supported by checked C ABI verification; declare one of `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `aarch64-linux-android` with Android platform facts, or `aarch64-apple-ios`/`aarch64-apple-ios-sim` with iOS platform facts",
                target.target
            ))),
        }
    }

    /// Return whether this target has the Windows C ABI, whose `long` is 32 bits wide.
    fn is_windows(&self) -> bool {
        matches!(self, Self::WindowsX86_64)
    }

    /// Return whether this target needs Android's NDK-owned Clang wrapper rather than a host toolchain.
    fn is_android(&self) -> bool {
        matches!(self, Self::AndroidArm64 { .. })
    }

    /// Return whether this target needs the iPhoneOS SDK sysroot.
    #[cfg(target_os = "macos")]
    fn is_ios(&self) -> bool {
        matches!(self, Self::IosArm64 { .. })
    }

    /// Return whether this iOS target must select Xcode's simulator SDK rather than the device SDK.
    #[cfg(target_os = "macos")]
    fn is_ios_simulator(&self) -> bool {
        matches!(self, Self::IosArm64 { simulator: true, .. })
    }
}

/// Checked C ABI verification inputs selected by either the host or one declared Oven interop target.
///
/// This is deliberately narrower than a build target: it supplies only the ABI target and preprocessor facts needed
/// to syntax-check a source-owned C declaration. It neither selects Rust's compilation target nor stages a native
/// artifact for a mobile package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CAbiVerificationPlan {
    target: CAbiTarget,
    definitions: Vec<String>,
    /// Include roots of the Clove whose public headers a `c.loaf_library` binding names.
    include: Vec<PathBuf>,
    toolchain_identity: Option<String>,
    /// The declared `[[interop.c.targets]]` entry this plan verifies against (`--interop-target`); absent for the
    /// host.
    declared: Option<UnitCAbiTarget>,
}

impl CAbiVerificationPlan {
    /// Select host-target verification without importing any package-specific physical inputs.
    pub fn host() -> Option<Self> {
        CAbiTarget::host().map(|target| Self {
            target,
            definitions: Vec::new(),
            include: Vec::new(),
            toolchain_identity: None,
            declared: None,
        })
    }

    /// Verification against one declared interop target: its ABI, its definitions and its toolchain and SDK
    /// capability requirements, which the selected compiler and SDK must meet.
    pub fn declared(target: &UnitCAbiTarget) -> Result<Self, CAbiVerificationError> {
        Ok(Self {
            target: CAbiTarget::declared(target)?,
            definitions: target.definitions.clone(),
            include: Vec::new(),
            toolchain_identity: target
                .toolchain
                .as_ref()
                .map(|requirement| requirement.capability.clone()),
            declared: Some(target.clone()),
        })
    }

    /// The same target verified with one Clove configuration's definitions and the Clove's include roots, as the
    /// archive the binding links was compiled (RFC 159).
    pub fn with_clove(&self, definitions: &[String], include: &[PathBuf]) -> Self {
        let mut plan = self.clone();
        plan.definitions.extend(definitions.iter().cloned());
        plan.include.extend(include.iter().cloned());
        plan
    }

    /// Return the exact Clang target selected for this verifier pass.
    pub fn target(&self) -> &CAbiTarget {
        &self.target
    }

    /// Return explicit target-local C definitions supplied by the checked manifest.
    fn definitions(&self) -> &[String] {
        &self.definitions
    }

    /// Return the declared toolchain capability when this plan came from an Oven interop target declaration.
    fn toolchain_identity(&self) -> Option<&str> {
        self.toolchain_identity.as_deref()
    }
}

/// Explicit Clang executable used for one verifier invocation.
///
/// Oven passes a toolchain's own Clang (`INCAN_C_ABI_CLANG`) when the toolchain carries one, as Linux toolchains do;
/// it reads the machine's headers, those of the system libraries a binding links. Otherwise the platform's
/// Clang-compatible toolchain is used: Xcode's on macOS, with the target's SDK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClangToolchain {
    executable: PathBuf,
    arguments: Vec<OsString>,
}

impl ClangToolchain {
    /// Select the verification's compiler and SDK without consulting binding names or headers, then hold them to a
    /// declared target's toolchain and SDK capability requirements.
    pub fn discover(plan: &CAbiVerificationPlan) -> Result<Self, CAbiVerificationError> {
        let (toolchain, sdk) = Self::select(plan)?;
        if let Some(declared) = &plan.declared {
            toolchain.require_capabilities(declared, sdk.as_deref())?;
        }
        Ok(toolchain)
    }

    /// The verification's compiler and, when the platform's tool selects one for the target, the SDK's name.
    fn select(plan: &CAbiVerificationPlan) -> Result<(Self, Option<String>), CAbiVerificationError> {
        if let Some(executable) =
            crate::invocation_inputs::setting("INCAN_C_ABI_CLANG").filter(|value| !value.is_empty())
        {
            let toolchain = Self {
                executable: PathBuf::from(executable),
                arguments: Vec::new(),
            };
            return Ok((toolchain, None));
        }
        if plan.target().is_android() {
            return Err(CAbiVerificationError::toolchain(android_toolchain_message(plan)));
        }
        #[cfg(target_os = "macos")]
        {
            let sdk = if plan.target().is_ios_simulator() {
                "iphonesimulator"
            } else if plan.target().is_ios() {
                "iphoneos"
            } else {
                "macosx"
            };
            let executable = xcrun_value(Some(sdk), &["--find", "clang"], "Xcode Clang")?;
            let sysroot_description = if plan.target().is_ios_simulator() {
                "iPhoneSimulator SDK"
            } else if plan.target().is_ios() {
                "iPhoneOS SDK"
            } else {
                "macOS SDK"
            };
            let sysroot = xcrun_value(Some(sdk), &["--show-sdk-path"], sysroot_description)?;
            let arguments = vec![OsString::from("-isysroot"), OsString::from(sysroot)];
            let toolchain = Self {
                executable: PathBuf::from(executable),
                arguments,
            };
            Ok((toolchain, Some(sdk.to_string())))
        }
        #[cfg(windows)]
        {
            let toolchain = Self {
                executable: windows_clang()?,
                arguments: Vec::new(),
            };
            Ok((toolchain, None))
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let toolchain = Self {
                executable: PathBuf::from("clang"),
                arguments: Vec::new(),
            };
            Ok((toolchain, None))
        }
    }

    /// Refuse, by name, a declared toolchain or SDK capability this selection does not provide. The toolchain is the
    /// selected compiler; the SDK is the one the platform's tool selected for the target or, for an NDK Clang, the
    /// newest Android platform its NDK carries.
    fn require_capabilities(&self, declared: &UnitCAbiTarget, sdk: Option<&str>) -> Result<(), CAbiVerificationError> {
        if let Some(requirement) = &declared.toolchain {
            let selected = selected_toolchain(&self.executable);
            let unknown = format!(
                "the selected C toolchain `{}` reports no Clang version",
                self.executable.display()
            );
            require(&declared.target, "toolchain", requirement, selected.as_ref(), &unknown)
                .map_err(CAbiVerificationError::toolchain)?;
        }
        if let Some(requirement) = &declared.sdk {
            let selected = match sdk {
                Some(name) => selected_platform_sdk(name),
                None if declared.target == WINDOWS_TRIPLE => selected_windows_sdk(&self.executable, WINDOWS_TRIPLE),
                None => selected_android_platform(&self.executable),
            };
            require(
                &declared.target,
                "SDK",
                requirement,
                selected.as_ref(),
                "the selected C toolchain selects no SDK",
            )
            .map_err(CAbiVerificationError::toolchain)?;
        }
        Ok(())
    }

    /// Construct a test-only toolchain with an explicit executable path.
    #[cfg(test)]
    fn at(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            arguments: Vec::new(),
        }
    }
}

/// The Clang a Windows verification runs without `INCAN_C_ABI_CLANG`: `clang.exe` on the activation's `PATH`, else
/// where the LLVM installer puts it, which it need not add to `PATH`.
#[cfg(windows)]
fn windows_clang() -> Result<PathBuf, CAbiVerificationError> {
    let setting = crate::invocation_inputs::setting;
    let on_path = setting("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|folder| folder.join("clang.exe"));
    let installed = setting("ProgramFiles").map(|folder| PathBuf::from(folder).join(r"LLVM\bin\clang.exe"));
    on_path.chain(installed).find(|candidate| candidate.is_file()).ok_or_else(|| {
        CAbiVerificationError::toolchain(
            "no Clang for checked C bindings: `clang.exe` is not on `PATH` nor in the LLVM installer's folder under \
             `%ProgramFiles%`; install LLVM, or set `INCAN_C_ABI_CLANG` to a Clang executable",
        )
    })
}

/// Read one Xcode-selected path or capability without treating its value as a package declaration.
#[cfg(target_os = "macos")]
fn xcrun_value(sdk: Option<&str>, arguments: &[&str], description: &str) -> Result<String, CAbiVerificationError> {
    let mut command = Command::new("xcrun");
    if let Some(sdk) = sdk {
        command.args(["--sdk", sdk]);
    }
    let output = command
        .args(arguments)
        .output()
        .map_err(|error| CAbiVerificationError::toolchain(format!("could not select {description}: {error}")))?;
    if output.status.success() {
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !value.is_empty() {
            return Ok(value);
        }
    }
    Err(CAbiVerificationError::toolchain(format!(
        "could not select {description}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// The SDK Xcode selected for the target, by its name and the version the SDK reports.
#[cfg(target_os = "macos")]
fn selected_platform_sdk(name: &str) -> Option<SelectedCapability> {
    let version = xcrun_value(Some(name), &["--show-sdk-version"], "SDK version").ok()?;
    Some(SelectedCapability {
        capability: name.to_string(),
        version,
    })
}

/// Only Xcode selects a platform SDK for a target.
#[cfg(not(target_os = "macos"))]
fn selected_platform_sdk(_name: &str) -> Option<SelectedCapability> {
    None
}

/// Explain the current explicit Android toolchain boundary without inventing an ambient NDK discovery policy.
fn android_toolchain_message(plan: &CAbiVerificationPlan) -> String {
    let identity = plan.toolchain_identity().unwrap_or("Android NDK toolchain");
    format!(
        "declared Android toolchain capability `{identity}` is not provisioned by `incan check` yet; set `INCAN_C_ABI_CLANG` to its NDK Clang executable for this verification. Oven will resolve compatible toolchain requirements in its interop build path."
    )
}

/// One source-anchorable verifier failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CAbiVerificationError {
    /// Binding that could not be checked, when known.
    pub binding: Option<String>,
    /// Human-readable reason safe to present as an Incan diagnostic.
    pub message: String,
}

/// Target-verified C enum values consumed by the ordinary Incan lowering path.
///
/// The C probe is authoritative: native lowering receives only the folded scalar after target verification, never a
/// guessed header spelling or macro expansion from the binding source.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CAbiVerificationReceipt {
    enum_values: BTreeMap<(String, String), i64>,
}

impl CAbiVerificationReceipt {
    /// Return one verified value by its binding-local enum and variant names.
    #[cfg(test)]
    pub fn enum_value(&self, enumeration: &str, variant: &str) -> Option<i64> {
        self.enum_values
            .get(&(enumeration.to_string(), variant.to_string()))
            .copied()
    }

    /// Iterate over every verified enum value in stable declaration-key order.
    pub fn enum_values(&self) -> impl Iterator<Item = (&(String, String), &i64)> {
        self.enum_values.iter()
    }
}

impl CAbiVerificationError {
    /// Construct a verifier failure that belongs to one checked binding.
    fn binding(binding: &CBindingDescriptor, message: impl Into<String>) -> Self {
        Self {
            binding: Some(binding.class_name.clone()),
            message: message.into(),
        }
    }

    /// Construct a verifier failure that cannot be associated with one binding.
    fn toolchain(message: impl Into<String>) -> Self {
        Self {
            binding: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for CAbiVerificationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(binding) = &self.binding {
            write!(formatter, "C binding `{binding}` verification failed: {}", self.message)
        } else {
            formatter.write_str(&self.message)
        }
    }
}

impl std::error::Error for CAbiVerificationError {}

/// Verify declared C symbols and plain layouts for one selected target.
///
/// This is deliberately syntax-only: it validates the resolved header's declarations before Rust project generation
/// and does not perform ambient linker probing. Linking remains a separate selected-artifact concern in #942.
pub fn verify_checked_c_binding(
    toolchain: &ClangToolchain,
    plan: &CAbiVerificationPlan,
    binding: &CBindingDescriptor,
) -> Result<CAbiVerificationReceipt, CAbiVerificationError> {
    let source = render_verification_probe(binding, plan.target())?;
    let mut command = verifier_command(toolchain, plan);
    command
        .args(["-fsyntax-only", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        CAbiVerificationError::binding(
            binding,
            format!(
                "could not start selected Clang toolchain `{}` for target `{}`: {error}",
                toolchain.executable.display(),
                plan.target().triple()
            ),
        )
    })?;
    let Some(stdin) = child.stdin.as_mut() else {
        return Err(CAbiVerificationError::binding(
            binding,
            "selected Clang toolchain did not expose standard input for the verifier probe",
        ));
    };
    stdin.write_all(source.as_bytes()).map_err(|error| {
        CAbiVerificationError::binding(binding, format!("could not write C verifier probe: {error}"))
    })?;
    let output = child.wait_with_output().map_err(|error| {
        CAbiVerificationError::binding(binding, format!("could not wait for C verifier probe: {error}"))
    })?;
    if output.status.success() {
        return verify_enum_values(toolchain, plan, binding);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(CAbiVerificationError::binding(
        binding,
        format!(
            "Clang rejected the declared signature or layout for target `{}`:\n{}",
            plan.target().triple(),
            stderr.trim()
        ),
    ))
}

/// Start one verifier process with the exact selected ABI target and manifest-owned definitions.
///
/// The verifier reads headers in the GNU C11 dialect, the one C libraries are ordinarily compiled against, so it sees
/// the declarations a header exposes by default. Strict ISO C11 would make glibc hide its POSIX declarations, such as
/// `gai_strerror` in `netdb.h`, which macOS headers expose either way.
fn verifier_command(toolchain: &ClangToolchain, plan: &CAbiVerificationPlan) -> Command {
    let mut command = Command::new(&toolchain.executable);
    command.args(&toolchain.arguments);
    for definition in plan.definitions() {
        command.arg(format!("-D{definition}"));
    }
    for include in &plan.include {
        command.arg(format!("-I{}", include.display()));
    }
    command.args(["-std=gnu11", "-Werror", "-x", "c", "-target"]);
    command.arg(plan.target().triple());
    command
}

/// Extract every native enum expression as an `i64` from Clang's target AST.
///
/// This syntax-only probe uses an anonymous enum to make Clang fold each macro or constant expression with the selected
/// ABI; its JSON AST then reports the exact value without linking or executing target code.
fn verify_enum_values(
    toolchain: &ClangToolchain,
    plan: &CAbiVerificationPlan,
    binding: &CBindingDescriptor,
) -> Result<CAbiVerificationReceipt, CAbiVerificationError> {
    let (source, requested) = render_enum_value_probe(binding)?;
    if requested.is_empty() {
        return Ok(CAbiVerificationReceipt::default());
    }
    let mut command = verifier_command(toolchain, plan);
    command
        .args(["-fsyntax-only", "-Xclang", "-ast-dump=json", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        CAbiVerificationError::binding(
            binding,
            format!(
                "could not start selected Clang toolchain `{}` for enum values on target `{}`: {error}",
                toolchain.executable.display(),
                plan.target().triple()
            ),
        )
    })?;
    let Some(stdin) = child.stdin.as_mut() else {
        return Err(CAbiVerificationError::binding(
            binding,
            "selected Clang toolchain did not expose standard input for the enum verifier probe",
        ));
    };
    stdin.write_all(source.as_bytes()).map_err(|error| {
        CAbiVerificationError::binding(binding, format!("could not write C enum verifier probe: {error}"))
    })?;
    let output = child.wait_with_output().map_err(|error| {
        CAbiVerificationError::binding(binding, format!("could not wait for C enum verifier probe: {error}"))
    })?;
    if !output.status.success() {
        return Err(CAbiVerificationError::binding(
            binding,
            format!(
                "Clang could not evaluate declared enum constants for target `{}`:\n{}",
                plan.target().triple(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let ast = serde_json::from_slice::<serde_json::Value>(&output.stdout).map_err(|error| {
        CAbiVerificationError::binding(binding, format!("Clang returned an invalid enum AST: {error}"))
    })?;
    let mut enum_values = BTreeMap::new();
    for (enumeration, variant, generated_name) in requested {
        let Some(value) = ast_enum_constant_value(&ast, &generated_name) else {
            return Err(CAbiVerificationError::binding(
                binding,
                format!("Clang did not report a value for `{enumeration}.{variant}`"),
            ));
        };
        let value = value.parse::<i64>().map_err(|error| {
            CAbiVerificationError::binding(
                binding,
                format!("C enum value for `{enumeration}.{variant}` is outside Incan `int`: {error}"),
            )
        })?;
        enum_values.insert((enumeration, variant), value);
    }
    Ok(CAbiVerificationReceipt { enum_values })
}

/// Render a C source unit whose named anonymous-enum constants Clang can fold.
fn render_enum_value_probe(
    binding: &CBindingDescriptor,
) -> Result<(String, Vec<EnumValueProbeRequest>), CAbiVerificationError> {
    let mut probe = format!(
        "/* Generated by the Incan checked C ABI verifier. */\n{}\n\n",
        include_directive(binding)?
    );
    let mut requested = Vec::new();
    for enumeration in &binding.enums {
        for variant in &enumeration.variants {
            let native = checked_c_identifier(binding, &variant.native, "native enum constant")?;
            let generated_name = format!(
                "__incan_c_value_{}_{}_{}",
                c_identifier_component(&binding.class_name),
                c_identifier_component(&enumeration.name),
                c_identifier_component(&variant.name),
            );
            probe.push_str(&format!("enum {{ {generated_name} = ({native}) }};\n"));
            requested.push((enumeration.name.clone(), variant.name.clone(), generated_name));
        }
    }
    Ok((probe, requested))
}

/// Find one generated enum constant's folded integer value in Clang's JSON AST.
fn ast_enum_constant_value<'a>(value: &'a serde_json::Value, expected_name: &str) -> Option<&'a str> {
    let object = value.as_object()?;
    if object.get("kind").and_then(serde_json::Value::as_str) == Some("EnumConstantDecl")
        && object.get("name").and_then(serde_json::Value::as_str) == Some(expected_name)
    {
        return ast_constant_value(value);
    }
    object
        .get("inner")
        .and_then(serde_json::Value::as_array)
        .and_then(|children| {
            children
                .iter()
                .find_map(|child| ast_enum_constant_value(child, expected_name))
        })
}

/// Find the first folded constant expression nested beneath an enum declaration.
fn ast_constant_value(value: &serde_json::Value) -> Option<&str> {
    let object = value.as_object()?;
    if object.get("kind").and_then(serde_json::Value::as_str) == Some("ConstantExpr")
        && let Some(value) = object.get("value").and_then(serde_json::Value::as_str)
    {
        return Some(value);
    }
    object
        .get("inner")
        .and_then(serde_json::Value::as_array)
        .and_then(|children| children.iter().find_map(ast_constant_value))
}

/// Render a deterministic, non-executable C probe from one checked descriptor for `target`. A symbol is accepted when
/// its type is one of the signatures its declared types can spell on the target.
fn render_verification_probe(
    binding: &CBindingDescriptor,
    target: &CAbiTarget,
) -> Result<String, CAbiVerificationError> {
    let windows = target.is_windows();
    let mut probe = format!(
        "/* Generated by the Incan checked C ABI verifier. */\n{}\n\n",
        include_directive(binding)?
    );
    for symbol in &binding.symbols {
        let native = checked_c_identifier(binding, &symbol.native, "native symbol")?;
        let parameters = symbol
            .parameters
            .iter()
            .map(|parameter| c_type_spellings(binding, &parameter.ty, false, windows))
            .collect::<Result<Vec<_>, _>>()?;
        let results = c_type_spellings(binding, &symbol.return_type, true, windows)?;
        let Some(signatures) = function_pointer_spellings(&results, &parameters) else {
            return Err(CAbiVerificationError::binding(
                binding,
                format!(
                    "`{}` has more 32-bit positions than the verifier spells for `{}`, where each may be `int` or `long`",
                    symbol.name,
                    target.triple()
                ),
            ));
        };
        let associations = signatures
            .iter()
            .map(|signature| format!("{signature}: 1"))
            .collect::<Vec<_>>()
            .join(", ");
        probe.push_str(&format!(
            "_Static_assert(_Generic(&{native}, {associations}, default: 0), \"Incan C signature mismatch: {}.{}\");\n",
            binding.class_name, symbol.name
        ));
    }
    for structure in &binding.structs {
        render_structure_layout_probe(&mut probe, binding, structure)?;
    }
    for enumeration in &binding.enums {
        render_enum_carrier_probes(&mut probe, binding, enumeration, windows)?;
    }
    Ok(probe)
}

/// Every function pointer type `results` and `parameters` spell, one per choice of a spelling at each position, in a
/// stable order; `None` when there would be more than [`MAX_SIGNATURE_SPELLINGS`].
fn function_pointer_spellings(results: &[String], parameters: &[Vec<String>]) -> Option<Vec<String>> {
    let mut lists = vec![Vec::new()];
    for spellings in parameters {
        if lists.len() * spellings.len() * results.len() > MAX_SIGNATURE_SPELLINGS {
            return None;
        }
        lists = lists
            .iter()
            .flat_map(|list: &Vec<&str>| {
                spellings.iter().map(move |spelling| {
                    let mut list = list.clone();
                    list.push(spelling.as_str());
                    list
                })
            })
            .collect();
    }
    Some(
        results
            .iter()
            .flat_map(|result| {
                lists.iter().map(move |list| {
                    let parameters = if list.is_empty() {
                        "void".to_string()
                    } else {
                        list.join(", ")
                    };
                    format!("{result} (*)({parameters})")
                })
            })
            .collect(),
    )
}

/// Render one carrier check for every source-visible C enum constant.
///
/// The declaration's `c.*` carrier is an explicit ABI promise: C offers no portable enum-value reflection, so the probe
/// uses `_Generic` after macro expansion to reject missing constants and physical carrier mismatches without
/// inventing a source-level spelling for the platform's enum representation.
fn render_enum_carrier_probes(
    probe: &mut String,
    binding: &CBindingDescriptor,
    enumeration: &CBindingEnum,
    windows: bool,
) -> Result<(), CAbiVerificationError> {
    let carriers = c_scalar_spellings(enumeration.carrier, windows)
        .iter()
        .map(|carrier| format!("{carrier}: 1"))
        .collect::<Vec<_>>()
        .join(", ");
    for variant in &enumeration.variants {
        let native = checked_c_identifier(binding, &variant.native, "native enum constant")?;
        probe.push_str(&format!(
            "_Static_assert(_Generic(({native}), {carriers}, default: 0), \"Incan C enum carrier mismatch: {}.{}.{}\");\n",
            binding.class_name, enumeration.name, variant.name
        ));
    }
    Ok(())
}

/// Render layout equivalence checks for one explicitly listed plain C structure.
fn render_structure_layout_probe(
    probe: &mut String,
    binding: &CBindingDescriptor,
    structure: &CBindingStruct,
) -> Result<(), CAbiVerificationError> {
    let native = checked_c_type_name(binding, &structure.native, "plain structure native type")?;
    let expected = format!(
        "__incan_expected_{}_{}",
        c_identifier_component(&binding.class_name),
        c_identifier_component(&structure.name)
    );
    probe.push_str(&format!("typedef struct {expected} {{\n"));
    for field in &structure.fields {
        let ty = c_type_spelling(binding, &field.ty, false)?;
        let field_name = checked_c_identifier(binding, &field.name, "plain structure field")?;
        probe.push_str(&format!("    {ty} {field_name};\n"));
    }
    probe.push_str(&format!("}} {expected};\n"));
    probe.push_str(&format!(
        "_Static_assert(sizeof({native}) == sizeof({expected}), \"Incan C layout size mismatch: {}.{}\");\n",
        binding.class_name, structure.name
    ));
    probe.push_str(&format!(
        "_Static_assert(_Alignof({native}) == _Alignof({expected}), \"Incan C layout alignment mismatch: {}.{}\");\n",
        binding.class_name, structure.name
    ));
    for field in &structure.fields {
        let field_name = checked_c_identifier(binding, &field.name, "plain structure field")?;
        probe.push_str(&format!(
            "_Static_assert(__builtin_offsetof({native}, {field_name}) == __builtin_offsetof({expected}, {field_name}), \"Incan C layout field offset mismatch: {}.{}.{}\");\n",
            binding.class_name, structure.name, field.name
        ));
    }
    Ok(())
}

/// Render one compiler-known C type without allowing source text to introduce arbitrary C fragments: its first
/// spelling, the one every target has.
fn c_type_spelling(
    binding: &CBindingDescriptor,
    ty: &CBindingType,
    allow_void: bool,
) -> Result<String, CAbiVerificationError> {
    Ok(c_type_spellings(binding, ty, allow_void, false)?.swap_remove(0))
}

/// Every spelling of one compiler-known C type on a target, first the one every target has. On Windows a 32-bit
/// integer may also be `long` or `unsigned long`, the types of Win32's `LONG` and `DWORD`, which are not `int`.
fn c_type_spellings(
    binding: &CBindingDescriptor,
    ty: &CBindingType,
    allow_void: bool,
    windows: bool,
) -> Result<Vec<String>, CAbiVerificationError> {
    match ty {
        CBindingType::Void if allow_void => Ok(vec!["void".to_string()]),
        CBindingType::Void => Err(CAbiVerificationError::binding(
            binding,
            "`None` is valid only as a C function return type",
        )),
        CBindingType::Scalar(scalar) => Ok(c_scalar_spellings(*scalar, windows)
            .iter()
            .map(|spelling| (*spelling).to_string())
            .collect()),
        CBindingType::Pointer { mutable, pointee } => {
            let qualifier = if *mutable { "" } else { "const " };
            Ok(c_type_spellings(binding, pointee, false, windows)?
                .into_iter()
                .map(|pointee| format!("{qualifier}{pointee} *"))
                .collect())
        }
        CBindingType::Resource { resource, .. } => {
            let Some(resource) = binding.resources.iter().find(|candidate| candidate.name == *resource) else {
                return Err(CAbiVerificationError::binding(
                    binding,
                    format!("C resource `{resource}` is not declared by this binding"),
                ));
            };
            let native = checked_c_type_name(binding, &resource.native, "opaque resource native type")?;
            Ok(vec![format!("{native} *")])
        }
        CBindingType::Output { value, .. } => Ok(c_type_spellings(binding, value, false, windows)?
            .into_iter()
            .map(|value| format!("{value} *"))
            .collect()),
        CBindingType::Nullable(value) => c_type_spellings(binding, value, allow_void, windows),
        CBindingType::Struct(name) => {
            let Some(structure) = binding.structs.iter().find(|structure| structure.name == *name) else {
                return Err(CAbiVerificationError::binding(
                    binding,
                    format!("C structure `{name}` is not declared by this binding"),
                ));
            };
            Ok(vec![checked_c_type_name(
                binding,
                &structure.native,
                "plain structure native type",
            )?])
        }
    }
}

/// Every spelling of a C scalar category on a target, first the one every target has: on Windows a 32-bit integer
/// may also be the 32-bit `long` of the same signedness.
fn c_scalar_spellings(scalar: ScalarTypeId, windows: bool) -> &'static [&'static str] {
    match (scalar, windows) {
        (ScalarTypeId::I32, true) => &["__INT32_TYPE__", "long"],
        (ScalarTypeId::U32, true) => &["__UINT32_TYPE__", "unsigned long"],
        (scalar, _) => std::slice::from_ref(c_scalar_spelling_ref(scalar)),
    }
}

/// Return a target-aware builtin spelling for an exact C scalar category, held in a static so that it can stand as a
/// one-element list of spellings.
fn c_scalar_spelling_ref(scalar: ScalarTypeId) -> &'static &'static str {
    match scalar {
        ScalarTypeId::I8 => &"__INT8_TYPE__",
        ScalarTypeId::U8 => &"__UINT8_TYPE__",
        ScalarTypeId::I16 => &"__INT16_TYPE__",
        ScalarTypeId::U16 => &"__UINT16_TYPE__",
        ScalarTypeId::I32 => &"__INT32_TYPE__",
        ScalarTypeId::U32 => &"__UINT32_TYPE__",
        ScalarTypeId::I64 => &"__INT64_TYPE__",
        ScalarTypeId::U64 => &"__UINT64_TYPE__",
        ScalarTypeId::I128 => &"__int128",
        ScalarTypeId::U128 => &"unsigned __int128",
        ScalarTypeId::F32 => &"float",
        ScalarTypeId::F64 => &"double",
        ScalarTypeId::Size => &"__SIZE_TYPE__",
        ScalarTypeId::CChar => &"char",
        ScalarTypeId::CInt => &"int",
    }
}

/// Require a C identifier rather than permitting unstructured probe injection.
fn checked_c_identifier<'a>(
    binding: &CBindingDescriptor,
    value: &'a str,
    label: &str,
) -> Result<&'a str, CAbiVerificationError> {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return Err(CAbiVerificationError::binding(
            binding,
            format!("{label} cannot be empty"),
        ));
    };
    if !(first == '_' || first.is_ascii_alphabetic())
        || !characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
    {
        return Err(CAbiVerificationError::binding(
            binding,
            format!("{label} `{value}` is not a supported C identifier"),
        ));
    }
    Ok(value)
}

/// Admit only a C identifier or `struct <identifier>` for declared plain layouts.
fn checked_c_type_name(
    binding: &CBindingDescriptor,
    value: &str,
    label: &str,
) -> Result<String, CAbiVerificationError> {
    if let Some(tag) = value.strip_prefix("struct ") {
        checked_c_identifier(binding, tag, label)?;
        return Ok(value.to_string());
    }
    checked_c_identifier(binding, value, label)?;
    Ok(value.to_string())
}

/// The probe's include directive for a binding's header.
///
/// Oven resolves every header a package declares, and every public header of a Clove, to an absolute path, which is
/// included by that path. Any other header is a system header: it is searched only on the target's system include
/// path, never relative to the working directory, so an undeclared project file is neither read nor an unrecorded
/// input of the unit.
fn include_directive(binding: &CBindingDescriptor) -> Result<String, CAbiVerificationError> {
    include_text(&binding.header, std::path::Path::new(&binding.header).is_absolute())
        .map_err(|message| CAbiVerificationError::binding(binding, message))
}

/// The include directive of `header`, absolute or a system header. C does not unescape a header name, so an absolute
/// header is written with `/` between its components, which every host's C compiler opens, and without its verbatim
/// prefix; a name that holds a quote or a line break cannot be written and is refused, as is a system header that
/// holds `>` or a line break.
fn include_text(header: &str, absolute: bool) -> Result<String, String> {
    if absolute {
        if header.contains(['"', '\n', '\r']) {
            return Err(format!(
                "header path `{header}` holds a quote or a line break, which C cannot include"
            ));
        }
        let spelled = incan_loaf_names::path_spelling::portable_spelling(header, std::path::MAIN_SEPARATOR);
        return Ok(format!("#include \"{spelled}\""));
    }
    if header.contains(['>', '\n', '\r']) {
        return Err(format!("header `{header}` is not a header name"));
    }
    Ok(format!("#include <{header}>"))
}

/// Convert source names into a private generated C identifier component.
fn c_identifier_component(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{CAbiTarget, c_scalar_spellings, function_pointer_spellings, include_text};
    use incan_lang::lang::c_abi::ScalarTypeId;

    /// On Windows a 32-bit integer may be spelled `long`, as Win32's `LONG` and `DWORD` are; elsewhere it has one
    /// spelling, and no other scalar gains one.
    #[test]
    fn a_windows_32_bit_integer_may_be_long() {
        assert_eq!(c_scalar_spellings(ScalarTypeId::I32, true), ["__INT32_TYPE__", "long"]);
        assert_eq!(
            c_scalar_spellings(ScalarTypeId::U32, true),
            ["__UINT32_TYPE__", "unsigned long"]
        );
        assert_eq!(c_scalar_spellings(ScalarTypeId::U32, false), ["__UINT32_TYPE__"]);
        assert_eq!(c_scalar_spellings(ScalarTypeId::I64, true), ["__INT64_TYPE__"]);
        assert_eq!(c_scalar_spellings(ScalarTypeId::CInt, true), ["int"]);
        assert!(CAbiTarget::WindowsX86_64.is_windows());
        assert_eq!(CAbiTarget::WindowsX86_64.triple(), "x86_64-pc-windows-msvc");
    }

    /// A symbol's probe names every signature its positions spell, and refuses a count past its bound.
    #[test]
    fn every_signature_a_symbol_spells_is_probed() {
        let spelled = |list: &[&str]| list.iter().map(|spelling| (*spelling).to_string()).collect::<Vec<_>>();
        let results = spelled(&["__INT32_TYPE__", "long"]);
        let parameters = vec![spelled(&["char *"]), spelled(&["__UINT32_TYPE__", "unsigned long"])];
        assert_eq!(
            function_pointer_spellings(&results, &parameters),
            Some(spelled(&[
                "__INT32_TYPE__ (*)(char *, __UINT32_TYPE__)",
                "__INT32_TYPE__ (*)(char *, unsigned long)",
                "long (*)(char *, __UINT32_TYPE__)",
                "long (*)(char *, unsigned long)",
            ]))
        );
        assert_eq!(
            function_pointer_spellings(&spelled(&["void"]), &[]),
            Some(spelled(&["void (*)(void)"]))
        );
        let wide = vec![spelled(&["int", "long"]); 11];
        assert_eq!(function_pointer_spellings(&spelled(&["void"]), &wide), None);
    }

    /// A header is included by a name C opens as written: never escaped, and refused when it cannot be written.
    #[test]
    fn a_header_is_included_by_a_name_c_reads_as_written() {
        assert_eq!(
            include_text("/usr/include/zlib.h", true),
            Ok("#include \"/usr/include/zlib.h\"".to_string())
        );
        assert_eq!(include_text("zlib.h", false), Ok("#include <zlib.h>".to_string()));
        assert!(include_text("/tmp/a\"b.h", true).is_err());
        assert!(include_text("/tmp/a\nb.h", true).is_err());
        assert!(include_text("a>b.h", false).is_err());
    }
}
