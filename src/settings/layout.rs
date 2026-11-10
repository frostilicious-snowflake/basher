//! The pure layout model of the settings panel (task 027).
//!
//! ONE model drives everything: the renderer paints it, the mouse hit-test
//! consumes it, and the key handler walks its row list. No geometry is
//! duplicated anywhere else — a row's position, the button rectangles, and
//! the scroll offset all come from [`layout`], so focus and the hit-map can
//! never disagree about which rows are visible.

use ratatui::layout::{Position, Rect};

/// The visual kind of a settings row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A toggle chip: `[ ON ]` / `[ OFF ]` (the chip state is `SettingsRow::on`).
    Toggle,
    /// An editable text field (model id, API key, context limit, base URL).
    Text,
    /// A one-shot action ("Set up SearXNG…", "Save", "Cancel").
    Action,
    /// A read-only status line (not focusable).
    Info,
}

/// What activating a row does (Enter on it, or a click on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// Flip the AI mode chip (ON ⇄ OFF).
    ToggleAi,
    /// Start editing the model id.
    EditModel,
    /// Start editing the API key.
    EditApiKey,
    /// Start editing the context limit.
    EditContext,
    /// Flip the Web search chip.
    ToggleSearch,
    /// Flip the Journal chip (DC-024: command journal + snapshots).
    ToggleJournal,
    /// Open the SearXNG sub-flow (detect · fix · install).
    SetupSearxng,
    /// Cycle the theme (task 048); the change previews immediately and is
    /// saved with the rest of the draft.
    CycleTheme,
    /// Flip the Read-only chip.
    ToggleReadOnly,
    /// Save the draft (hot-reload, no restart).
    Save,
    /// Cancel: discard the draft.
    Cancel,
}

/// One row of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsRow {
    /// The row label (left column).
    pub label: String,
    /// The visual kind.
    pub kind: RowKind,
    /// What Enter/click does; `None` for Info rows (not focusable).
    pub action: Option<RowAction>,
    /// The main value text (model id, masked key, URL, …). Toggle rows
    /// carry the text that follows the chip.
    pub value: String,
    /// Secondary text on the same line (env hint, usage ring,
    /// "detect · fix · install").
    pub hint: Option<String>,
    /// Toggle rows: the current chip state.
    pub on: bool,
}

impl SettingsRow {
    /// A row constructor (keeps the model-building code readable).
    #[must_use]
    pub fn new(
        label: impl Into<String>,
        kind: RowKind,
        action: Option<RowAction>,
        value: impl Into<String>,
        hint: Option<String>,
        on: bool,
    ) -> Self {
        Self {
            label: label.into(),
            kind,
            action,
            value: value.into(),
            hint,
            on,
        }
    }
}

/// A named group of rows (AI / Tools / Behavior).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The section header text.
    pub title: String,
    /// The section's rows, in order.
    pub rows: Vec<SettingsRow>,
}

/// The full panel model: the sections plus the bottom-right buttons.
///
/// The buttons are part of the flat row list (so they get key focus and a
/// hit rect like any other row) but render on the button row instead of in
/// the scrollable viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelModel {
    /// The sections, in display order.
    pub sections: Vec<Section>,
    /// The bottom-right buttons (Save, Cancel).
    pub buttons: Vec<SettingsRow>,
}

impl PanelModel {
    /// All rows in walk order: the section rows, then the buttons. The
    /// indices of this list are the focus/hover/scroll row indices.
    #[must_use]
    pub fn flat_rows(&self) -> Vec<SettingsRow> {
        let mut rows = Vec::new();
        for section in &self.sections {
            rows.extend(section.rows.iter().cloned());
        }
        rows.extend(self.buttons.iter().cloned());
        rows
    }

    /// The flat index of the first button row (`None` when there are no
    /// buttons).
    #[must_use]
    pub fn first_button(&self) -> Option<usize> {
        (!self.buttons.is_empty()).then(|| self.flat_rows().len() - self.buttons.len())
    }

    /// The content items of the scrollable viewport, in display order:
    /// each section's title, its rows, and a blank separator line.
    #[must_use]
    pub fn content_items(&self) -> Vec<ContentItem> {
        let mut items = Vec::new();
        let mut row_idx = 0;
        for (si, section) in self.sections.iter().enumerate() {
            items.push(ContentItem::Title(si));
            for _ in &section.rows {
                items.push(ContentItem::Row(row_idx));
                row_idx += 1;
            }
            items.push(ContentItem::Gap);
        }
        items
    }
}

/// One line of the scrollable viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentItem {
    /// A section title; the index into `PanelModel::sections`.
    Title(usize),
    /// A row; the flat row index.
    Row(usize),
    /// A blank separator between sections.
    Gap,
}

