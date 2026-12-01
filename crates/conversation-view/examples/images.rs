//! The conversation's images, a code block and the file panel, with no
//! server: `cargo run -p tern-conversation-view --example images`. A click
//! on an image opens the viewer among the others, and a right click opens
//! the image's menu, as in a thread.

use std::io::Cursor;
use std::sync::Arc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::image_viewer::{self as logic, ImageFacts};
use tern_conversation_view::file_panel::{FileMenu, FilePanel};
use tern_conversation_view::images::{self, ImageHost, Items, SentImages, Source, ViewerItem};
use tern_conversation_view::{code_block, viewer};
use tern_ui::text;

/// An answer with a code block, as an agent writes one.
const ANSWER: &str = "The loop reads each line and prints it:\n\n\
```rust\nfor line in input.lines() {\n    println!(\"{line}\");\n}\n```\n";

/// The file the panel shows, as the server reads one.
const FILE: &str = "fn main() {\n    let input = std::io::read_to_string(std::io::stdin()).unwrap();\n    for line in input.lines() {\n        println!(\"{line}\");\n    }\n}\n";

/// The window's content: three images, a code block, and a file.
struct Example {
    items: Items,
    sent: SentImages,
    file: FilePanel,
    viewer: Option<(Entity<viewer::ImageViewer<Example>>, Subscription)>,
    menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
}

impl Example {
    fn new() -> Self {
        let items: Vec<ViewerItem> = [(160, "blue.png"), (40, "red.png"), (100, "violet.png")]
            .into_iter()
            .filter_map(|(blue, name)| {
                Some(ViewerItem {
                    name: name.into(),
                    source: Source::Image(sample(blue)?),
                    location: None,
                })
            })
            .collect();
        Self {
            items: items.into(),
            sent: SentImages::default(),
            file: FilePanel::new("/w/tern/src/main.rs".into(), Some(3), FILE.into(), false),
            viewer: None,
            menu: None,
        }
    }
}

/// A gradient over `blue`, as a pasted screenshot.
fn sample(blue: u8) -> Option<Arc<Image>> {
    let image = image::RgbImage::from_fn(320, 200, |x, y| {
        image::Rgb([(x * 255 / 320) as u8, (y * 255 / 200) as u8, blue])
    });
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

impl ImageHost for Example {
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sent, host) = (self.sent.clone(), cx.weak_entity());
        let viewer = cx.new(|cx| viewer::ImageViewer::new(items, index, sent, host, cx));
        viewer.read(cx).focus_handle().focus(window, cx);
        let closed = cx.subscribe(&viewer, |this, _, _: &viewer::Close, cx| {
            this.viewer = None;
            cx.notify();
        });
        self.viewer = Some((viewer, closed));
        cx.notify();
    }

    fn open_image_menu(
        &mut self,
        items: Items,
        index: usize,
        in_viewer: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        let groups = logic::menu_items(ImageFacts {
            in_viewer,
            location: item.location.as_ref(),
            folder: None,
            file_here: item.local_file().is_some(),
        });
        let host = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            images::image_menu(menu, &groups, &items, index, None, &host, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            if let Some((viewer, _)) = &this.viewer {
                viewer.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = cx.weak_entity();
        let (radius, border) = (cx.theme().radius, cx.theme().border);
        let tiles = self.items.iter().enumerate().filter_map(|(index, item)| {
            let Source::Image(image) = &item.source else {
                return None;
            };
            let tile = div()
                .id(("image", index))
                .flex_none()
                .size(px(96.))
                .overflow_hidden()
                .rounded(radius)
                .border_1()
                .border_color(border)
                .child(
                    img(image.clone())
                        .size_full()
                        .rounded(radius)
                        .object_fit(ObjectFit::Cover),
                );
            Some(images::viewable(tile, &self.items, index, &host))
        });
        let message: SharedString = "answer".into();
        let answer = TextView::markdown("answer", ANSWER)
            .selectable(true)
            .markdown_block_parser(code_block::parse)
            .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
                code_block::render(&message, node, window, cx)
            });
        let file = self.file.render(FileMenu::default(), window, cx);
        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .w(px(420.))
                    .h_full()
                    .p_4()
                    .gap_4()
                    .child(h_flex().gap_2().children(tiles))
                    .child(answer),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .child(file),
            )
            .children(
                self.viewer
                    .as_ref()
                    .map(|(viewer, _)| deferred(viewer.clone()).with_priority(viewer::PRIORITY)),
            )
            .children(self.menu.as_ref().map(|(menu, position, _)| {
                deferred(
                    anchored()
                        .position(*position)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu.clone()),
                )
                .with_priority(viewer::PRIORITY + 1)
            }))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            viewer::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(520.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example::new())
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
