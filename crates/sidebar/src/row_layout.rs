//! Which line of a sidebar thread row shows what.
//!
//! Ported from `upstream/packages/client-runtime/src/threadRowLayout.ts`.
//! tern shows the items it has data for; ids it does not know are left out
//! when a layout is read.

use serde_json::{Map, Value, json};

/// A line of a thread row, or the place for items it does not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Top,
    Middle,
    Bottom,
    Hidden,
}

impl Line {
    pub const ALL: [Line; 4] = [Line::Top, Line::Middle, Line::Bottom, Line::Hidden];

    fn key(self) -> &'static str {
        match self {
            Line::Top => "top",
            Line::Middle => "middle",
            Line::Bottom => "bottom",
            Line::Hidden => "hidden",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// What a row can show. The stored ids never change, since settings keep
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Title,
    /// The project's two-letter badge.
    ProjectIcon,
    ProjectName,
    /// The machine the thread runs on.
    Environment,
    Branch,
    /// The linked pull requests.
    PullRequest,
    /// The provider's logo. Upstream stored it as `agents` before naming it.
    Agents,
    /// How long ago the thread was active, or its status, such as working.
    Time,
    /// Space that pushes the items after it to the end of the line.
    Spacer,
}

impl Item {
    /// The items the user places, in the order settings list them.
    pub const PLACEABLE: [Item; 8] = [
        Item::Title,
        Item::ProjectIcon,
        Item::ProjectName,
        Item::Environment,
        Item::Branch,
        Item::PullRequest,
        Item::Agents,
        Item::Time,
    ];

    fn key(self) -> &'static str {
        match self {
            Item::Title => "title",
            Item::ProjectIcon => "projectIcon",
            Item::ProjectName => "projectName",
            Item::Environment => "environment",
            Item::Branch => "branch",
            Item::PullRequest => "pullRequest",
            Item::Agents => "agents",
            Item::Time => "time",
            Item::Spacer => "spacer",
        }
    }

    /// The item a stored value names, such as `environment:wide`, whose
    /// form tern does not read.
    fn parse(stored: &str) -> Option<Self> {
        let id = stored.split(':').next()?;
        Self::PLACEABLE
            .into_iter()
            .chain([Item::Spacer])
            .find(|item| item.key() == id)
    }
}

/// The items of each line, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLayout {
    lines: [Vec<Item>; 4],
}

/// The card as upstream lays it out until the user changes it.
fn default_lines() -> [Vec<Item>; 4] {
    [
        vec![
            Item::ProjectIcon,
            Item::ProjectName,
            Item::Spacer,
            Item::Time,
        ],
        vec![Item::Title],
        vec![
            Item::Environment,
            Item::Spacer,
            Item::PullRequest,
            Item::Agents,
        ],
        vec![Item::Branch],
    ]
}

impl Default for RowLayout {
    fn default() -> Self {
        Self {
            lines: default_lines(),
        }
    }
}

impl RowLayout {
    /// The layout `stored` holds: its lines, with items it never names on
    /// their default line. Every item but a spacer shows once, and a hidden
    /// title goes back to the middle line.
    pub fn read(stored: &Map<String, Value>) -> Self {
        let line_values = |line: Line| -> Vec<Item> {
            stored
                .get(line.key())
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(Item::parse)
                .collect()
        };
        let any_stored = Line::ALL
            .into_iter()
            .any(|line| !line_values(line).is_empty());
        let mut layout = Self {
            lines: Default::default(),
        };
        let mut place = |line: Line, item: Item| {
            if item == Item::Spacer {
                if line != Line::Hidden {
                    layout.lines[line.index()].push(item);
                }
                return;
            }
            if layout.lines.iter().any(|items| items.contains(&item)) {
                return;
            }
            let line = if item == Item::Title && line == Line::Hidden {
                Line::Middle
            } else {
                line
            };
            layout.lines[line.index()].push(item);
        };
        let defaults = default_lines();
        for line in Line::ALL {
            let items = if any_stored {
                line_values(line)
            } else {
                defaults[line.index()].clone()
            };
            for item in items {
                place(line, item);
            }
        }
        for line in Line::ALL {
            for &item in &defaults[line.index()] {
                if item != Item::Spacer {
                    place(line, item);
                }
            }
        }
        layout
    }

