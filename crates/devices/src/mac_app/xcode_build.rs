//! Building the macOS app of an Xcode project in the thread's folder, to
//! mirror it: which projects and workspaces the folder holds, which of
//! their schemes build a Mac app, the `xcodebuild` arguments, where the
//! build goes and where its app lands, and what its log says.
//!
//! tern builds into a DerivedData folder of its own, `tern-<project>`,
//! beside Xcode's: under the custom location Xcode is set to, else Xcode's
//! default. Xcode itself is found as the device tab finds it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// A project or a workspace `xcodebuild` builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub kind: ContainerKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    Workspace,
    Project,
}

impl Container {
    /// The project's or workspace's name, from its file.
    pub fn name(&self) -> String {
        self.path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The `xcodebuild` arguments that name it.
    pub fn arguments(&self) -> [String; 2] {
        let flag = match self.kind {
            ContainerKind::Workspace => "-workspace",
            ContainerKind::Project => "-project",
        };
        [flag.to_owned(), self.path.to_string_lossy().into_owned()]
    }
}

/// Folders that hold no project of the thread's own: dependencies, build
/// output and hidden folders.
fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "Pods" | "Carthage" | "node_modules" | "build" | "Build" | "DerivedData" | "target"
        )
}

/// The projects and workspaces in `folder` and the folders right inside it,
/// nearest first, with `list` reading a folder's entries. A workspace hides
/// the projects beside it, as it builds them; a project's own workspace,
/// inside its bundle, is not looked at.
pub fn find_containers(folder: &Path, list: impl Fn(&Path) -> Vec<PathBuf>) -> Vec<Container> {
    let sorted = |dir: &Path| {
        let mut entries = list(dir);
        entries.sort();
        entries
    };
    let top = sorted(folder);
    let inside = top.iter().filter(|entry| {
        entry.extension().is_none()
            && entry
                .file_name()
                .is_some_and(|name| !skipped(&name.to_string_lossy()))
    });
    let levels: Vec<Vec<PathBuf>> = std::iter::once(top.clone())
        .chain(inside.map(|dir| sorted(dir)))
        .collect();
    let mut found = Vec::new();
    for mut entries in levels {
        entries.retain(|entry| {
            entry
                .extension()
                .is_some_and(|extension| extension == "xcworkspace" || extension == "xcodeproj")
        });
        let workspaces: Vec<Container> = entries
            .iter()
            .filter(|entry| entry.extension().is_some_and(|ext| ext == "xcworkspace"))
            .map(|path| Container {
                kind: ContainerKind::Workspace,
                path: path.clone(),
            })
            .collect();
        if workspaces.is_empty() {
            found.extend(entries.into_iter().map(|path| Container {
                kind: ContainerKind::Project,
                path,
            }));
        } else {
            found.extend(workspaces);
        }
    }
    found
}

/// The schemes `xcodebuild -list -json` printed, of a project or a
/// workspace.
pub fn schemes(list_json: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(list_json) else {
        return Vec::new();
    };
    ["project", "workspace"]
        .iter()
        .filter_map(|key| value.get(key)?.get("schemes")?.as_array())
        .flatten()
        .filter_map(|scheme| scheme.as_str().map(str::to_owned))
        .collect()
}

/// The Mac app a scheme builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacProduct {
    /// The target that builds it.
    pub target: String,
    /// Where the build puts it.
    pub app: PathBuf,
}

/// The Mac app among the targets `xcodebuild -showBuildSettings -json`
/// printed for a scheme: an application target that builds for macOS. A
/// scheme of an iOS app alone, a framework or a command line tool has none.
pub fn mac_product(settings_json: &str) -> Option<MacProduct> {
    let value: Value = serde_json::from_str(settings_json).ok()?;
    value.as_array()?.iter().find_map(|entry| {
        let settings = entry.get("buildSettings")?;
        let setting = |key: &str| settings.get(key).and_then(Value::as_str);
        let application = setting("PRODUCT_TYPE") == Some("com.apple.product-type.application");
        let mac = setting("SUPPORTED_PLATFORMS")
            .is_some_and(|platforms| platforms.split_whitespace().any(|name| name == "macosx"));
        if !application || !mac || setting("WRAPPER_EXTENSION") != Some("app") {
            return None;
        }
        Some(MacProduct {
            target: entry
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            app: Path::new(setting("BUILT_PRODUCTS_DIR")?).join(setting("FULL_PRODUCT_NAME")?),
        })
    })
}

