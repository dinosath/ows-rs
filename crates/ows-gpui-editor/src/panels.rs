//! The panels drawn over or beside the canvas: the node library, the node settings, the logs
//! drawer, the execution history, and the step logs that both of them show.

use crate::catalog::{
    self, Group, NODE_TYPES, NodeType, badge_color, badge_text, kind_definition, node_definition,
    unique_task_name,
};
use crate::document::*;
use crate::forms::labelled;
use crate::theme::*;
use crate::{FieldKind, FormTarget, Layout, Pending, WorkflowEditor, icon_el};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::{FocusTrapElement as _, input::MoveDown};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, Textarea},
    scroll::ScrollableElement as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Focusable as _, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use serde_json::{Map, Value, json};

fn overlay() -> gpui_kit::Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .right_0()
        .flex()
        // A column, so a card taller than the window shrinks to fit it and scrolls inside.
        .flex_col()
        .items_center()
        .justify_center()
        .p_5()
        .bg(tint(0x090a0ccc))
        .occlude()
}

fn close_button(id: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon_el("icons/x.svg", 16.0, TEXT))
        .tooltip("Close")
}

/// One row of the node library: the database trigger, an OWS task kind, or an n8n node.
#[derive(Clone, Copy)]
enum Entry {
    Database,
    Ows(&'static str),
    Node(&'static NodeType),
}

/// The badge at the left of a library row.
enum Badge {
    Icon(String),
    Initials(String, u32),
}

impl Entry {
    /// How well a matching row answers the search, lower is better: the whole name, its start,
    /// the start of one of its words, then anywhere.
    fn rank(self, query: &str) -> u8 {
        let name = match self {
            Entry::Database => "database trigger".to_owned(),
            Entry::Ows(kind) => kind.to_lowercase(),
            Entry::Node(node) => node.label.to_lowercase(),
        };
        let name = name.strip_prefix("n8n ").unwrap_or(&name);
        if name == query {
            0
        } else if name.starts_with(query) {
            1
        } else if name.split(' ').any(|word| word.starts_with(query)) {
            2
        } else {
            3
        }
    }

    fn matches(self, query: &str) -> bool {
        match self {
            Entry::Database => "database trigger".contains(query) || query.is_empty(),
            Entry::Ows(kind) => {
                query.is_empty()
                    || kind.contains(query)
                    || pretty_type(kind).to_lowercase().contains(query)
            }
            Entry::Node(node) => catalog::matches(node, query),
        }
    }
}

fn palette_entry(
    id: SharedString,
    badge: Badge,
    title: &str,
    subtitle: &str,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let badge = match badge {
        Badge::Icon(path) => div()
            .w(px(32.))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .border_1()
            .border_color(color(BORDER))
            .bg(color(RAISED))
            .child(icon_el(&path, 16.0, TEXT)),
        Badge::Initials(text, tint_color) => div()
            .w(px(32.))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .bg(color(tint_color))
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(color(0xffffff))
            .child(text),
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .cursor_pointer()
        .hover(|style| style.bg(tint(0x2a2e35ff)))
        .child(badge)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(TEXT))
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(color(MUTED))
                        .child(subtitle.to_owned()),
                ),
        )
}

