//! A filtering combobox: type to filter, arrows to move, select to pick.
//!
//! The state is pure and fully unit-testable; rendering is a read-only
//! `render` method that paints the query line and (when open) the filtered
//! items with the highlighted one reversed.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use crate::theme;

/// How many filtered items are visible at most.
const MAX_VISIBLE: usize = 8;

/// A combobox with a live, case-insensitive substring filter.
#[derive(Debug)]
pub struct Combobox {
    items: Vec<String>,
    query: String,
    /// Indices (into `items`) of the entries matching the current query.
    filtered: Vec<usize>,
    /// Position of the highlight within `filtered`.
    highlighted: usize,
    selected: Option<String>,
    open: bool,
}

impl Default for Combobox {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            query: String::new(),
            filtered: Vec::new(),
            highlighted: 0,
            selected: None,
            open: true,
        }
    }
}

impl Combobox {
    /// An empty, open combobox.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the item list and reset the query and selection.
    pub fn set_items(&mut self, items: Vec<String>) {
        self.items = items;
        self.query.clear();
        self.selected = None;
        self.refilter();
    }

    /// Append a character to the query and re-filter.
    pub fn type_char(&mut self, c: char) {
        self.query.push(c);
        self.refilter();
    }

    /// Remove the last character of the query and re-filter.
    pub fn backspace(&mut self) {
        if self.query.pop().is_some() {
            self.refilter();
        }
    }

    /// Move the highlight up (clamped at the first entry).
    pub fn move_up(&mut self) {
        if self.highlighted > 0 {
            self.highlighted -= 1;
        }
    }

    /// Move the highlight down (clamped at the last visible entry).
    pub fn move_down(&mut self) {
        if self.filtered.len() > 1 && self.highlighted < self.filtered.len() - 1 {
            self.highlighted += 1;
        }
    }

    /// Commit the highlighted entry as the selection.
    pub fn select_highlighted(&mut self) -> Option<String> {
        let index = *self.filtered.get(self.highlighted)?;
        self.selected = Some(self.items[index].clone());
        Some(self.items[index].clone())
    }

    /// The current filter query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The entries matching the query, in item order.
    pub fn filtered_items(&self) -> impl Iterator<Item = &str> + '_ {
        self.filtered
            .iter()
            .map(|&index| self.items[index].as_str())
    }

    /// The entry the highlight is on, if any.
    // Part of the widget's keyboard-navigation API; not consumed by the
    // wizard's screens yet.
    #[allow(dead_code)]
    #[must_use]
    pub fn highlighted_item(&self) -> Option<&str> {
        self.filtered
            .get(self.highlighted)
            .map(|&index| self.items[index].as_str())
    }

    /// The committed selection, if any.
    // Part of the widget's keyboard-navigation API; not consumed by the
    // wizard's screens yet.
    #[allow(dead_code)]
    #[must_use]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Whether the dropdown is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    // Part of the widget's keyboard-navigation API; not consumed by the
    // wizard's screens yet.
    #[allow(dead_code)]
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Paint the combobox into `area`: the query line, then (when open) up to
    /// [`MAX_VISIBLE`] filtered items with the highlighted one reversed.
    pub fn render(&self, f: &mut Frame, area: Rect) {
        let query_style = Style::default().fg(theme::fg());
        let query_line: String = format!("> {}", self.query)
            .chars()
            .take(area.width as usize)
            .collect();
        f.buffer_mut()
            .set_string(area.x, area.y, query_line, query_style);

        if !self.open {
            return;
        }

        for (row, item) in self.filtered_items().take(MAX_VISIBLE).enumerate() {
            let y = area.y + 1 + row as u16;
            if y >= area.y + area.height {
                break;
            }
            let marker = if row == self.highlighted { ">" } else { " " };
            let line: String = format!("{marker} {item}")
                .chars()
                .take(area.width as usize)
                .collect();
            let style = if row == self.highlighted {
                Style::default()
                    .fg(theme::ansi(15))
                    .add_modifier(Modifier::REVERSED)
            } else {
                Style::default().fg(theme::fg())
            };
            f.buffer_mut().set_string(area.x, y, line, style);
        }
    }

    /// Re-run the case-insensitive substring filter and reset the highlight.
    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        self.highlighted = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model_list() -> Vec<String> {
        vec![
            "gpt-4o".to_owned(),
            "qwen-35b".to_owned(),
            "qwen-cloud".to_owned(),
            "swift".to_owned(),
            "QWEN-35B-TURBO".to_owned(),
        ]
    }

    #[test]
    fn filtering_is_case_insensitive_substring() {
        let mut box_ = Combobox::new();
        box_.set_items(model_list());
        for c in "qwe".chars() {
            box_.type_char(c);
        }
        let items: Vec<&str> = box_.filtered_items().collect();
        assert_eq!(items, vec!["qwen-35b", "qwen-cloud", "QWEN-35B-TURBO"]);
        assert_eq!(box_.query(), "qwe");
    }

    #[test]
    fn select_after_move_down_returns_right_item() {
        let mut box_ = Combobox::new();
        box_.set_items(model_list());
        for c in "qwe".chars() {
            box_.type_char(c);
        }
        box_.move_down(); // second match
        assert_eq!(box_.highlighted_item(), Some("qwen-cloud"));
        let picked = box_.select_highlighted();
        assert_eq!(picked.as_deref(), Some("qwen-cloud"));
        assert_eq!(box_.selected(), Some("qwen-cloud"));
    }

    #[test]
    fn highlight_resets_and_stays_in_bounds() {
        let mut box_ = Combobox::new();
        box_.set_items(model_list());
        box_.type_char('s'); // swift
        box_.move_down(); // no-op: only one match
        assert_eq!(box_.highlighted_item(), Some("swift"));
        box_.type_char('w'); // swift
        box_.backspace(); // back to 's'
        assert_eq!(box_.highlighted_item(), Some("swift"));
    }

    #[test]
    fn empty_query_lists_everything() {
        let mut box_ = Combobox::new();
        box_.set_items(model_list());
        assert_eq!(box_.filtered_items().count(), 5);
        assert_eq!(box_.highlighted_item(), Some("gpt-4o"));
    }

    #[test]
    fn open_close_toggle() {
        let mut box_ = Combobox::new();
        assert!(box_.open);
        box_.close();
        assert!(!box_.open);
        box_.toggle();
        assert!(box_.open);
    }
}