/// A scheme that builds a Mac app, and the project it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacScheme {
    pub container: Container,
    pub scheme: String,
    pub product: MacProduct,
}

/// The configuration tern builds.
pub const CONFIGURATION: &str = "Debug";

/// Where Xcode keeps DerivedData: the custom location it is set to
/// (`IDECustomDerivedDataLocation`), else its default under `home`.
pub fn derived_data_root(custom: Option<&str>, home: &Path) -> PathBuf {
    match custom.map(str::trim).filter(|custom| !custom.is_empty()) {
        Some(custom) => match custom.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(custom),
        },
        None => home.join("Library/Developer/Xcode/DerivedData"),
    }
}

/// tern's own DerivedData for `container`, inside `root`, so its builds stay
/// apart from Xcode's.
pub fn derived_data(root: &Path, container: &Container) -> PathBuf {
    let name: String = container
        .name()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    root.join(format!("tern-{name}"))
}

/// The arguments that print the build settings of `scheme`, as tern builds
/// it.
pub fn settings_arguments(container: &Container, scheme: &str, derived: &Path) -> Vec<String> {
    let mut arguments = common_arguments(container, scheme, derived);
    arguments.extend(["-showBuildSettings".to_owned(), "-json".to_owned()]);
    arguments
}

/// The arguments that build `scheme` for this Mac.
pub fn build_arguments(container: &Container, scheme: &str, derived: &Path) -> Vec<String> {
    let mut arguments = common_arguments(container, scheme, derived);
    arguments.extend([
        "-destination".to_owned(),
        "platform=macOS".to_owned(),
        "build".to_owned(),
    ]);
    arguments
}

fn common_arguments(container: &Container, scheme: &str, derived: &Path) -> Vec<String> {
    let mut arguments: Vec<String> = container.arguments().into();
    arguments.extend([
        "-scheme".to_owned(),
        scheme.to_owned(),
        "-configuration".to_owned(),
        CONFIGURATION.to_owned(),
        "-derivedDataPath".to_owned(),
        derived.to_string_lossy().into_owned(),
    ]);
    arguments
}

/// The lines a build printed, the last [`BuildLog::KEPT`] of them.
#[derive(Debug, Clone, Default)]
pub struct BuildLog {
    lines: VecDeque<String>,
    /// The errors among them, kept past the lines that scrolled away.
    errors: Vec<String>,
}

impl BuildLog {
    pub const KEPT: usize = 4000;

