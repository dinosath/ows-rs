//! Using the editor without a mouse: the node cards as a keyboard sees them, what the keys do
//! on a card, keeping the graph in view, and the names screen readers are given.

use crate::canvas::{MIN_ZOOM, NODE_HEIGHT, NODE_WIDTH};
use crate::document::*;
use crate::theme::*;
use crate::{EditorEvent, Layout, Pending, Tab, WorkflowEditor};
use gpui_kit::component::input::{IndentInline, OutdentInline};
use gpui_kit::{
    App, Context, Div, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
};

/// Room left around the graph when it is fitted to a view.
const MARGIN: f64 = 60.0;

/// Makes a clickable element a tab stop that Enter and Space press, rings it while the keyboard
/// is on it, and names it for screen readers. The element needs an id and a one pixel border for
/// the ring to show in.
pub(crate) fn pressable<E>(element: E, label: impl Into<SharedString>) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    element
        .focusable()
        .tab_stop(true)
        .role(Role::Button)
        .aria_label(label)
        .focus_visible(|style| style.border_color(color(ACCENT)))
}

/// Lets Tab and Shift+Tab leave a field of several lines, where they would otherwise type an indent
/// and hold the keyboard there.
pub fn tab_through(field: impl IntoElement) -> Div {
    div()
        .capture_action(|_: &IndentInline, window, cx| {
            cx.stop_propagation();
            step_focus("root::Tab", window, cx);
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            step_focus("root::TabPrev", window, cx);
        })
        .child(field)
}

/// Moves to the next or previous control the way Tab does elsewhere, staying inside an open dialog.
pub(crate) fn step_focus(action: &str, window: &mut Window, cx: &mut App) {
    if let Ok(action) = cx.build_action(action, None) {
        window.dispatch_action(action, cx);
    }
}

/// A node card, in the order the keyboard walks them: triggers, then tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Card {
    Trigger(usize),
    Task(usize),
}

pub(crate) fn cards(layout: &Layout) -> Vec<Card> {
    let triggers = layout
        .triggers
        .iter()
        .enumerate()
        .filter(|(_, trigger)| trigger_kind_is_supported(trigger))
        .map(|(index, _)| Card::Trigger(index));
    let tasks = layout
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| task_kind_is_supported(task))
        .map(|(index, _)| Card::Task(index));
    triggers.chain(tasks).collect()
}

/// What keeps a card's focus handle: the task's name, or the trigger's place.
pub(crate) fn card_key(layout: &Layout, card: Card) -> String {
    match card {
        Card::Trigger(index) => format!("trigger:{index}"),
        Card::Task(index) => format!(
            "task:{}",
            layout
                .tasks
                .get(index)
                .and_then(task_name)
                .unwrap_or_default()
        ),
    }
}

fn position(layout: &Layout, card: Card) -> Option<(f64, f64)> {
    match card {
        Card::Trigger(index) => layout.trigger_positions.get(index),
        Card::Task(index) => layout.positions.get(index),
    }
    .copied()
}

/// The zoom, in percent, and the pan that put every card in the middle of a view of this size,
/// without enlarging them. A graph too big even at the smallest zoom starts at the top left.
pub(crate) fn fit_view(cards: &[(f64, f64)], view: (f64, f64)) -> (i32, (f64, f64)) {
    if cards.is_empty() {
        return (100, (0.0, 0.0));
    }
    let lowest = |a: f64, b: f64| a.min(b);
    let highest = |a: f64, b: f64| a.max(b);
    let left = cards.iter().map(|c| c.0).fold(f64::MAX, lowest);
    let top = cards.iter().map(|c| c.1).fold(f64::MAX, lowest);
    let width = cards.iter().map(|c| c.0).fold(f64::MIN, highest) + NODE_WIDTH - left;
    let height = cards.iter().map(|c| c.1).fold(f64::MIN, highest) + NODE_HEIGHT - top;
    let room = (
        (view.0 - 2.0 * MARGIN).max(1.0),
        (view.1 - 2.0 * MARGIN).max(1.0),
    );
    let zoom = ((room.0 / width).min(room.1 / height).min(1.0) * 100.0)
        .floor()
        .max(f64::from(MIN_ZOOM)) as i32;
    let scale = f64::from(zoom) / 100.0;
    let place = |view: f64, size: f64, start: f64| {
        (((view - size * scale) / 2.0).max(MARGIN) - start * scale).round()
    };
    (
        zoom,
        (place(view.0, width, left), place(view.1, height, top)),
    )
}