/// The computed geometry of the panel at one size and scroll offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelLayout {
    /// The y of each content item (`None` = scrolled out of the viewport).
    pub item_y: Vec<Option<u16>>,
    /// The clamped scroll offset actually used.
    pub scroll: u16,
    /// The x where row values start.
    pub value_x: u16,
    /// The [Test] button rectangle on the Web search row (`None` when that
    /// row is scrolled out).
    pub test_rect: Option<Rect>,
    /// The [Save] button rectangle.
    pub save_rect: Rect,
    /// The [Cancel] button rectangle.
    pub cancel_rect: Rect,
    /// The hint row.
    pub hint_y: u16,
    /// The hit rectangle of each flat row (`None` = not visible).
    pub row_rects: Vec<Option<Rect>>,
    /// The flat index of the Web search row (the row that owns [Test]).
    pub test_row: Option<usize>,
}

/// What a mouse position lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// A row (its flat index).
    Row(usize),
    /// The [Test] button on the Web search row.
    Test,
    /// The [Save] button.
    Save,
    /// The [Cancel] button.
    Cancel,
    /// Nothing.
    None,
}

/// Compute the panel geometry. Pure: same model + size + scroll, same
/// layout — consumed by the renderer, the hit-test, and the focus logic.
#[must_use]
pub fn layout(width: u16, height: u16, model: &PanelModel, scroll: u16) -> PanelLayout {
    let button_y = height.saturating_sub(2);
    let hint_y = height.saturating_sub(1);
    let viewport_top: u16 = 2;
    // Content viewport: the rows between the title (row 0) and the
    // button row (height-2) / hint row (height-1).
    let viewport_h = height.saturating_sub(5);
    let items = model.content_items();
    let max_scroll = items.len().saturating_sub(viewport_h as usize) as u16;
    let scroll = scroll.min(max_scroll);

    let mut item_y = vec![None; items.len()];
    for (i, _) in items.iter().enumerate() {
        if (i as u16) >= scroll && (i as u16) < scroll.saturating_add(viewport_h) {
            item_y[i] = Some(viewport_top + (i as u16) - scroll);
        }
    }

    let rows = model.flat_rows();
    let mut row_rects = vec![None; rows.len()];
    for (i, item) in items.iter().enumerate() {
        if let ContentItem::Row(r) = item {
            if let Some(y) = item_y[i] {
                row_rects[*r] = Some(Rect::new(0, y, width, 1));
            }
        }
    }

    // Bottom-right buttons: [ Save ]  [ Cancel ]
    let cancel_rect = Rect::new(width.saturating_sub(10), button_y, 10, 1);
    let save_rect = Rect::new(width.saturating_sub(18), button_y, 8, 1);
    if let Some(first) = model.first_button() {
        row_rects[first] = Some(save_rect);
        row_rects[first + 1] = Some(cancel_rect);
    }

    // The [Test] button rides the Web search row's right edge.
    let test_row = rows
        .iter()
        .position(|row| row.action == Some(RowAction::ToggleSearch));
    let test_rect = test_row
        .and_then(|r| row_rects[r])
        .map(|row| Rect::new(row.x + row.width.saturating_sub(8), row.y, 6, 1));

    PanelLayout {
        item_y,
        scroll,
        // The label column is 14 cells wide (x4..x18); 20 leaves a gap for
        // the longest label ("Set up SearXNG…", 15 cells).
        value_x: 20,
        test_rect,
        save_rect,
        cancel_rect,
        hint_y,
        row_rects,
        test_row,
    }
}

impl PanelLayout {
    /// What a mouse position lands on (the buttons first: the [Test] button
    /// is a sub-rect of its row).
    #[must_use]
    pub fn hit_test(&self, x: u16, y: u16) -> HitTarget {
        let pos = Position { x, y };
        if self.test_rect.is_some_and(|rect| rect.contains(pos)) {
            return HitTarget::Test;
        }
        if self.save_rect.contains(pos) {
            return HitTarget::Save;
        }
        if self.cancel_rect.contains(pos) {
            return HitTarget::Cancel;
        }
        for (r, rect) in self.row_rects.iter().enumerate() {
            if rect.is_some_and(|rect| rect.contains(pos)) {
                return HitTarget::Row(r);
            }
        }
        HitTarget::None
    }

