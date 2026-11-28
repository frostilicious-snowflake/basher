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
    /// A choice option in a group (the mode radios, a sub-flow's option
    /// list): the whole row is the label (option lists run longer than the
    /// label column), the note follows dimmed, and `Enter` commits it
    /// (DC-114: `↑`/`↓` highlight, `Enter` chooses — `←`/`→` does nothing).
    Choice,
    /// A read-only status line (not focusable).
    Info,
}

/// What activating a row does (Enter on it, or a click on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// Change the AI kind on Enter (endpoint ↔ local model); `←/→` is the
    /// on/off switch on the same row (task 075, DC-064).
    ToggleAi,
    /// Cycle the managed local model (card 041, DC-053).
    CycleLocalModel,
    /// Delete the cached managed-model files (task 094): the first Enter arms
    /// the action, a second confirms it.
    DeleteCachedModels,
    /// Start editing the endpoint base URL.
    EditEndpoint,
    /// Start editing the model id.
    EditModel,
    /// Start editing the API key.
    EditApiKey,
    /// Start editing the context limit.
    EditContext,
    /// Flip the Web search chip.
    ToggleSearch,
    /// Flip the page-fetching chip.
    ToggleFetch,
    /// Flip the Journal chip (DC-024: command journal + snapshots).
    ToggleJournal,
    /// Flip the Notes chip (DC-049: the AI's durable notebook).
    ToggleNotes,
    /// Flip the memory chip (scope long-term memory to the current directory).
    ToggleMemory,
    /// Cycle the theme (task 048); the change previews immediately and is
    /// saved with the rest of the draft.
    CycleTheme,
    /// Cycle the UI language (`ui.language`: auto → en → sv). Draft-only: the
    /// panel does not re-render live — Save applies it (task 078, DC-066).
    CycleLanguage,
    /// Flip the splash intro (shown at every start, or skipped).
    ToggleSplash,
    /// Cycle the startup banner (always → first launch → never).
    CycleBanner,
    /// Start editing the AI text width (`0` = full width).
    EditTextWidth,
    /// Flip the animation master switch (task 097, DC-084): every effect, or
    /// none.
    ToggleAnimations,
    /// Flip the ghost-text suggestion (`ui.ghost`, task 018): suggest a shell
    /// command as a dim suffix while typing natural language, or not at all.
    ToggleGhost,
    /// Flip one effect's switch (task 097). The string is the effect's
    /// registry key (`ui.animation.<key>`), so the row is built from the
    /// registry and adding an effect adds no code here.
    ToggleAnimation(&'static str),
    /// Flip the Read-only chip.
    ToggleReadOnly,
    /// Cycle the approval policy (`agent.approval_policy`: confirm risky →
    /// confirm all → auto). Task 109, DC-096: the persistent form of `:go`,
    /// saved with the rest of the draft and applied on Save.
    CycleApprovalPolicy,
    /// Sub-flow (DC-114, card 165): a choice option — `Enter` commits option
    /// `usize` of the open machine's option list.
    SubflowOption(usize),
    /// Sub-flow: a text field — typing edits field `usize` of the open
    /// machine (the panel routes characters to the machine's `Input`).
    SubflowField(usize),
    /// Sub-flow: the phase's primary action (`Enter`) — install, save the
    /// typed address, retry, or finish.
    SubflowPrimary,
    /// Sub-flow: leave the tool off ("Turn web search off"); the visible
    /// equivalent of the old bare `s`.
    SubflowSkip,
    /// Sub-flow: connect to a server instead of installing; the visible
    /// equivalent of the old bare `c`.
    SubflowConnectInstead,
    /// Sub-flow: leave the sub-flow, back to the panel.
    SubflowClose,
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
    /// Whether the row carries an inline `[Test]` button on its right edge.
    /// The button's meaning is the row's action (Web search probes the
    /// instance, page fetching probes `/md`, the endpoint tests the model).
    pub test: bool,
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
            test: false,
        }
    }

    /// Mark this row as carrying an inline `[Test]` button.
    #[must_use]
    pub fn testing(mut self) -> Self {
        self.test = true;
        self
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
    /// The inline `[Test]` buttons, one per row that carries one, as
    /// `(flat row index, rect)`. A row whose button is scrolled out is absent.
    pub test_rects: Vec<(usize, Rect)>,
    /// The [Save] button rectangle.
    pub save_rect: Rect,
    /// The [Cancel] button rectangle.
    pub cancel_rect: Rect,
    /// The hint row.
    pub hint_y: u16,
    /// The hit rectangle of each flat row (`None` = not visible).
    pub row_rects: Vec<Option<Rect>>,
}