    /// The layout as settings keep it: `{}` while it is the default, so a
    /// later change to the default still reaches it.
    pub fn stored(&self) -> Value {
        if *self == Self::default() {
            return json!({});
        }
        let lines: Map<String, Value> = Line::ALL
            .into_iter()
            .map(|line| {
                let items: Vec<&str> = self.lines[line.index()]
                    .iter()
                    .map(|item| item.key())
                    .collect();
                (line.key().to_owned(), json!(items))
            })
            .collect();
        Value::Object(lines)
    }

    /// The items `line` holds, in order.
    pub fn items(&self, line: Line) -> &[Item] {
        &self.lines[line.index()]
    }

    /// The line `item` is on.
    pub fn line_of(&self, item: Item) -> Line {
        Line::ALL
            .into_iter()
            .find(|line| self.lines[line.index()].contains(&item))
            .unwrap_or(Line::Hidden)
    }

    /// Moves `item` onto `line`, at the end of what sits before the line's
    /// spacer, so it joins the left of the line instead of being pushed to
    /// its right edge; on a line without a spacer, at its end. The title
    /// cannot be hidden.
    pub fn move_item(&mut self, item: Item, line: Line) {
        if item == Item::Spacer || (item == Item::Title && line == Line::Hidden) {
            return;
        }
        if self.line_of(item) == line {
            return;
        }
        for items in &mut self.lines {
            items.retain(|placed| *placed != item);
        }
        let items = &mut self.lines[line.index()];
        let at = items
            .iter()
            .position(|placed| *placed == Item::Spacer)
            .unwrap_or(items.len());
        items.insert(at, item);
    }

    /// Puts every item back on its default line, in its default order.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// What each line of one row holds, or `None` for a line that folds
    /// away.
    ///
    /// A middle or bottom line with nothing to show but the provider folds,
    /// and the provider joins the title's line. In a project's group the
    /// project's badge and name say nothing the group's header does not, so
    /// they are left out, and a top line left with nothing but the time
    /// folds too, its time joining the title's line. `shows` says whether
    /// the thread has something to show for an item, such as a pull
    /// request.
    ///
    /// Ported from `resolveSidebarRowLines`.
    pub fn row_lines(&self, grouped: bool, shows: impl Fn(Item) -> bool) -> RowLines {
        let visible = |line: Line| -> Vec<Item> {
            self.lines[line.index()]
                .iter()
                .copied()
                .filter(|item| !(grouped && matches!(item, Item::ProjectIcon | Item::ProjectName)))
                .collect()
        };
        let lines = [
            visible(Line::Top),
            visible(Line::Middle),
            visible(Line::Bottom),
        ];
        let title_line = lines
            .iter()
            .position(|items| items.contains(&Item::Title))
            .unwrap_or(1);
        // Items that may join the title's line when theirs folds.
        let movable =
            |line: usize, item: Item| item == Item::Agents || (line == 0 && item == Item::Time);
        let folds = |line: usize| {
            let may_fold = line != 0 || grouped;
            may_fold
                && line != title_line
                && !lines[line]
                    .iter()
                    .any(|&item| item != Item::Spacer && !movable(line, item) && shows(item))
        };
        let folded: Vec<usize> = (0..3).filter(|&line| folds(line)).collect();
        let joining: Vec<Item> = folded
            .iter()
            .flat_map(|&line| {
                lines[line]
                    .iter()
                    .copied()
                    .filter(move |&item| movable(line, item))
            })
            .collect();
        let mut resolved: [Option<Vec<Item>>; 3] = lines.map(Some);
        for line in folded {
            resolved[line] = None;
        }
        if let Some(Some(title)) = resolved.get_mut(title_line) {
            title.extend(joining);
        }
        let [top, middle, bottom] = resolved;
        RowLines {
            top,
            middle,
            bottom,
        }
    }
}

