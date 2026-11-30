//! Where the Xcode that tern reads simulator art from keeps it.
//!
//! tern finds Xcode as `xcrun` does, through `DEVELOPER_DIR` and then
//! `xcode-select -p`, unless the user chose one. A device's frame comes from
//! the DeviceKit chrome bundles Xcode installs. Current versions install
//! them for every user in `/Library/Developer/DeviceKit/Chrome`, where
//! CoreSimulator reads them, and not inside the app.

use std::path::{Path, PathBuf};

/// Where Xcode installs DeviceKit chrome bundles for every user.
pub const SHARED_CHROME_DIR: &str = "/Library/Developer/DeviceKit/Chrome";

/// The developer folder of `path`, an Xcode app or a developer folder, as
/// `DEVELOPER_DIR` takes either.
pub fn developer_dir(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|extension| extension == "app") {
        path.join("Contents/Developer")
    } else {
        path.to_path_buf()
    }
}

/// The developer folder of the Xcode to use: the one the user `chosen`,
/// else the `DEVELOPER_DIR` in the environment, else the one `xcode-select
/// -p` prints, which `selected` asks for only when it is needed.
pub fn pick_developer_dir(
    chosen: Option<&str>,
    environment: Option<&str>,
    selected: impl FnOnce() -> Option<String>,
) -> Option<PathBuf> {
    let given = |path: Option<&str>| {
        path.map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| developer_dir(Path::new(path)))
    };
    given(chosen).or_else(|| given(environment)).or_else(|| {
        let selected = selected()?;
        let selected = selected.trim();
        (!selected.is_empty()).then(|| PathBuf::from(selected))
    })
}

/// The Xcode app a developer folder is in, or `None` for one outside an app,
/// such as the Command Line Tools.
pub fn xcode_app(developer_dir: &Path) -> Option<PathBuf> {
    if !developer_dir.ends_with("Contents/Developer") {
        return None;
    }
    let app = developer_dir.parent()?.parent()?;
    app.extension()
        .is_some_and(|extension| extension == "app")
        .then(|| app.to_path_buf())
}

/// The folders to look for chrome bundles in, for the Xcode with
/// `developer_dir`: its own first, then where it installs them for everyone.
pub fn chrome_dirs(developer_dir: &Path) -> Vec<PathBuf> {
    vec![
        developer_dir.join("Library/Developer/DeviceKit/Chrome"),
        PathBuf::from(SHARED_CHROME_DIR),
    ]
}

/// The bundle that holds the chrome `identifier`, such as `phone15.devicechrome`
/// for `com.apple.dt.devicekit.chrome.phone15`.
pub fn chrome_bundle_name(identifier: &str) -> Option<String> {
    let name = identifier.strip_prefix("com.apple.dt.devicekit.chrome.")?;
    (!name.is_empty() && !name.contains('/')).then(|| format!("{name}.devicechrome"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_or_its_developer_folder_names_the_same_xcode() {
        let app = Path::new("/Applications/Xcode-beta.app");
        let developer = developer_dir(app);
        assert_eq!(
            developer,
            Path::new("/Applications/Xcode-beta.app/Contents/Developer")
        );
        assert_eq!(developer_dir(&developer), developer);
        assert_eq!(xcode_app(&developer).as_deref(), Some(app));
        // The Command Line Tools have no app, and no simulators.
        let tools = Path::new("/Library/Developer/CommandLineTools");
        assert_eq!(developer_dir(tools), tools);
        assert_eq!(
            xcode_app(Path::new("/Library/Developer/CommandLineTools")),
            None
        );
    }

    #[test]
    fn a_chosen_xcode_wins_then_the_environment_then_xcode_select() {
        let selected = || Some("/Applications/Xcode.app/Contents/Developer\n".to_owned());
        let asked = std::cell::Cell::new(false);
        let ask = || {
            asked.set(true);
            selected()
        };
        assert_eq!(
            pick_developer_dir(Some("/Applications/Xcode-beta.app"), Some("/x"), ask),
            Some(PathBuf::from(
                "/Applications/Xcode-beta.app/Contents/Developer"
            ))
        );
        // xcode-select is not run when the answer is already known.
        assert!(!asked.get());
        assert_eq!(
            pick_developer_dir(None, Some("/Applications/Xcode-beta.app"), selected),
            Some(PathBuf::from(
                "/Applications/Xcode-beta.app/Contents/Developer"
            ))
        );
        // An empty setting or variable counts as none.
        assert_eq!(
            pick_developer_dir(Some(" "), Some(""), selected),
            Some(PathBuf::from("/Applications/Xcode.app/Contents/Developer"))
        );
        assert_eq!(pick_developer_dir(None, None, || None), None);
    }

    #[test]
    fn chrome_is_looked_for_in_xcode_then_where_it_installs_it() {
        let dirs = chrome_dirs(Path::new("/Applications/Xcode.app/Contents/Developer"));
        assert_eq!(
            dirs[0],
            Path::new(
                "/Applications/Xcode.app/Contents/Developer/Library/Developer/DeviceKit/Chrome"
            )
        );
        assert_eq!(dirs[1], Path::new(SHARED_CHROME_DIR));
    }

    #[test]
    fn a_chrome_identifier_names_its_bundle() {
        assert_eq!(
            chrome_bundle_name("com.apple.dt.devicekit.chrome.phone15").as_deref(),
            Some("phone15.devicechrome")
        );
        assert_eq!(chrome_bundle_name("com.apple.dt.devicekit.chrome."), None);
        assert_eq!(
            chrome_bundle_name("com.apple.dt.devicekit.chrome.../x"),
            None
        );
        assert_eq!(chrome_bundle_name("phone15"), None);
    }
}