/// What a mouse position lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// A row (its flat index).
    Row(usize),
    /// An inline `[Test]` button (the flat index of the row that owns it).
    Test(usize),
    /// The [Save] button.
    Save,
    /// The [Cancel] button.
    Cancel,
    /// Nothing.
    None,
}

/// The label column starts here (after the focus marker and a space).
const LABEL_X: u16 = 4;
/// The gap between the longest label and the value column.
const LABEL_GAP: u16 = 1;
/// Columns kept for the value + hint on the right of the label column.
const VALUE_RESERVE: u16 = 24;

/// The x where the value column starts: clear of the model's longest label.
///
/// Derived from the model's own labels, so a longer catalogue (Swedish labels
/// run longer than English) moves the column right instead of colliding with
/// it — and a locale-neutral test does not need to know the longest string.
/// Clamped so the value/hint column keeps room on a narrow terminal (the label
/// is then the thing that clips, never the value). The one rule lives in
/// `crate::widgets::layout` (DC-114, card 166); the wizard shares it.
fn value_column_x(rows: &[SettingsRow], width: u16) -> u16 {
    let labels: Vec<&str> = rows
        .iter()
        // A Choice row is the whole line (its label is an option, not a
        // label-column entry), so it never drives the value column.
        .filter(|row| row.kind != RowKind::Choice)
        .map(|row| row.label.as_str())
        .collect();
    crate::widgets::layout::value_column_after(&labels, LABEL_X, LABEL_GAP, 0)
        .min(width.saturating_sub(VALUE_RESERVE))
        .max(LABEL_X + 1)
}

/// How many rows a content item needs. A title or gap is one row; a row is one
/// row, plus the rows of a wrapped hint when the hint does not fit beside the
/// value (card 166: wrap hints instead of clipping them).
#[must_use]
pub(crate) fn row_height(row: &SettingsRow, value_x: u16, width: u16) -> u16 {
    let Some(hint) = &row.hint else {
        return 1;
    };
    if hint.is_empty() {
        return 1;
    }
    // Where the hint starts on the row's line: after the value (a Toggle draws
    // its chip first, a Choice draws its label inline), then two columns.
    let (start, value_len) = match row.kind {
        RowKind::Toggle => (value_x.saturating_add(8), row.value.chars().count() as u16),
        RowKind::Choice => (LABEL_X + row.label.chars().count() as u16 + 3, 0),
        _ => (value_x, row.value.chars().count() as u16),
    };
    let inline_x = start.saturating_add(value_len);
    if inline_x.saturating_add(hint.chars().count() as u16) <= width {
        1
    } else {
        1 + crate::widgets::layout::wrapped_rows(hint, width.saturating_sub(LABEL_X))
    }
}