/// The lines one row shows. A line that folds away is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLines {
    pub top: Option<Vec<Item>>,
    pub middle: Option<Vec<Item>>,
    pub bottom: Option<Vec<Item>>,
}

impl RowLines {
    /// The lines that show, top first.
    pub fn shown(&self) -> impl Iterator<Item = &[Item]> {
        [&self.top, &self.middle, &self.bottom]
            .into_iter()
            .flatten()
            .map(Vec::as_slice)
    }

    pub fn count(&self) -> usize {
        self.shown().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> RowLayout {
        RowLayout::read(&serde_json::from_str(text).unwrap())
    }

    #[test]
    fn an_empty_layout_is_the_default() {
        assert_eq!(read("{}"), RowLayout::default());
        assert_eq!(RowLayout::default().stored(), json!({}));
    }

    #[test]
    fn items_a_layout_leaves_out_take_their_default_line() {
        let layout = read(
            r#"{"top": ["time", "terminals", "time"], "middle": ["title:wrap"],
                "bottom": ["agents", "spacer"], "hidden": ["projectIcon", "title"]}"#,
        );
        assert_eq!(layout.items(Line::Top), [Item::Time, Item::ProjectName]);
        assert_eq!(layout.items(Line::Middle), [Item::Title]);
        assert_eq!(
            layout.items(Line::Bottom),
            [
                Item::Agents,
                Item::Spacer,
                Item::Environment,
                Item::PullRequest
            ]
        );
        assert_eq!(
            layout.items(Line::Hidden),
            [Item::ProjectIcon, Item::Branch]
        );
    }

    #[test]
    fn a_moved_item_joins_the_left_of_its_line() {
        let mut layout = RowLayout::default();
        layout.move_item(Item::Branch, Line::Bottom);
        assert_eq!(
            layout.items(Line::Bottom),
            [
                Item::Environment,
                Item::Branch,
                Item::Spacer,
                Item::PullRequest,
                Item::Agents
            ]
        );
        layout.move_item(Item::Environment, Line::Hidden);
        layout.move_item(Item::Environment, Line::Bottom);
        assert_eq!(
            layout.items(Line::Bottom),
            [
                Item::Branch,
                Item::Environment,
                Item::Spacer,
                Item::PullRequest,
                Item::Agents
            ]
        );
        layout.move_item(Item::Time, Line::Middle);
        assert_eq!(layout.items(Line::Middle), [Item::Title, Item::Time]);
        layout.reset();
        assert_eq!(layout, RowLayout::default());
    }

    #[test]
    fn the_title_cannot_be_hidden() {
        let mut layout = RowLayout::default();
        layout.move_item(Item::Title, Line::Hidden);
        assert_eq!(layout.line_of(Item::Title), Line::Middle);
        layout.move_item(Item::Title, Line::Top);
        assert_eq!(layout.line_of(Item::Title), Line::Top);
        assert_eq!(read(&layout.stored().to_string()), layout);
    }

    #[test]
    fn a_line_with_only_the_provider_folds_into_the_title_line() {
        let layout = RowLayout::default();
        let lines = layout.row_lines(false, |item| item == Item::Agents || item == Item::Time);
        assert_eq!(
            lines.top,
            Some(vec![
                Item::ProjectIcon,
                Item::ProjectName,
                Item::Spacer,
                Item::Time
            ])
        );
        assert_eq!(lines.middle, Some(vec![Item::Title, Item::Agents]));
        assert_eq!(lines.bottom, None);
    }

    #[test]
    fn a_grouped_row_puts_its_time_beside_the_title() {
        let layout = RowLayout::default();
        let lines = layout.row_lines(true, |_| true);
        assert_eq!(lines.top, None);
        assert_eq!(lines.middle, Some(vec![Item::Title, Item::Time]));
        assert_eq!(
            lines.bottom,
            Some(vec![
                Item::Environment,
                Item::Spacer,
                Item::PullRequest,
                Item::Agents
            ])
        );
        assert_eq!(lines.count(), 2);
    }
}
