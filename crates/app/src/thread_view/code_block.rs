//! A code block in the conversation, as upstream's `MarkdownCodeBlock`
//! (`upstream/apps/web/src/components/chat/MarkdownCodeBlock.tsx`): a header
//! row with the language's badge on the left and the wrap toggle and copy
//! button on the right, over the colored code.
//!
//! The text view draws code blocks with its actions pinned to the top right,
//! so the conversation's Markdown takes its code fences out of the text view
//! and draws them here, with the code itself in a text view of its own.

use std::collections::HashSet;

use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, TextView, markdown_ast};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use tern_ui::l10n::t;
use tern_ui::look::{self, Lucide};

/// The name the conversation's code blocks parse under.
pub(super) const NAME: &str = "tern-code-block";

/// The height of the row over the code, `chat-markdown-codeblock-header`.
const HEADER_HEIGHT: f32 = 30.;

/// A code fence as parsed.
struct Fence {
    lang: SharedString,
    code: SharedString,
}

/// The code blocks whose long lines run on instead of wrapping, by the
/// message and where the block starts in it. Lines wrap by default, as
/// upstream's; the choice lasts while the app runs.
#[derive(Default)]
struct Unwrapped(HashSet<(SharedString, usize)>);

impl Global for Unwrapped {}

/// Takes a code fence out of the Markdown, for [`render`] to draw.
pub(super) fn parse(
    node: &markdown_ast::Node,
    parse: &MarkdownParseContext<'_>,
) -> Option<MarkdownNode> {
    let markdown_ast::Node::Code(code) = node else {
        return None;
    };
    let fence = Fence {
        lang: code.lang.clone().unwrap_or_default().into(),
        code: code.value.clone().into(),
    };
    Some(
        MarkdownNode::new(NAME, fence)
            .text(code.value.clone())
            .markdown(parse.node_source(node).unwrap_or_default().to_owned()),
    )
}

/// The code block `node` of the message `message`.
pub(super) fn render(
    message: &SharedString,
    node: &MarkdownNode,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(fence) = node.data::<Fence>() else {
        return div().into_any_element();
    };
    let start = node.source_range().map_or(0, |range| range.start);
    let key = (message.clone(), start);
    let wrap = !cx
        .try_global::<Unwrapped>()
        .is_some_and(|unwrapped| unwrapped.0.contains(&key));
    let theme = cx.theme();
    let strings = t(cx);
    let code = fence.code.clone();
    let id = SharedString::from(format!("{message}-code-{start}"));

    let header = h_flex()
        .h(px(HEADER_HEIGHT))
        .pt(px(6.))
        .pr(px(6.))
        .pl_3()
        .items_center()
        .justify_between()
        .gap_2()
        .child(badge(&fence.lang, cx))
        .child(
            h_flex()
                .gap_0p5()
                .child(
                    look::icon_button(
                        SharedString::from(format!("{id}-wrap")),
                        Lucide::TextWrap,
                        if wrap {
                            strings.code_wrap_off_tooltip
                        } else {
                            strings.code_wrap_on_tooltip
                        },
                    )
                    .selected(wrap)
                    .on_click(move |_, window, cx| {
                        let unwrapped = &mut cx.default_global::<Unwrapped>().0;
                        if !unwrapped.remove(&key) {
                            unwrapped.insert(key.clone());
                        }
                        window.refresh();
                    }),
                )
                .child(
                    look::icon_button(
                        SharedString::from(format!("{id}-copy")),
                        Lucide::Copy,
                        strings.copy_code_tooltip,
                    )
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()))
                    }),
                ),
        );

    let mut style = StyleRefinement::default()
        .bg(transparent_black())
        .border_0()
        .rounded_none()
        .pt(px(12.8))
        .pb(px(12.8))
        .px(px(14.4))
        .text_size(rems(0.8125))
        .line_height(relative(1.375));
    if !wrap {
        style = style.whitespace_nowrap();
    }
    // Empty actions keep the text view from drawing the language in the
    // code's corner; the header already shows it.
    let body = TextView::markdown(ElementId::Name(id.clone()), fenced(fence))
        .code_block_actions(|_, _, _| div())
        .selectable(true)
        .style(gpui_kit::component::text::TextViewStyle::default().code_block(style));

    v_flex()
        .w_full()
        .overflow_hidden()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(look::code_border(cx))
        .bg(look::code_surface(cx))
        .text_color(theme.foreground)
        .child(header)
        .child(
            div()
                .id(SharedString::from(format!("{id}-scroll")))
                .w_full()
                .map(|this| {
                    if wrap {
                        this.child(body)
                    } else {
                        // Unwrapped, the code is as wide as its longest line
                        // and scrolls sideways, as upstream's `pre`.
                        this.flex()
                            .flex_row()
                            .overflow_x_scroll()
                            .child(div().flex_none().min_w_full().child(body))
                    }
                }),
        )
        .into_any_element()
}

/// The language's badge, upstream's language icon chip: its short name in a
/// small square.
fn badge(lang: &str, cx: &App) -> AnyElement {
    let Some(short) = short_name(lang) else {
        return div().into_any_element();
    };
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(14.))
        .min_w(px(14.))
        .px(px(2.))
        .rounded(px(3.))
        .bg(theme.info.opacity(0.15))
        .text_color(theme.info)
        .text_size(px(8.))
        .line_height(px(14.))
        .font_weight(FontWeight::BOLD)
        .child(short)
        .into_any_element()
}

/// What a language's badge says: a known language's usual short name, or the
/// first letters of another, in capitals.
fn short_name(lang: &str) -> Option<SharedString> {
    let lang = lang.trim().to_ascii_lowercase();
    if lang.is_empty() {
        return None;
    }
    let short = match lang.as_str() {
        "typescript" | "ts" => "TS",
        "tsx" => "TSX",
        "javascript" | "js" | "mjs" | "cjs" => "JS",
        "jsx" => "JSX",
        "python" | "py" => "PY",
        "rust" | "rs" => "RS",
        "bash" | "sh" | "shell" | "zsh" | "console" => "SH",
        "swift" => "SW",
        "go" | "golang" => "GO",
        "json" | "jsonc" => "{}",
        "yaml" | "yml" => "YML",
        "toml" => "TOML",
        "html" => "HTML",
        "css" => "CSS",
        "diff" | "patch" => "DIFF",
        "markdown" | "md" => "MD",
        other => {
            return Some(
                other
                    .chars()
                    .take(3)
                    .collect::<String>()
                    .to_uppercase()
                    .into(),
            );
        }
    };
    Some(short.into())
}

/// `fence` as Markdown again, for the text view that colors its code. The
/// fence is longer than any run of backticks in the code, so the code cannot
/// close it.
fn fenced(fence: &Fence) -> SharedString {
    let longest = fence
        .code
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{}\n{}\n{ticks}", fence.lang, fence.code).into()
}