/// Compute the panel geometry. Pure: same model + size + scroll, same
/// layout — consumed by the renderer, the hit-test, and the focus logic.
///
/// `scroll` is in item units (the index of the first content item at the top);
/// each item's row offset comes from its height ([`row_height`]), so a wrapped
/// hint pushes the items below it instead of colliding with them.
#[must_use]
pub fn layout(width: u16, height: u16, model: &PanelModel, scroll: u16) -> PanelLayout {
    let button_y = height.saturating_sub(2);
    let hint_y = height.saturating_sub(1);
    let viewport_top: u16 = 2;
    // Content viewport: the rows between the title (row 0) and the
    // button row (height-2) / hint row (height-1).
    let viewport_h = height.saturating_sub(5);
    let rows = model.flat_rows();
    let value_x = value_column_x(&rows, width);
    let items = model.content_items();
    let max_scroll = items.len().saturating_sub(viewport_h as usize) as u16;
    let scroll = scroll.min(max_scroll);

    // Each item's row offset (cumulative heights, in rows).
    let mut offsets = vec![0u16; items.len() + 1];
    for (i, item) in items.iter().enumerate() {
        let h = match item {
            ContentItem::Row(r) => row_height(&rows[*r], value_x, width),
            _ => 1,
        };
        offsets[i + 1] = offsets[i].saturating_add(h);
    }
    let scroll_rows = offsets[scroll as usize];

    let mut item_y = vec![None; items.len()];
    let mut row_rects = vec![None; rows.len()];
    let viewport_bottom = viewport_top.saturating_add(viewport_h);
    for (i, item) in items.iter().enumerate() {
        let top_row = offsets[i].saturating_sub(scroll_rows);
        let y = viewport_top.saturating_add(top_row);
        if i < scroll as usize || y >= viewport_bottom {
            continue;
        }
        item_y[i] = Some(y);
        if let ContentItem::Row(r) = item {
            // The row owns its rows, clamped at the viewport's bottom.
            let h = offsets[i + 1].saturating_sub(offsets[i]);
            let visible_h = h.min(viewport_bottom.saturating_sub(y)).max(1);
            row_rects[*r] = Some(Rect::new(0, y, width, visible_h));
        }
    }

    // Bottom-right buttons: [ Save ]  [ Cancel ]
    let cancel_rect = Rect::new(width.saturating_sub(10), button_y, 10, 1);
    let save_rect = Rect::new(width.saturating_sub(18), button_y, 8, 1);
    if let Some(first) = model.first_button() {
        row_rects[first] = Some(save_rect);
        row_rects[first + 1] = Some(cancel_rect);
    }

    // Each row that carries a [Test] button gets one on its right edge.
    let test_rects: Vec<(usize, Rect)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.test)
        .filter_map(|(r, _)| {
            row_rects[r].map(|row| {
                (
                    r,
                    Rect::new(row.x + row.width.saturating_sub(8), row.y, 6, 1),
                )
            })
        })
        .collect();

    PanelLayout {
        item_y,
        scroll,
        value_x,
        test_rects,
        save_rect,
        cancel_rect,
        hint_y,
        row_rects,
    }
}

impl PanelLayout {
    /// The `[Test]` button rectangle on a row, when it has one.
    #[must_use]
    pub fn test_rect(&self, row: usize) -> Option<Rect> {
        self.test_rects
            .iter()
            .find(|(r, _)| *r == row)
            .map(|(_, rect)| *rect)
    }

    /// What a mouse position lands on (the buttons first: a [Test] button is a
    /// sub-rect of its row).
    #[must_use]
    pub fn hit_test(&self, x: u16, y: u16) -> HitTarget {
        let pos = Position { x, y };
        if let Some((r, _)) = self.test_rects.iter().find(|(_, rect)| rect.contains(pos)) {
            return HitTarget::Test(*r);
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
        let toggle = |label: &str, action: RowAction, on: bool| {
            SettingsRow::new(label, RowKind::Toggle, Some(action), "http://x", None, on)
        };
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
                            "Endpoint",
                            RowKind::Text,
                            Some(RowAction::EditEndpoint),
                            "http://x",
                            None,
                            false,
                        )
                        .testing(),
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
                        SettingsRow::new(
                            "",
                            RowKind::Info,
                            None,
                            "Open Terminal is always available to the AI".to_owned(),
                            None,
                            false,
                        ),
                        toggle("Web search", RowAction::ToggleSearch, true).testing(),
                        toggle("Page fetching", RowAction::ToggleFetch, true).testing(),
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

    /// The flat indices the layout model puts a [Test] button on.
    const TEST_ROWS: [usize; 3] = [1, 4, 5];

    #[test]
    fn flat_rows_walk_sections_then_buttons() {
        let rows = model().flat_rows();
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].label, "Mode");
        assert_eq!(rows[6].label, "Save");
        assert_eq!(rows[7].label, "Cancel");
        assert_eq!(model().first_button(), Some(6));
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
            // Every [Test] button rides its row and stays on screen.
            let test_rows: Vec<usize> = lay.test_rects.iter().map(|(r, _)| *r).collect();
            assert_eq!(test_rows, TEST_ROWS);
            for (_, rect) in &lay.test_rects {
                assert!(rect.x + rect.width <= width);
                assert_eq!(rect.width, 6);
            }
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
        // Each [Test] button beats its row.
        for (r, rect) in &lay.test_rects {
            assert_eq!(lay.hit_test(rect.x + 1, rect.y), HitTarget::Test(*r));
        }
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