    /// The row under a mouse position for hover highlighting (`None` when
    /// over nothing interactive).
    #[must_use]
    pub fn hover(&self, x: u16, y: u16) -> Option<usize> {
        let pos = Position { x, y };
        for (r, rect) in self.row_rects.iter().enumerate() {
            if rect.is_some_and(|rect| rect.contains(pos)) {
                return Some(r);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small model shaped like the real panel (used by the layout tests).
    fn model() -> PanelModel {
        PanelModel {
            sections: vec![
                Section {
                    title: "AI".to_owned(),
                    rows: vec![
                        SettingsRow::new(
                            "Mode",
                            RowKind::Toggle,
                            Some(RowAction::ToggleAi),
                            "",
                            None,
                            true,
                        ),
                        SettingsRow::new(
                            "Model",
                            RowKind::Text,
                            Some(RowAction::EditModel),
                            "glm",
                            None,
                            false,
                        ),
                    ],
                },
                Section {
                    title: "Tools".to_owned(),
                    rows: vec![
                        SettingsRow::new("Open Terminal", RowKind::Info, None, "on", None, false),
                        SettingsRow::new(
                            "Web search",
                            RowKind::Toggle,
                            Some(RowAction::ToggleSearch),
                            "http://x",
                            None,
                            true,
                        ),
                        SettingsRow::new(
                            "Set up SearXNG…",
                            RowKind::Action,
                            Some(RowAction::SetupSearxng),
                            "",
                            Some("detect".to_owned()),
                            false,
                        ),
                    ],
                },
            ],
            buttons: vec![
                SettingsRow::new(
                    "Save",
                    RowKind::Action,
                    Some(RowAction::Save),
                    "",
                    None,
                    false,
                ),
                SettingsRow::new(
                    "Cancel",
                    RowKind::Action,
                    Some(RowAction::Cancel),
                    "",
                    None,
                    false,
                ),
            ],
        }
    }

    #[test]
    fn flat_rows_walk_sections_then_buttons() {
        let rows = model().flat_rows();
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].label, "Mode");
        assert_eq!(rows[5].label, "Save");
        assert_eq!(rows[6].label, "Cancel");
        assert_eq!(model().first_button(), Some(5));
    }

    #[test]
    fn layout_is_stable_at_common_widths() {
        for width in [60, 80, 100, 120] {
            let lay = layout(width, 24, &model(), 0);
            // Buttons stay inside the screen, right-aligned.
            assert!(lay.save_rect.x + lay.save_rect.width <= width);
            assert!(lay.cancel_rect.x + lay.cancel_rect.width <= width);
            assert_eq!(lay.save_rect.y, 22);
            assert_eq!(lay.cancel_rect.x, width - 10);
            // The [Test] button rides the Web search row (flat index 3).
            let test = lay.test_rect.expect("test rect present");
            assert!(test.x + test.width <= width);
            assert_eq!(lay.test_row, Some(3));
        }
    }

    /// What a click in the middle of a row's rect should return (the button
    /// rows are hit as their buttons, not as rows).
    fn expected_hit(m: &PanelModel, r: usize) -> HitTarget {
        match m.first_button() {
            Some(first) if r == first => HitTarget::Save,
            Some(first) if r == first + 1 => HitTarget::Cancel,
            _ => HitTarget::Row(r),
        }
    }

    #[test]
    fn hit_test_round_trips_every_row() {
        let m = model();
        let lay = layout(80, 24, &m, 0);
        let rows = m.flat_rows();
        for (r, row) in rows.iter().enumerate() {
            let _ = row;
            let rect = lay.row_rects[r].expect("row visible at 24 rows");
            let hit = lay.hit_test(rect.x + 2, rect.y);
            assert_eq!(hit, expected_hit(&m, r), "row {r}");
        }
        // The buttons.
        assert_eq!(
            lay.hit_test(lay.save_rect.x + 1, lay.save_rect.y),
            HitTarget::Save
        );
        assert_eq!(
            lay.hit_test(lay.cancel_rect.x + 1, lay.cancel_rect.y),
            HitTarget::Cancel
        );
        // The [Test] button beats its row.
        let test = lay.test_rect.expect("test rect");
        assert_eq!(lay.hit_test(test.x + 1, test.y), HitTarget::Test);
        // Nothing.
        assert_eq!(lay.hit_test(0, 1), HitTarget::None);
    }

    #[test]
    fn scroll_keeps_focus_and_hit_map_agreeing() {
        let m = model();
        // A short terminal: only part of the content fits.
        let lay = layout(80, 12, &m, 0);
        let visible: Vec<usize> = lay
            .row_rects
            .iter()
            .enumerate()
            .filter(|(_, rect)| rect.is_some())
            .map(|(r, _)| r)
            .collect();
        // Every visible row hit-tests to itself (buttons as their buttons).
        for r in &visible {
            let rect = lay.row_rects[*r].expect("visible");
            assert_eq!(lay.hit_test(rect.x + 2, rect.y), expected_hit(&m, *r));
        }
        // Every hidden row has no rect, so the hit-map can never return it.
        for (r, rect) in lay.row_rects.iter().enumerate() {
            if !visible.contains(&r) {
                assert!(rect.is_none(), "hidden row {r} has a rect");
            }
        }
        // Scrolling to the bottom reveals the later rows.
        let max_scroll = m
            .content_items()
            .len()
            .saturating_sub(12u16.saturating_sub(5) as usize) as u16;
        let lay = layout(80, 12, &m, max_scroll);
        let visible_bottom: Vec<usize> = lay
            .row_rects
            .iter()
            .enumerate()
            .filter(|(_, rect)| rect.is_some())
            .map(|(r, _)| r)
            .collect();
        assert!(
            visible_bottom.iter().any(|r| *r >= 3),
            "bottom scroll should reveal later rows: {visible_bottom:?}"
        );
    }
}