impl WorkflowEditor {
    /// Says something to a screen reader where the framework has none of its own (the browser).
    pub(crate) fn announce(&self, message: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::Announce(message.into()));
    }

    /// The handle that holds a card's focus from one draw to the next.
    pub(crate) fn card_handle(&mut self, key: String, cx: &mut Context<Self>) -> FocusHandle {
        self.node_focus
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Whether `handle` belongs to a node card.
    pub(crate) fn is_card_focus(&self, handle: &FocusHandle) -> bool {
        self.node_focus.values().any(|card| card == handle)
    }

    /// What a screen reader calls a card.
    pub(crate) fn card_label(&self, layout: &Layout, card: Card) -> String {
        match card {
            Card::Trigger(index) => format!(
                "{}, trigger",
                layout.triggers[index]["name"]
                    .as_str()
                    .unwrap_or("Database Trigger")
            ),
            Card::Task(index) => {
                let task = &layout.tasks[index];
                let name = task_name(task).unwrap_or_default();
                let kind = task_definition(task)
                    .and_then(|definition| task_type(&definition).map(str::to_owned))
                    .unwrap_or_else(|| "task".to_owned());
                let what = read_canvas_node_type(&layout.doc, &name)
                    .map(|node| node.label.to_owned())
                    .unwrap_or_else(|| crate::canvas::task_subtitle(task, &kind));
                let off = if node_is_disabled(&layout.doc, &name) {
                    ", deactivated"
                } else {
                    ""
                };
                format!(
                    "{name}, {what}, step {} of {}{off}",
                    index + 1,
                    layout.tasks.len()
                )
            }
        }
    }

    /// Selects the card the keyboard has just moved to. Only a change counts, so that a node
    /// selected some other way is not taken back by a card that still has the focus.
    pub(crate) fn follow_focus(
        &mut self,
        layout: &Layout,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let focused = cards(layout).into_iter().find(|card| {
            self.node_focus
                .get(&card_key(layout, *card))
                .is_some_and(|handle| handle.is_focused(window))
        });
        let key = focused.map(|card| card_key(layout, card));
        if key == self.last_card_focus {
            return;
        }
        self.last_card_focus = key;
        let Some(card) = focused else {
            return;
        };
        if self.tab == Tab::Editor {
            match card {
                Card::Trigger(index) => self.selected_trigger = Some(index),
                Card::Task(index) => {
                    self.selected_trigger = None;
                    self.selected_index = index;
                }
            }
        }
        let first = self.said_first.take().unwrap_or_default();
        self.announce(format!("{first}{}", self.card_label(layout, card)), cx);
    }

    fn focus_card(
        &mut self,
        layout: &Layout,
        card: Card,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.card_handle(card_key(layout, card), cx);
        window.focus(&handle, cx);
        if let Some(at) = position(layout, card) {
            self.reveal(at);
        }
        cx.notify();
    }

    /// What Enter does on a card: the settings while editing, the step's data in Executions.
    pub(crate) fn activate_card(
        &mut self,
        card: Card,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab == Tab::Executions {
            if let Card::Task(index) = card
                && let Some(name) = self.layout().tasks.get(index).and_then(task_name)
            {
                self.execution_node = Some(name.clone());
                self.logs_step = self
                    .history
                    .first()
                    .and_then(|run| run.steps.iter().position(|step| step.name == name));
                self.logs_input = false;
                cx.notify();
            }
            return;
        }
        if let Some(from) = self.connect_from.take() {
            if let Card::Task(index) = card {
                self.toggle_connection(&from, index, window, cx);
            }
            cx.notify();
            return;
        }
        match card {
            Card::Trigger(index) => self.selected_trigger = Some(index),
            Card::Task(index) => {
                self.selected_trigger = None;
                self.selected_index = index;
            }
        }
        self.open_settings(cx);
    }

    /// Links `from` to the task at `index`, or removes that link if it is already there.
    fn toggle_connection(
        &mut self,
        from: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut doc = self.document();
        let tasks = doc["do"].as_array().cloned().unwrap_or_default();
        let Some(to) = tasks.get(index).and_then(task_name) else {
            return;
        };
        let mut links = read_canvas_connections(&doc, &tasks);
        let before = links.len();
        links.retain(|(source, target)| !(source == from && *target == to));
        let message = if links.len() < before {
            write_canvas_connections(&mut doc, &links);
            format!("Removed the connection to {to}")
        } else if add_canvas_connection(&mut doc, from, &to) {
            format!("Connected to {to}")
        } else {
            self.announce("These two nodes cannot be connected", cx);
            return;
        };
        self.commit(&doc, window, cx);
        self.announce(message, cx);
    }

    /// The keys that work on a focused card.
    pub(crate) fn on_card_key(
        &mut self,
        card: Card,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout();
        let order = cards(&layout);
        let Some(at) = order.iter().position(|other| *other == card) else {
            return;
        };
        // Keys pressed on a button that sits on the card are the button's.
        if !self
            .card_handle(card_key(&layout, card), cx)
            .is_focused(window)
            || event.keystroke.modifiers.modified()
        {
            return;
        }
        let editing = self.tab == Tab::Editor;
        match event.keystroke.key.as_str() {
            "left" | "up" => self.focus_card(&layout, order[at.saturating_sub(1)], window, cx),
            "right" | "down" => {
                self.focus_card(&layout, order[(at + 1).min(order.len() - 1)], window, cx)
            }
            "delete" | "backspace" if editing => {
                match card {
                    Card::Trigger(index) => self.delete_trigger(index, window, cx),
                    Card::Task(index) => self.delete_task(index, window, cx),
                }
                let layout = self.layout();
                let order = cards(&layout);
                // Said together with the node the keyboard lands on, so neither is cut off.
                self.said_first = Some("Node deleted. ");
                match order.get(at.min(order.len().saturating_sub(1))) {
                    Some(next) => self.focus_card(&layout, *next, window, cx),
                    None => {
                        self.said_first = None;
                        window.focus(&self.focus, cx);
                        self.announce("Node deleted", cx);
                    }
                }
            }
            // Connecting two nodes without dragging: C on one, then Enter on the other. C
            // again picks the node's next output.
            "c" if editing => {
                if let Card::Task(index) = card
                    && let Some(name) = layout.tasks.get(index).and_then(task_name)
                {
                    let outputs = node_output_count(&layout.tasks[index]).max(1);
                    let port = self
                        .connect_from
                        .as_deref()
                        .map(split_connection_source)
                        .filter(|(node, _)| *node == name)
                        .map_or(0, |(_, port)| (port + 1) % outputs);
                    self.connect_from = Some(connection_source_id(&name, port));
                    let output = if outputs > 1 {
                        format!(", output {}", port + 1)
                    } else {
                        String::new()
                    };
                    self.announce(
                        format!(
                            "Connecting from {name}{output}. Move to another node and press Enter. Escape cancels."
                        ),
                        cx,
                    );
                    cx.notify();
                }
            }
            "a" if editing => {
                if let Card::Task(index) = card
                    && let Some(name) = layout.tasks.get(index).and_then(task_name)
                {
                    let source = connection_source_id(&name, 0);
                    self.open_palette(Pending::After(source), cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The size of the canvas as it was last drawn.
    pub(crate) fn stage_size(&self) -> Option<(f64, f64)> {
        let bounds = self.canvas_bounds.get()?;
        Some((
            f64::from(f32::from(bounds.size.width)),
            f64::from(f32::from(bounds.size.height)),
        ))
    }

    fn card_positions(layout: &Layout) -> Vec<(f64, f64)> {
        cards(layout)
            .into_iter()
            .filter_map(|card| position(layout, card))
            .collect()
    }

    /// Fits the whole graph into a view of this size.
    pub(crate) fn fit_to(&mut self, layout: &Layout, view: (f64, f64)) {
        (self.zoom, self.pan) = fit_view(&Self::card_positions(layout), view);
    }

    /// Fits the graph into a view of this size, unless all of it shows already.
    pub(crate) fn fit_if_hidden(&mut self, layout: &Layout, view: (f64, f64)) {
        let shown = Self::card_positions(layout)
            .into_iter()
            .all(|at| self.shows(at, view));
        if !shown {
            self.fit_to(layout, view);
        }
    }

    /// Whether the card at `at` is wholly inside a view of this size.
    fn shows(&self, at: (f64, f64), view: (f64, f64)) -> bool {
        let scale = f64::from(self.zoom) / 100.0;
        let (x, y) = (self.pan.0 + at.0 * scale, self.pan.1 + at.1 * scale);
        x >= 0.0
            && y >= 0.0
            && x + NODE_WIDTH * scale <= view.0
            && y + NODE_HEIGHT * scale <= view.1
    }

    /// Pans so that the card at `at` is in view.
    pub(crate) fn reveal(&mut self, at: (f64, f64)) {
        let Some(view) = self.stage_size() else {
            return;
        };
        if !self.shows(at, view) {
            let scale = f64::from(self.zoom) / 100.0;
            self.pan = (
                (view.0 / 2.0 - (at.0 + NODE_WIDTH / 2.0) * scale).round(),
                (view.1 / 2.0 - (at.1 + NODE_HEIGHT / 2.0) * scale).round(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_shows_every_card_in_the_view() {
        let cards = [(400.0, 400.0), (900.0, 400.0), (1500.0, 500.0)];
        let view = (770.0, 850.0);
        let (zoom, pan) = fit_view(&cards, view);
        let scale = f64::from(zoom) / 100.0;
        assert!(zoom < 100, "a wide graph is made smaller");
        for (x, y) in cards {
            let (left, top) = (pan.0 + x * scale, pan.1 + y * scale);
            assert!(left >= 0.0 && left + NODE_WIDTH * scale <= view.0, "{left}");
            assert!(top >= 0.0 && top + NODE_HEIGHT * scale <= view.1, "{top}");
        }
    }

    #[test]
    fn fitting_does_not_enlarge_a_small_graph() {
        let (zoom, pan) = fit_view(&[(0.0, 0.0)], (1000.0, 800.0));
        assert_eq!(zoom, 100);
        assert_eq!(pan, (434.0, 352.0));
    }
}
