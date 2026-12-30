//! The lookups over recorded answers and folders made for the test, and one reading of this computer.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{
    Answers, Instance, PROCESSOR, answer_without_console, ask_vswhere_in, library_folders, parse_version,
    read_versions, vswhere_instance,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What `vswhere.exe` 3.1 printed for one installation, shortened.
const VSWHERE_ANSWER: &str = "instanceId: 0a1b2c3d\r
installDate: 01/09/2026 10:00:00\r
installationName: VisualStudio/17.14.39+37614.0.-august.2026-\r
installationPath: C:\\Program Files (x86)\\Microsoft Visual Studio\\2022\\BuildTools\r
installationVersion: 17.14.37614.0\r
productId: Microsoft.VisualStudio.Product.BuildTools\r
isComplete: 1\r
description: The Visual Studio Build Tools: no development environment.\r
resolvedInstallationPath: C:\\elsewhere\r
properties_nickname: \r
";

/// A computer made of folders: one Visual Studio 2022 with two versions of the build tools, and two SDKs.
struct Computer {
    root: PathBuf,
    variables: Vec<(&'static str, String)>,
    instances: Vec<Instance>,
}

impl Computer {
    /// Run `body` with a new computer and remove its folders again.
    fn with(name: &str, body: impl FnOnce(&mut Self) -> TestResult) -> TestResult {
        let root = std::env::temp_dir().join(format!("incan-build-tools-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root)?;
        let mut computer = Self {
            root: root.clone(),
            variables: Vec::new(),
            instances: Vec::new(),
        };
        let result = computer.install().and_then(|()| body(&mut computer));
        std::fs::remove_dir_all(&root)?;
        result
    }

    /// Make the installed files.
    fn install(&mut self) -> TestResult {
        self.add_visual_studio("2022", "17.14.37614.0", &["14.40.33807", "14.44.35207"])?;
        self.write(
            r"2022\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt",
            "14.44.35207\r\n",
        )?;
        for sdk in ["10.0.22621.0", "10.0.26100.0"] {
            self.add_sdk(sdk)?;
        }
        Ok(())
    }

    /// Add one Visual Studio with these build tools and no default version.
    fn add_visual_studio(&mut self, name: &str, version: &str, tools: &[&str]) -> TestResult {
        for tool in tools {
            let folder = format!(r"{name}\VC\Tools\MSVC\{tool}");
            self.write(&format!(r"{folder}\bin\Hostx64\{PROCESSOR}\link.exe"), "")?;
            self.write(&format!(r"{folder}\lib\{PROCESSOR}\msvcrt.lib"), "")?;
        }
        self.instances.push(Instance {
            version: version.to_owned(),
            folder: self.root.join(name),
        });
        Ok(())
    }

    /// Add one complete SDK.
    fn add_sdk(&self, version: &str) -> TestResult {
        self.write(&format!(r"Kits\lib\{version}\ucrt\{PROCESSOR}\ucrt.lib"), "")?;
        self.write(&format!(r"Kits\lib\{version}\um\{PROCESSOR}\kernel32.lib"), "")?;
        self.write(&format!(r"Kits\lib\{version}\um\x64\kernel32.lib"), "")
    }

    /// Write one file with the folders it needs.
    fn write(&self, path: &str, text: &str) -> TestResult {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
        Ok(std::fs::write(path, text)?)
    }

    /// Remove one file.
    fn remove(&self, path: &str) -> TestResult {
        Ok(std::fs::remove_file(self.root.join(path))?)
    }

    /// Set an environment variable of this computer alone.
    fn set(&mut self, name: &'static str, value: &str) {
        self.variables.push((name, value.to_owned()));
    }

    /// The text of a path below the root.
    fn path(&self, path: &str) -> String {
        self.root.join(path).to_string_lossy().into_owned()
    }

    /// The versions a link would use.
    fn versions(&self) -> std::io::Result<(String, String)> {
        let kits = self.root.join("Kits");
        read_versions(&library_folders(&Answers {
            variable: &|name| {
                let found = self.variables.iter().rev().find(|(known, _)| *known == name);
                found.map(|(_, value)| value.clone())
            },
            instances: &|| self.instances.clone(),
            runtime_root: Some(kits.clone()),
            sdk_root: Some(kits),
        }))
    }

    /// The same as [`Computer::versions`], for comparison with a pair of texts.
    fn check(&self, sdk: &str, tools: &str) -> TestResult {
        assert_eq!(self.versions()?, (sdk.to_owned(), tools.to_owned()));
        Ok(())
    }
}

/// The path and the version are read whole, and an answer without them names no installation.
#[test]
fn the_answer_of_vswhere_is_read() -> TestResult {
    let found = vswhere_instance(VSWHERE_ANSWER).ok_or("nothing was read")?;
    assert_eq!(found.version, "17.14.37614.0");
    assert_eq!(
        found.folder,
        Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools")
    );
    assert_eq!(vswhere_instance(""), None);
    assert_eq!(vswhere_instance("installationVersion: 17.0\r\n"), None);
    Ok(())
}

/// Versions compare as numbers, and what is no version is none.
#[test]
fn versions_compare_as_numbers() {
    assert!(parse_version("14.9.1") < parse_version("14.44.35207"));
    assert_eq!(parse_version("17"), Some([17, 0, 0, 0]));
    assert_eq!(parse_version("17.x"), None);
    assert_eq!(parse_version(""), None);
}

/// Without a developer prompt, the default build tools and the newest complete SDK are used, and either one changes
/// the answer.
#[test]
fn the_defaults_of_the_newest_installation_are_used() -> TestResult {
    Computer::with("defaults", |computer| {
        computer.check("10.0.26100.0", "14.44.35207")?;
        computer.write(
            r"2022\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt",
            "14.40.33807",
        )?;
        computer.check("10.0.26100.0", "14.40.33807")?;
        computer.add_sdk("10.0.28000.0")?;
        computer.check("10.0.28000.0", "14.40.33807")?;
        // An SDK whose own library is missing is passed over, while its C runtime is still used.
        computer.remove(r"Kits\lib\10.0.28000.0\um\x64\kernel32.lib")?;
        computer.check("10.0.26100.0+ucrt.10.0.28000.0", "14.40.33807")
    })
}

/// The newest Visual Studio wins by its number, unless it has no linker for this processor.
#[test]
fn the_newest_installation_with_a_linker_wins() -> TestResult {
    Computer::with("newest", |computer| {
        computer.add_visual_studio("2019", "16.11.1", &["14.29.30133"])?;
        computer.check("10.0.26100.0", "14.44.35207")?;
        computer.add_visual_studio("Next", "18.0.1", &["14.50.1"])?;
        computer.check("10.0.26100.0", "14.50.1")?;
        computer.remove(&format!(r"Next\VC\Tools\MSVC\14.50.1\bin\Hostx64\{PROCESSOR}\link.exe"))?;
        computer.check("10.0.26100.0", "14.44.35207")
    })
}

/// Without a default file, the file of the newest toolset counts, and without that the newest folder.
#[test]
fn build_tools_without_a_default_are_found() -> TestResult {
    Computer::with("toolsets", |computer| {
        computer.remove(r"2022\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt")?;
        computer.check("10.0.26100.0", "14.44.35207")?;
        for (toolset, version) in [("v142", "14.44.35207"), ("v143", "14.40.33807")] {
            computer.write(
                &format!(r"2022\VC\Auxiliary\Build\Microsoft.VCToolsVersion.{toolset}.default.txt"),
                version,
            )?;
        }
        computer.check("10.0.26100.0", "14.40.33807")
    })
}

/// Variables choose other versions outside a prompt as well; a version that is not installed leaves only `LIB`.
#[test]
fn variables_choose_the_versions() -> TestResult {
    Computer::with("variables", |computer| {
        computer.set("VCToolsVersion", "14.40.33807");
        computer.set("WindowsSdkDir", &computer.path(r"Kits\"));
        computer.set("WindowsSDKVersion", r"10.0.22621.0\");
        computer.check("10.0.22621.0+ucrt.10.0.26100.0", "14.40.33807")?;
        computer.set("VCToolsVersion", "14.1.1");
        let refused = computer.versions().err().ok_or("a missing version was accepted")?;
        assert_eq!(refused.kind(), ErrorKind::NotFound);
        Ok(())
    })
}

/// In a prompt for this processor `LIB` decides alone; in one for another processor its Visual Studio is used.
#[test]
fn a_developer_prompt_decides() -> TestResult {
    Computer::with("prompt", |computer| {
        let folders = [
            format!(r"2022\VC\Tools\MSVC\14.40.33807\lib\{PROCESSOR}"),
            format!(r"Kits\lib\10.0.22621.0\ucrt\{PROCESSOR}"),
            format!(r"Kits\lib\10.0.22621.0\um\{PROCESSOR}"),
        ]
        .map(|folder| computer.path(&folder));
        computer.set("LIB", &folders.join(";"));
        computer.check("10.0.26100.0", "14.44.35207")?;
        computer.set("VCINSTALLDIR", &computer.path(r"2022\VC\"));
        computer.set("VSCMD_ARG_TGT_ARCH", PROCESSOR);
        // Without a linker on `PATH` the prompt is not used.
        computer.check("10.0.26100.0", "14.44.35207")?;
        let linker = format!(r"2022\VC\Tools\MSVC\14.40.33807\bin\Hostx64\{PROCESSOR}");
        computer.set("PATH", &computer.path(&linker));
        computer.check("10.0.22621.0", "14.40.33807")?;
        computer.add_visual_studio("2019", "16.11.1", &["14.29.30133"])?;
        computer.set("VSCMD_ARG_TGT_ARCH", "x86");
        computer.set("VSINSTALLDIR", &computer.path("2019"));
        computer.check("10.0.26100.0", "14.29.30133")
    })
}

/// Without any installation `LIB` alone is read; folders without a version, and no folders, are refused.
#[test]
fn library_folders_without_a_version_are_refused() -> TestResult {
    Computer::with("bare", |computer| {
        computer.instances.clear();
        let refused = computer.versions().err().ok_or("nothing was accepted")?;
        assert_eq!(refused.kind(), ErrorKind::NotFound);
        for library in ["msvcrt.lib", "ucrt.lib", "kernel32.lib"] {
            computer.write(&format!(r"plain\lib\{PROCESSOR}\{library}"), "")?;
        }
        computer.set("LIB", &computer.path(&format!(r"plain\lib\{PROCESSOR}")));
        assert!(computer.versions().is_err());
        Ok(())
    })
}

/// The build tools of this computer, which is a native check: it needs them installed, as every link here does.
#[test]
fn this_computers_build_tools_are_found() -> TestResult {
    let (sdk, tools) = crate::windows_build_tools()?;
    println!("Windows SDK {sdk}, build tools {tools}");
    assert!(sdk.starts_with("10.0."), "{sdk}");
    assert!(tools.starts_with("14."), "{tools}");
    assert_eq!(crate::windows_build_tools()?, (sdk, tools));
    let listed = super::setup_query::instances().unwrap_or_default();
    assert!(listed.iter().all(|instance| parse_version(&instance.version).is_some()));
    Ok(())
}

/// `vswhere.exe`, asked only where the query interface is missing, names an installation that the interface lists too.
#[test]
fn vswhere_names_a_listed_installation() -> TestResult {
    let Some(listed) = super::setup_query::instances() else {
        return Ok(());
    };
    if let Some(found) = super::ask_vswhere() {
        assert!(listed.contains(&found), "{found:?} is not in {listed:?}");
    }
    Ok(())
}

/// A program without a console has its output read to the end, also when that is more than a pipe holds at once.
#[test]
fn an_answer_without_a_console_is_read_whole() -> TestResult {
    let mut command = std::process::Command::new("cmd");
    command.args(["/d", "/c", "for /L %i in (1,1,9000) do @echo line %i of the answer"]);
    let answer = answer_without_console(&mut command)?;
    assert!(answer.len() > 64 * 1024, "{}", answer.len());
    let numbers: Vec<usize> = answer
        .lines()
        .filter_map(|line| line.strip_prefix("line ")?.strip_suffix(" of the answer")?.parse().ok())
        .collect();
    assert_eq!(numbers, (1..=9000).collect::<Vec<_>>());
    Ok(())
}

/// Without `vswhere.exe` there is no answer and no failure, and nor is there from a file that is no program.
#[test]
fn a_missing_vswhere_gives_no_installation() -> TestResult {
    Computer::with("no-vswhere", |computer| {
        assert_eq!(ask_vswhere_in(&computer.root), None);
        let folder = computer.root.join(r"Microsoft Visual Studio\Installer");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("vswhere.exe"), "no program")?;
        assert_eq!(ask_vswhere_in(&computer.root), None);
        Ok(())
    })
}