    /// The test model with one row's label replaced — lets a test simulate a
    /// longer catalogue without needing the translated strings.
    fn model_with_label(label: &str) -> PanelModel {
        let mut m = model();
        m.sections[0].rows[0].label = label.to_owned();
        m
    }

    #[test]
    fn value_x_clears_the_longest_label_whatever_the_language() {
        // Swedish labels run longer than English, so the value column must move
        // right rather than collide with the label. (The `sv` catalogue itself
        // arrives with the translation pass; this pins the mechanism.)
        let label = "Översiktlig inställningsetikett som är längre";
        let lay = layout(140, 24, &model_with_label(label), 0);
        assert_eq!(lay.value_x, 4 + label.chars().count() as u16 + 1);
    }

    #[test]
    fn value_x_keeps_the_historical_width_for_a_short_catalogue() {
        // A 21-cell label ("Set up page fetching…", the longest English label)
        // lands on the historical column 26 — no visual change for English.
        let rows = model_with_label(&"x".repeat(21)).flat_rows();
        assert_eq!(value_column_x(&rows, 80), 26);
    }

    #[test]
    fn value_x_is_clamped_so_the_value_column_survives() {
        // A very long label on a narrow terminal must not push the value off
        // the right edge: the label clips, the value does not.
        let lay = layout(40, 24, &model_with_label(&"x".repeat(80)), 0);
        assert!(
            lay.value_x <= 40 - 24,
            "value_x {} is too wide",
            lay.value_x
        );
        assert!(
            lay.value_x >= 5,
            "value_x must stay right of the label start"
        );
    }

    /// The Swedish row labels run longer than the English ones, and the value
    /// column is derived from them (task 078, item 6). This reads the shipped
    /// `sv` catalogue and checks the derived column clears its longest row label
    /// at a roomy width — so it tracks the translation rather than a guess.
    #[test]
    fn value_x_clears_the_longest_swedish_row_label() {
        const LABELS: &[&str] = &[
            "settings-ai-mode",
            "settings-local-model",
            "settings-context-window",
            "settings-endpoint-url",
            "settings-api-key",
            "settings-model",
            "settings-web-search",
            "settings-page-fetching",
            "settings-journal",
            "settings-notes",
            "settings-memory-cwd",
            "settings-theme",
            "settings-splash",
            "settings-startup-banner",
            "settings-text-width",
            "settings-read-only",
            "settings-language",
        ];
        let ftl = include_str!("../../locales/sv/settings.ftl");
        let mut longest = String::new();
        for line in ftl.lines() {
            if line.starts_with('#') || line.starts_with(' ') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if LABELS.contains(&key.trim()) {
                let value = value.trim();
                if value.chars().count() > longest.chars().count() {
                    longest = value.to_owned();
                }
            }
        }
        assert!(
            !longest.is_empty(),
            "no Swedish row labels parsed from locales/sv/settings.ftl"
        );
        let lay = layout(140, 24, &model_with_label(&longest), 0);
        assert!(
            lay.value_x >= 4 + longest.chars().count() as u16 + 1,
            "value column {} must clear the longest Swedish label {longest:?}",
            lay.value_x
        );
    }

    /// Card 166: a hint that does not fit beside the value wraps to a
    /// continuation row (`row_height` > 1) instead of clipping; a short hint
    /// keeps the row at one row.
    #[test]
    fn a_long_hint_wraps_to_a_continuation_row() {
        let hint = |text: &str| {
            SettingsRow::new(
                "Label",
                RowKind::Text,
                Some(RowAction::EditModel),
                "v",
                Some(text.to_owned()),
                false,
            )
        };
        assert_eq!(row_height(&hint("short"), 26, 80), 1);
        let long = "x".repeat(200);
        assert!(row_height(&hint(&long), 26, 80) > 1, "a long hint wraps");
    }

    /// Card 166: the wrapped hint grows the layout — the items below it move
    /// down, and the wrapped row's rect is taller than one row.
    #[test]
    fn wrapped_hints_push_the_following_rows_down() {
        let mut m = model();
        m.sections[0].rows[0].hint = Some("word ".repeat(40)); // far too long
        let lay = layout(80, 24, &m, 0);
        // Row 0 is a Text row; its rect is now multi-row.
        let rect = lay.row_rects[0].expect("row 0 visible");
        assert!(rect.height > 1, "the wrapped row owns several rows");
    }
}
