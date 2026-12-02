//! Pierre's file icons, which upstream's file tree draws (`@pierre/trees`
//! 1.0.0, Apache-2.0; see `assets/file-icons/LICENSE.md`), in the colors
//! `tern_explorer::icons` picks.

use gpui_kit::component::{ActiveTheme as _, Icon, IconName};
use gpui_kit::*;
use tern_explorer::icons;

/// The SVG of the icon `token`.
fn svg(token: &str) -> &'static [u8] {
    match token {
        "astro" => include_bytes!("../assets/file-icons/astro.svg"),
        "babel" => include_bytes!("../assets/file-icons/babel.svg"),
        "bash" => include_bytes!("../assets/file-icons/bash.svg"),
        "biome" => include_bytes!("../assets/file-icons/biome.svg"),
        "bootstrap" => include_bytes!("../assets/file-icons/bootstrap.svg"),
        "browserslist" => include_bytes!("../assets/file-icons/browserslist.svg"),
        "bun" => include_bytes!("../assets/file-icons/bun.svg"),
        "c" => include_bytes!("../assets/file-icons/c.svg"),
        "claude" => include_bytes!("../assets/file-icons/claude.svg"),
        "cpp" => include_bytes!("../assets/file-icons/cpp.svg"),
        "css" => include_bytes!("../assets/file-icons/css.svg"),
        "database" => include_bytes!("../assets/file-icons/database.svg"),
        "docker" => include_bytes!("../assets/file-icons/docker.svg"),
        "eslint" => include_bytes!("../assets/file-icons/eslint.svg"),
        "font" => include_bytes!("../assets/file-icons/font.svg"),
        "git" => include_bytes!("../assets/file-icons/git.svg"),
        "go" => include_bytes!("../assets/file-icons/go.svg"),
        "graphql" => include_bytes!("../assets/file-icons/graphql.svg"),
        "html" => include_bytes!("../assets/file-icons/html.svg"),
        "image" => include_bytes!("../assets/file-icons/image.svg"),
        "javascript" => include_bytes!("../assets/file-icons/javascript.svg"),
        "json" => include_bytes!("../assets/file-icons/json.svg"),
        "markdown" => include_bytes!("../assets/file-icons/markdown.svg"),
        "mcp" => include_bytes!("../assets/file-icons/mcp.svg"),
        "nextjs" => include_bytes!("../assets/file-icons/nextjs.svg"),
        "npm" => include_bytes!("../assets/file-icons/npm.svg"),
        "oxc" => include_bytes!("../assets/file-icons/oxc.svg"),
        "postcss" => include_bytes!("../assets/file-icons/postcss.svg"),
        "prettier" => include_bytes!("../assets/file-icons/prettier.svg"),
        "python" => include_bytes!("../assets/file-icons/python.svg"),
        "react" => include_bytes!("../assets/file-icons/react.svg"),
        "ruby" => include_bytes!("../assets/file-icons/ruby.svg"),
        "rust" => include_bytes!("../assets/file-icons/rust.svg"),
        "sass" => include_bytes!("../assets/file-icons/sass.svg"),
        "stylelint" => include_bytes!("../assets/file-icons/stylelint.svg"),
        "svelte" => include_bytes!("../assets/file-icons/svelte.svg"),
        "svg" => include_bytes!("../assets/file-icons/svg.svg"),
        "svgo" => include_bytes!("../assets/file-icons/svgo.svg"),
        "swift" => include_bytes!("../assets/file-icons/swift.svg"),
        "table" => include_bytes!("../assets/file-icons/table.svg"),
        "tailwind" => include_bytes!("../assets/file-icons/tailwind.svg"),
        "terraform" => include_bytes!("../assets/file-icons/terraform.svg"),
        "text" => include_bytes!("../assets/file-icons/text.svg"),
        "typescript" => include_bytes!("../assets/file-icons/typescript.svg"),
        "vite" => include_bytes!("../assets/file-icons/vite.svg"),
        "vscode" => include_bytes!("../assets/file-icons/vscode.svg"),
        "vue" => include_bytes!("../assets/file-icons/vue.svg"),
        "wasm" => include_bytes!("../assets/file-icons/wasm.svg"),
        "webpack" => include_bytes!("../assets/file-icons/webpack.svg"),
        "yml" => include_bytes!("../assets/file-icons/yml.svg"),
        "zig" => include_bytes!("../assets/file-icons/zig.svg"),
        "zip" => include_bytes!("../assets/file-icons/zip.svg"),
        _ => include_bytes!("../assets/file-icons/default.svg"),
    }
}

/// The icon of the file called `name`, 16px, in its color. An ignored
/// file's icon is drawn at half strength, as Pierre draws it.
pub fn file_icon(name: &str, ignored: bool, cx: &App) -> Icon {
    let token = icons::token(name);
    let theme = cx.theme();
    let color = match icons::hue(token) {
        Some(hue) => rgb(hue.rgb(theme.mode.is_dark())).into(),
        None => theme.muted_foreground,
    };
    Icon::default()
        .data(svg(token))
        .size(px(16.))
        .text_color(if ignored { color.opacity(0.5) } else { color })
}

/// A folder's icon in a menu, 16px and muted, at half strength when the
/// folder is ignored.
pub fn folder_icon(ignored: bool, cx: &App) -> Icon {
    let color = cx.theme().muted_foreground;
    Icon::new(IconName::Folder)
        .size(px(16.))
        .text_color(if ignored { color.opacity(0.5) } else { color })
}

/// Pierre's chevron, pointing down for an open folder and right for a
/// closed one.
pub fn chevron(open: bool, cx: &App) -> Icon {
    let icon = Icon::default()
        .data(include_bytes!("../assets/file-icons/chevron.svg"))
        .size(px(16.))
        .text_color(cx.theme().muted_foreground);
    if open {
        icon
    } else {
        icon.rotate(radians(-std::f32::consts::FRAC_PI_2))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_the_rules_pick_is_bundled() {
        for token in tern_explorer::icons::TOKENS {
            let bundled = super::svg(token);
            if *token != "default" {
                assert_ne!(bundled, super::svg("default"), "{token}");
            }
        }
    }
}