    pub fn push(&mut self, line: String) {
        if is_error(&line) && !self.errors.contains(&line) {
            self.errors.push(line.clone());
        }
        if self.lines.len() == Self::KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub fn lines(&self) -> impl ExactSizeIterator<Item = &String> + DoubleEndedIterator {
        self.lines.iter()
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Whether `line` reports a build error, as Xcode's log marks one.
pub fn is_error(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("error:") || line.contains(": error:") || line.contains(": fatal error:")
}

/// An error line as the picker shows it: from the file's name on, without
/// the folders before it, which are the thread's own.
pub fn short_error(line: &str) -> &str {
    let line = line.trim();
    match line
        .find(": error:")
        .or_else(|| line.find(": fatal error:"))
    {
        Some(at) => match line[..at].rfind('/') {
            Some(slash) => &line[slash + 1..],
            None => line,
        },
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(kind: ContainerKind, path: &str) -> Container {
        Container {
            kind,
            path: PathBuf::from(path),
        }
    }

    #[test]
    fn a_folder_offers_its_workspaces_over_their_projects_nearest_first() {
        let list = |dir: &Path| -> Vec<PathBuf> {
            let names: &[&str] = match dir.to_str().unwrap() {
                "/repo" => &[
                    "/repo/App.xcodeproj",
                    "/repo/App.xcworkspace",
                    "/repo/Pods",
                    "/repo/macOS",
                    "/repo/.git",
                    "/repo/README.md",
                ],
                "/repo/macOS" => &["/repo/macOS/Mac.xcodeproj", "/repo/macOS/Sources"],
                "/repo/Pods" => &["/repo/Pods/Pods.xcodeproj"],
                _ => &[],
            };
            names.iter().map(PathBuf::from).collect()
        };
        assert_eq!(
            find_containers(Path::new("/repo"), list),
            [
                container(ContainerKind::Workspace, "/repo/App.xcworkspace"),
                container(ContainerKind::Project, "/repo/macOS/Mac.xcodeproj"),
            ]
        );
    }

    #[test]
    fn schemes_come_from_a_project_or_a_workspace() {
        let project = r#"{"project":{"name":"Sample","schemes":["Sample","SampleKit"],"targets":["Sample"]}}"#;
        assert_eq!(schemes(project), ["Sample", "SampleKit"]);
        let workspace = r#"{"workspace":{"name":"App","schemes":["App"]}}"#;
        assert_eq!(schemes(workspace), ["App"]);
        assert!(schemes("xcodebuild: error: no project").is_empty());
    }

    #[test]
    fn only_an_app_that_builds_for_macos_is_offered() {
        let settings = |product_type: &str, platforms: &str| {
            format!(
                r#"[{{"action":"build","target":"Sample","buildSettings":{{
                    "PRODUCT_TYPE":"{product_type}","SUPPORTED_PLATFORMS":"{platforms}",
                    "WRAPPER_EXTENSION":"app","FULL_PRODUCT_NAME":"Sample.app",
                    "BUILT_PRODUCTS_DIR":"/dd/Build/Products/Debug"}}}}]"#
            )
        };
        assert_eq!(
            mac_product(&settings("com.apple.product-type.application", "macosx")),
            Some(MacProduct {
                target: "Sample".into(),
                app: PathBuf::from("/dd/Build/Products/Debug/Sample.app"),
            })
        );
        // A multiplatform app builds for macOS too.
        assert!(
            mac_product(&settings(
                "com.apple.product-type.application",
                "iphoneos iphonesimulator macosx"
            ))
            .is_some()
        );
        assert_eq!(
            mac_product(&settings(
                "com.apple.product-type.application",
                "iphoneos iphonesimulator"
            )),
            None
        );
        assert_eq!(
            mac_product(&settings("com.apple.product-type.framework", "macosx")),
            None
        );
    }

    #[test]
    fn tern_builds_into_its_own_derived_data_beside_xcodes() {
        let home = Path::new("/Users/me");
        let project = container(ContainerKind::Project, "/repo/My App.xcodeproj");
        let default = derived_data_root(None, home);
        assert_eq!(
            default,
            Path::new("/Users/me/Library/Developer/Xcode/DerivedData")
        );
        assert_eq!(
            derived_data(&default, &project),
            Path::new("/Users/me/Library/Developer/Xcode/DerivedData/tern-My-App")
        );
        assert_eq!(
            derived_data_root(Some("/Volumes/Dev/DerivedData"), home),
            Path::new("/Volumes/Dev/DerivedData")
        );
        assert_eq!(
            derived_data_root(Some("~/DD"), home),
            Path::new("/Users/me/DD")
        );
        assert_eq!(derived_data_root(Some(" "), home), default);
    }

    #[test]
    fn a_build_is_for_this_mac_in_debug() {
        let project = container(ContainerKind::Project, "/repo/Sample.xcodeproj");
        let derived = Path::new("/dd/tern-Sample");
        assert_eq!(
            build_arguments(&project, "Sample", derived),
            [
                "-project",
                "/repo/Sample.xcodeproj",
                "-scheme",
                "Sample",
                "-configuration",
                "Debug",
                "-derivedDataPath",
                "/dd/tern-Sample",
                "-destination",
                "platform=macOS",
                "build"
            ]
        );
        let workspace = container(ContainerKind::Workspace, "/repo/App.xcworkspace");
        let settings = settings_arguments(&workspace, "App", derived);
        assert_eq!(settings[..2], ["-workspace", "/repo/App.xcworkspace"]);
        assert_eq!(
            settings[settings.len() - 2..],
            ["-showBuildSettings", "-json"]
        );
    }

    #[test]
    fn the_log_keeps_its_errors_past_the_lines_it_drops() {
        let mut log = BuildLog::default();
        log.push("/repo/main.swift:3:5: error: cannot find 'x' in scope".into());
        log.push("/repo/main.swift:3:5: error: cannot find 'x' in scope".into());
        for index in 0..BuildLog::KEPT {
            log.push(format!("CompileSwift {index}"));
        }
        log.push("** BUILD FAILED **".into());
        assert_eq!(log.lines().len(), BuildLog::KEPT);
        assert_eq!(
            log.errors(),
            ["/repo/main.swift:3:5: error: cannot find 'x' in scope"]
        );
        assert!(is_error("error: unable to find a destination"));
        assert_eq!(
            short_error("/Volumes/Dev/repo/App/main.swift:27:18: error: cannot convert"),
            "main.swift:27:18: error: cannot convert"
        );
        assert_eq!(
            short_error("error: unable to find a destination"),
            "error: unable to find a destination"
        );
        assert!(!is_error("warning: deprecated"));
    }
}