impl WorkflowEditor {
    /// The node library, like n8n's add-node panel: a search box and sections of trigger nodes,
    /// core nodes, app nodes, and the OWS tasks. Each row adds its node after an output, into a
    /// connection, on its own, or in place of the node being edited.
    pub(crate) fn render_palette(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let subtitle = match &self.pending {
            Pending::Insert(..) => "Choose a node to insert into the selected connection.",
            Pending::After(_) => "Choose a node to connect after this output.",
            Pending::Standalone => "Choose a node to add without a connection.",
            Pending::Replace(_) => {
                "Choose the node that replaces this one. Its name and connections stay."
            }
        };
        let replacing = matches!(self.pending, Pending::Replace(_));
        let query = self.search.read(cx).value().trim().to_lowercase();

        let sections = self.library_sections(&query);
        // Headings and rows are the list's own children, so that a row can be scrolled to.
        let mut child_of_row = Vec::new();
        let mut child = 0;
        for (_, entries) in &sections {
            child += 1;
            for _ in entries {
                child_of_row.push(child);
                child += 1;
            }
        }
        while self.library_rows.len() < child_of_row.len() {
            self.library_rows.push(cx.focus_handle());
        }
        self.library_rows.truncate(child_of_row.len());
        let child_of_row = std::rc::Rc::new(child_of_row);
        self.library_names.clear();

        let mut list = div()
            .id("palette-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .overflow_y_scroll()
            .track_scroll(&self.library_scroll);
        if sections.is_empty() {
            list = list.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(color(MUTED))
                    .child(format!(
                        "No node matches “{query}”. Search for a service such as Slack, or an action such as filter."
                    )),
            );
        }
        let mut row = 0;
        for (title, entries) in sections {
            list = list.child(
                div()
                    .flex_none()
                    .flex()
                    .justify_between()
                    .pt_2()
                    .px_3()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(MUTED))
                    .child(title.to_owned())
                    .child(entries.len().to_string()),
            );
            for entry in entries {
                let (id, badge, title, subtitle) = match entry {
                    Entry::Database => (
                        SharedString::from("palette-database-trigger"),
                        Badge::Icon("icons/table.svg".to_owned()),
                        "Database Trigger".to_owned(),
                        "Start on SQLite or PostgreSQL row changes".to_owned(),
                    ),
                    Entry::Ows(kind) => (
                        SharedString::from(format!("palette-{kind}")),
                        Badge::Icon(crate::assets::icon_path(node_icon(kind))),
                        pretty_type(kind),
                        node_description(kind).to_owned(),
                    ),
                    Entry::Node(node) => (
                        SharedString::from(format!("palette-{}", node.id)),
                        Badge::Initials(badge_text(node.label), badge_color(node.id)),
                        node.label.to_owned(),
                        format!("{} · {}", node.subtitle(), node.ows_label()),
                    ),
                };
                let handle = self.library_rows[row].clone().tab_stop(row == 0);
                let children = child_of_row.clone();
                let name = title.clone();
                self.library_names.push(format!("{name}, {subtitle}"));
                list = list.child(
                    palette_entry(id, badge, &title, &subtitle)
                        .flex_none()
                        .border_1()
                        .border_color(tint(0x00000000))
                        .track_focus(&handle)
                        .role(Role::Button)
                        .aria_label(format!("{name}, {subtitle}"))
                        .focus_visible(|style| {
                            style.bg(tint(0x2a2e35ff)).border_color(color(ACCENT))
                        })
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            this.on_library_key(row, &children, event, window, cx);
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_entry(entry, window, cx)
                        })),
                );
                row += 1;
            }
        }

        overlay().child(
            div()
                .w(px(600.))
                .h(px(760.))
                .max_h_full()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(13.))
                .border_1()
                .border_color(color(0x3c424b))
                .bg(color(PANEL))
                .shadow_lg()
                .focus_trap("library-dialog", &self.library_focus)
                .role(Role::Dialog)
                .aria_label("Add a step")
                // Down from the search box moves into the list.
                .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                    let typing = this.search.read(cx).focus_handle(cx).is_focused(window);
                    if typing && let Some(first) = this.library_rows.first().cloned() {
                        window.focus(&first, cx);
                        this.library_scroll.scroll_to_item(0);
                        if let Some(name) = this.library_names.first().cloned() {
                            this.announce(name, cx);
                        }
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .border_b_1()
                        .border_color(color(LINE))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_lg()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(if replacing {
                                                    "Choose a new node"
                                                } else {
                                                    "Add a step"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(color(MUTED))
                                                .child(subtitle),
                                        ),
                                )
                                .child(close_button("close-palette").on_click(cx.listener(
                                    |this, _, window, cx| this.close_palette(window, cx),
                                ))),
                        )
                        .child(Input::new(&self.search).aria_label("Search nodes")),
                )
                .child(list),
        )
    }

    /// The library's sections for this search, the ones that fit the place first. A trigger starts
    /// a workflow, so none is offered between or after nodes.
    fn library_sections(&self, query: &str) -> Vec<(&'static str, Vec<Entry>)> {
        let nodes = |group: Group| -> Vec<Entry> {
            NODE_TYPES
                .iter()
                .filter(|node| node.group == group)
                .map(Entry::Node)
                .collect()
        };
        let mut sections = vec![
            ("Core nodes", nodes(Group::Core)),
            (
                "OWS tasks",
                TASK_TYPES.iter().map(|kind| Entry::Ows(kind)).collect(),
            ),
            ("App nodes", nodes(Group::App)),
        ];
        if !matches!(self.pending, Pending::After(_) | Pending::Insert(..)) {
            let mut triggers = nodes(Group::Trigger);
            if !matches!(self.pending, Pending::Replace(_)) {
                triggers.insert(0, Entry::Database);
            }
            sections.push(("Triggers", triggers));
        }
        for (_, entries) in &mut sections {
            entries.retain(|entry| entry.matches(query));
            if !query.is_empty() {
                entries.sort_by_key(|entry| entry.rank(query));
            }
        }
        sections.retain(|(_, entries)| !entries.is_empty());
        sections
    }

    /// The arrow keys on a library row: up and down move, and up from the first row, or a
    /// deletion, goes back to the search box.
    fn on_library_key(
        &mut self,
        row: usize,
        child_of_row: &[usize],
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = child_of_row.len().saturating_sub(1);
        let next = match event.keystroke.key.as_str() {
            "down" => Some((row + 1).min(last)),
            "up" => row.checked_sub(1),
            "home" => Some(0),
            "end" => Some(last),
            "backspace" => None,
            _ => return,
        };
        match next.and_then(|next| Some((next, self.library_rows.get(next)?.clone()))) {
            Some((next, handle)) => {
                window.focus(&handle, cx);
                if let Some(name) = self.library_names.get(next).cloned() {
                    self.announce(name, cx);
                }
                // The first row brings its heading with it.
                self.library_scroll
                    .scroll_to_item(if next == 0 { 0 } else { child_of_row[next] });
            }
            None => self.search.update(cx, |state, cx| state.focus(window, cx)),
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn pick_first_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        // Each section is sorted, so the best row overall is among their first ones. On a tie
        // the earlier section wins.
        let first = self
            .library_sections(&query)
            .into_iter()
            .filter_map(|(_, entries)| entries.into_iter().next())
            .min_by_key(|entry| entry.rank(&query));
        if let Some(entry) = first {
            self.pick_entry(entry, window, cx);
        }
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.pending = Pending::Standalone;
        self.clear_search(window, cx);
        let back = self.library_return.take();
        window.focus(back.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }

    /// Adds the library row that was picked, or replaces the node being edited with it.
    fn pick_entry(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        self.library_return = None;
        // The search box holding the keyboard is about to disappear.
        window.focus(&self.focus, cx);
        let (definition, base, n8n) = match entry {
            Entry::Database => {
                self.add_database_trigger(window, cx);
                return;
            }
            Entry::Ows(kind) => (kind_definition(kind, None), kind.to_owned(), None),
            Entry::Node(node) => (
                node_definition(node),
                node.short_name().to_owned(),
                Some(node.id),
            ),
        };
        match self.pending.clone() {
            Pending::Replace(target) => self.replace_node(&target, definition, n8n, window, cx),
            _ => self.add_task(definition, &base, n8n, window, cx),
        }
    }

    /// Adds the database trigger to the document's triggers and opens its settings.
    fn add_database_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut doc = self.document();
        let mut triggers = doc["document"]["metadata"]["triggers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let index = triggers.len();
        triggers.push(create_database_trigger());
        if !doc["document"]["metadata"].is_object() {
            doc["document"]["metadata"] = json!({});
        }
        doc["document"]["metadata"]["triggers"] = Value::Array(triggers);
        self.selected_index = 0;
        self.selected_trigger = Some(index);
        self.inspector_open = true;
        self.palette_open = false;
        self.clear_search(window, cx);
        self.commit(&doc, window, cx);
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
    }

    /// Adds a task with the given definition, after the output, into the connection, or on its
    /// own, as the pending placement says. `base` names the task; `n8n` records its node type.
    fn add_task(
        &mut self,
        definition: Value,
        base: &str,
        n8n: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout();
        let mut doc = layout.doc.clone();
        let mut tasks = layout.tasks.clone();
        let new_name = unique_task_name(base, |candidate| {
            tasks
                .iter()
                .any(|task| task_name(task).as_deref() == Some(candidate))
        });
        let new_position = match &self.pending {
            Pending::Insert(from, to) => {
                let from_position = canvas_node_position(from, &layout.tasks, &layout.positions);
                let to_position = canvas_node_position(to, &layout.tasks, &layout.positions);
                from_position
                    .zip(to_position)
                    .map(|(from, to)| ((from.0 + to.0 + 132.0) / 2.0 - 66.0, (from.1 + to.1) / 2.0))
            }
            Pending::After(source) => {
                canvas_node_position(source, &layout.tasks, &layout.positions)
                    .map(|position| (position.0 + 230.0, position.1))
            }
            Pending::Standalone | Pending::Replace(_) => Some(layout.add_position),
        };
        let existing = read_canvas_connections(&doc, &tasks);
        write_canvas_connections(&mut doc, &existing);
        let mut task = Map::new();
        task.insert(new_name.clone(), definition);
        tasks.push(Value::Object(task));
        doc["do"] = Value::Array(tasks.clone());
        match self.pending.clone() {
            Pending::Insert(from, to) => {
                remove_specific_canvas_connection(&mut doc, &from, &to);
                add_canvas_connection(&mut doc, &from, &new_name);
                add_canvas_connection(&mut doc, &new_name, &to);
            }
            Pending::After(source) => {
                add_canvas_connection(&mut doc, &source, &new_name);
            }
            Pending::Standalone | Pending::Replace(_) => {}
        }
        write_canvas_node_type(&mut doc, &new_name, n8n);
        if let Some(position) = new_position {
            write_canvas_node_position(&mut doc, &new_name, position);
        }
        self.selected_index = tasks.len() - 1;
        self.selected_trigger = None;
        self.inspector_open = true;
        self.palette_open = false;
        self.pending = Pending::Standalone;
        self.settings_sync = true;
        self.forget_form_inputs();
        self.clear_search(window, cx);
        self.commit(&doc, window, cx);
    }

    /// Replaces the definition of the task called `target` with a node of another type. The
    /// task keeps its name, position and connections.
    fn replace_node(
        &mut self,
        target: &str,
        definition: Value,
        n8n: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout();
        let mut doc = layout.doc.clone();
        let Some(index) = layout
            .tasks
            .iter()
            .position(|task| task_name(task).as_deref() == Some(target))
        else {
            self.pending = Pending::Standalone;
            self.palette_open = false;
            cx.notify();
            return;
        };
        let mut task = Map::new();
        task.insert(target.to_owned(), definition);
        if let Some(tasks) = doc["do"].as_array_mut() {
            tasks[index] = Value::Object(task);
        }
        write_canvas_node_type(&mut doc, target, n8n);
        self.selected_index = index;
        self.selected_trigger = None;
        self.inspector_open = true;
        self.palette_open = false;
        self.pending = Pending::Standalone;
        self.settings_sync = true;
        self.forget_form_inputs();
        self.clear_search(window, cx);
        self.commit(&doc, window, cx);
    }

    /// The settings of the selected node, in a panel over the canvas.
    pub(crate) fn render_settings(
        &mut self,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected_task(layout);
        let trigger = self
            .selected_trigger
            .and_then(|index| layout.triggers.get(index).cloned().map(|t| (index, t)));
        let title = if let Some((_, trigger)) = &trigger {
            trigger["name"]
                .as_str()
                .unwrap_or("Database Trigger")
                .to_owned()
        } else if let Some(index) = selected {
            task_name(&layout.tasks[index]).unwrap_or_default()
        } else {
            String::new()
        };
        let has_node = trigger.is_some() || selected.is_some();
        let selected_name = selected.and_then(|index| task_name(&layout.tasks[index]));
        // The heading says what kind of node this is, and the line under it how that is written
        // in the workflow. The node's own name is the first field below.
        let (heading, node_line) = match (trigger.is_some(), selected, &selected_name) {
            (false, Some(index), Some(name)) => match read_canvas_node_type(&layout.doc, name) {
                Some(node) => (
                    node.label.to_owned(),
                    format!("Written as {}", node.ows_label()),
                ),
                None => {
                    let kind = task_definition(&layout.tasks[index])
                        .and_then(|definition| task_type(&definition).map(str::to_owned))
                        .unwrap_or_else(|| "task".to_owned());
                    (
                        format!("{} task", pretty_type(&kind)),
                        node_description(&kind).to_owned(),
                    )
                }
            },
            _ => (title.clone(), String::new()),
        };

        let mut header_actions = div().flex().items_center().gap_1();
        if has_node {
            header_actions = header_actions.child(
                Button::new("delete-selected-node")
                    .ghost()
                    .small()
                    .icon(icon_el("icons/trash.svg", 16.0, DANGER))
                    .tooltip("Delete node")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(index) = this.selected_trigger {
                            this.delete_trigger(index, window, cx);
                        } else if let Some(index) = selected {
                            this.delete_task(index, window, cx);
                            this.inspector_open = this.document()["do"]
                                .as_array()
                                .is_some_and(|tasks| !tasks.is_empty());
                        }
                    })),
            );
        }
        if trigger.is_none()
            && let Some(name) = selected_name.clone()
        {
            header_actions = header_actions.child(
                Button::new("change-node-type")
                    .outline()
                    .small()
                    .label("Change node")
                    .tooltip("Replace this node with another n8n node or OWS task")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The library opens over the canvas, so close the settings it replaces.
                        this.inspector_open = false;
                        this.open_palette(Pending::Replace(name.clone()), cx);
                    })),
            );
        }
        header_actions = header_actions.child(close_button("close-settings").on_click(
            cx.listener(|this, _, _, cx| {
                this.inspector_open = false;
                cx.notify();
            }),
        ));

        // An HTTP call is laid out as a request and its response, in a larger dialog.
        let http = trigger
            .is_none()
            .then_some(selected)
            .flatten()
            .and_then(|index| Some((index, task_definition(&layout.tasks[index])?)))
            .filter(|(_, definition)| definition["call"] == "http");
        let viewport = window.viewport_size();
        let (viewport_width, viewport_height) =
            (f32::from(viewport.width), f32::from(viewport.height));
        let http_width = (viewport_width - 48.0).min(1120.0);

        let mut body = div().flex().flex_col().gap_4().p_4();
        if let Some((index, definition)) = &http {
            let name = task_name(&layout.tasks[*index]).unwrap_or_default();
            if self.node_name.read(cx).value().as_ref() != name.as_str() {
                self.node_name
                    .update(cx, |state, cx| state.set_value(name.clone(), window, cx));
            }
            let advanced = self.render_advanced(*index, layout.tasks.len(), definition, window, cx);
            let request =
                self.render_http(&name, definition, http_width >= 860.0, advanced, window, cx);
            body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(div().px_4().pt_3().child(labelled(
                    "Node name",
                    Input::new(&self.node_name).aria_label("Node name"),
                )))
                .child(request);
        } else if let Some((index, trigger)) = trigger {
            if trigger["type"].as_str() == Some("database") {
                body = body.child(self.render_trigger_settings(index, &trigger, window, cx));
            }
        } else if let Some(index) = selected {
            let task = layout.tasks[index].clone();
            let name = task_name(&task).unwrap_or_default();
            let definition = task_definition(&task).unwrap_or_else(|| json!({}));
            let kind = task_type(&definition).unwrap_or("task").to_owned();
            // The name field edits the task as it is typed in; keep it on the selected node.
            if self.node_name.read(cx).value().as_ref() != name.as_str() {
                self.node_name
                    .update(cx, |state, cx| state.set_value(name.clone(), window, cx));
            }
            body = body.child(labelled(
                "Node name",
                Input::new(&self.node_name).aria_label("Node name"),
            ));
            let node = read_canvas_node_type(&layout.doc, &name).map(|node| node.id);
            body = body.child(match crate::params::for_task(&definition, node) {
                Some((base, params)) => {
                    let values = definition
                        .pointer(base)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let target = FormTarget::Task(name.clone());
                    self.param_fields(&target, base, params, &values, window, cx)
                        .into_any_element()
                }
                None => self.render_task_form(&name, &kind, &definition, window, cx),
            });
            if let Some((title, base, params)) = crate::params::extras(&definition) {
                let values = definition
                    .pointer(base)
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let target = FormTarget::Task(name.clone());
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_sm()
                                .child(title),
                        )
                        .child(self.param_fields(&target, base, params, &values, window, cx)),
                );
            }
            body = body.child(self.render_advanced(
                index,
                layout.tasks.len(),
                &definition,
                window,
                cx,
            ));
        } else {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(color(MUTED))
                    .child("Select a node on the canvas to edit its settings."),
            );
        }
        if let Some(message) = self.edit_error.clone() {
            body = body.child(
                div()
                    .px_4()
                    .pb_2()
                    .text_sm()
                    .text_color(color(DANGER))
                    .child(message),
            );
        }

        let dialog_name = format!("{heading} settings");
        let is_http = http.is_some();
        overlay().child(
            div()
                .map(|card| {
                    if is_http {
                        card.w(px(http_width))
                            .h(px((viewport_height - 48.0).min(760.0)))
                    } else {
                        card.w(px(560.)).max_h(px(760.))
                    }
                })
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    let key = &event.keystroke;
                    if is_http
                        && key.key == "enter"
                        && (key.modifiers.control || key.modifiers.platform)
                    {
                        cx.stop_propagation();
                        this.send_request(cx);
                    }
                }))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(13.))
                .border_1()
                .border_color(color(0x3c424b))
                .bg(color(PANEL))
                .shadow_lg()
                .focus_trap("settings-dialog", &self.settings_focus)
                .role(Role::Dialog)
                .aria_label(dialog_name)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(color(LINE))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(if has_node {
                                    heading
                                } else {
                                    "No node selected".to_owned()
                                }))
                                .when(has_node && !node_line.is_empty(), |header| {
                                    header.child(
                                        div()
                                            .text_xs()
                                            .text_color(color(MUTED))
                                            .child(node_line.clone()),
                                    )
                                }),
                        )
                        .child(header_actions),
                )
                .map(|card| {
                    // The request view scrolls its own columns.
                    if is_http {
                        card.child(body)
                    } else {
                        card.child(
                            div()
                                .id("settings-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .child(body),
                        )
                    }
                }),
        )
    }

    /// The task's call target, its fields as a form, and the advanced JSON of the whole task.
    fn render_task_form(
        &mut self,
        name: &str,
        kind: &str,
        definition: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = FormTarget::Task(name.to_owned());
        let mut column = div().flex().flex_col().gap_3();
        let mut fields = definition.clone();
        if kind == "call" {
            let call = definition["call"].as_str().unwrap_or_default().to_owned();
            let custom = !call.is_empty() && call != "http" && call != "openapi";
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(color(LINE))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_sm()
                            .child("Call target"),
                    )
                    .child(div().text_sm().text_color(color(MUTED)).child(
                        "Choose a built-in service or enter the name of a registered function.",
                    ))
                    .child({
                        let mut row = div().flex().flex_wrap().gap_1();
                        for (label, value) in
                            [("HTTP request", "http"), ("OpenAPI operation", "openapi")]
                        {
                            let selected = call == value;
                            let (target, pointer) = (target.clone(), "/call".to_owned());
                            row = row.child(
                                Button::new(SharedString::from(format!("call-{value}")))
                                    .small()
                                    .label(label)
                                    .when(selected, |b| b.primary())
                                    .when(!selected, |b| b.outline())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_form_value(
                                            &target,
                                            &pointer,
                                            Value::String(value.to_owned()),
                                            window,
                                            cx,
                                        );
                                    })),
                            );
                        }
                        let (custom_target, custom_pointer) = (target.clone(), "/call".to_owned());
                        row.child(
                            Button::new("call-custom")
                                .small()
                                .label(if custom {
                                    format!("Custom · {call}")
                                } else {
                                    "Custom function…".to_owned()
                                })
                                .when(custom, |b| b.primary())
                                .when(!custom, |b| b.outline())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !custom {
                                        this.apply_form_value(
                                            &custom_target,
                                            &custom_pointer,
                                            Value::String(String::new()),
                                            window,
                                            cx,
                                        );
                                    }
                                })),
                        )
                    })
                    .when(custom || call.is_empty(), |section| {
                        let input = self.form_input(
                            &target,
                            "/call",
                            call.clone(),
                            FieldKind::Text,
                            window,
                            cx,
                        );
                        section.child(labelled(
                            "Function name",
                            Input::new(&input).aria_label("Function name"),
                        ))
                    }),
            );
            if let Some(object) = fields.as_object_mut() {
                object.remove("call");
            }
        }
        let label = if kind == "call" {
            "Call options"
        } else {
            "Task options"
        };
        // What has a field of its own below is not drawn a second time here. It stays in the
        // values, because these fields write whole objects back.
        self.drawn_elsewhere = crate::params::extras(definition)
            .into_iter()
            .flat_map(|(_, base, params)| {
                params
                    .iter()
                    .map(move |param| format!("{base}/{}", param.key))
            })
            .collect();
        column = column.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(match fields.get("set").filter(|set| set.is_object()) {
                    // A set task is its fields; show them without the wrappers around them.
                    Some(set) if fields.as_object().is_some_and(|all| all.len() == 1) => {
                        self.value_form(&target, "/set", "Fields", set, window, cx)
                    }
                    _ => match crate::params::for_call(definition) {
                        Some(params) => {
                            let with = definition.get("with").cloned().unwrap_or_else(|| json!({}));
                            self.param_fields(&target, "/with", params, &with, window, cx)
                                .into_any_element()
                        }
                        None => self.value_form(&target, "", label, &fields, window, cx),
                    },
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(color(MUTED))
                        .child("Values may be OWS expressions, such as ${ .name }."),
                ),
        );

        self.drawn_elsewhere.clear();
        column.into_any_element()
    }

    /// Where the node sits in the list and its raw definition, folded away until asked for.
    fn render_advanced(
        &mut self,
        index: usize,
        count: usize,
        definition: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.settings_sync {
            self.settings_sync = false;
            let draft_text = serde_json::to_string_pretty(definition).unwrap_or_default();
            self.task_draft
                .update(cx, |state, cx| state.set_value(draft_text, window, cx));
        }
        let open = self.advanced_open;
        let column = div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(color(LINE))
            .child(
                div().flex().child(
                    Button::new("toggle-advanced")
                        .ghost()
                        .small()
                        .label(if open {
                            "Hide advanced"
                        } else {
                            "Show advanced"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.advanced_open = !this.advanced_open;
                            // Fill the JSON with the node as it is now.
                            this.settings_sync = true;
                            cx.notify();
                        })),
                ),
            );
        if !open {
            return column.into_any_element();
        }
        column
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("move-up")
                            .outline()
                            .small()
                            .label("Run earlier")
                            .disabled(index == 0)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.move_task(index, -1, window, cx)
                            })),
                    )
                    .child(
                        Button::new("move-down")
                            .outline()
                            .small()
                            .label("Run later")
                            .disabled(index + 1 >= count)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.move_task(index, 1, window, cx)
                            })),
                    ),
            )
            .child(labelled(
                "Node definition (JSON)",
                div()
                    .font_family("JetBrains Mono")
                    .child(crate::tab_through(
                        Textarea::new(&self.task_draft).aria_label("Node definition"),
                    )),
            ))
            .child(
                div().flex().child(
                    Button::new("apply-task-json")
                        .outline()
                        .small()
                        .label("Apply JSON")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let text = this.task_draft.read(cx).value().to_string();
                            match serde_json::from_str::<Value>(&text) {
                                Ok(value) if value.is_object() => {
                                    let mut doc = this.document();
                                    if let Some(name) = doc["do"]
                                        .as_array()
                                        .and_then(|tasks| tasks.get(index))
                                        .and_then(task_name)
                                    {
                                        replace_task_definition(&mut doc, index, &name, value);
                                        this.edit_error = None;
                                        this.forget_form_inputs();
                                        this.commit(&doc, window, cx);
                                    }
                                }
                                Ok(_) => {
                                    this.edit_error =
                                        Some("Node definition must be a JSON object".into())
                                }
                                Err(_) => {
                                    this.edit_error =
                                        Some("Node definition must be valid JSON".into())
                                }
                            }
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }
}
