//! A node editor for Open Workflow Specification definitions, built with GPUI.
//!
//! The editor draws a workflow as tasks and triggers on a pannable, zoomable canvas. Every edit
//! is written back into the definition text, so the JSON view, validation and execution always
//! see what the canvas did. It mirrors the Dioxus editor (`ows-workflow-editor`) screen for
//! screen: the same tabs, toolbar, node cards, node library, settings, and logs drawer.
//!
//! The host owns validation and execution. It listens for [`EditorEvent`]s and pushes results
//! back with the `set_*` methods.

mod assets;
mod canvas;
mod catalog;

pub use catalog::core_node_workflows;
mod document;
mod forms;
mod http;
mod keyboard;
mod logs;
mod lookup;
mod panels;
mod param_form;
mod params;
mod theme;

pub use assets::EditorAssets;
pub use http::HttpExchange;
pub(crate) use keyboard::pressable;
pub use keyboard::tab_through;
pub use theme::{apply_theme, follow_app_theme};

use document::*;
use gpui_kit::component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Escape, InputEvent, InputState, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, deferred, div, px, relative,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use theme::*;

/// The result of the last validation of the definition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ValidationState {
    pub checking: bool,
    pub valid: bool,
    pub errors: Vec<String>,
}

/// The run in progress or the last run, shown in the logs drawer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkflowExecution {
    pub running: bool,
    pub execution_id: Option<String>,
    pub status: Option<String>,
    pub started_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub input_json: Option<String>,
    pub output: Option<String>,
    pub error: Option<String>,
    pub steps: Vec<WorkflowExecutionStep>,
}

/// One step of a run: its name, status, timing and the data it read and wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkflowExecutionStep {
    pub name: String,
    pub status: String,
    pub duration_ms: Option<i64>,
    pub input_json: Option<String>,
    pub output_json: Option<String>,
}

/// A finished run, kept in the execution history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkflowExecutionRecord {
    pub execution_id: String,
    pub status: String,
    pub started_at: String,
    pub duration_ms: Option<i64>,
    pub input_json: String,
    pub output_json: Option<String>,
    pub error: Option<String>,
    pub steps: Vec<WorkflowExecutionStep>,
}

/// An entry of the Examples menu.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowExample {
    pub id: String,
    pub label: String,
}

/// What the editor asks its host to do.
#[derive(Clone, Debug, PartialEq)]
pub enum EditorEvent {
    /// The definition changed; the new text is attached.
    Change(String),
    /// Validate this text without taking it as the definition (the advanced JSON of a node).
    Validate(String),
    /// Run the workflow.
    Execute,
    /// Open the import dialog.
    Import,
    /// Open the workflow input dialog.
    ConfigureInput,
    /// An example was picked from the Examples menu.
    SelectExample(String),
    /// List the schemas, tables or columns a database node can name, for a host that called
    /// [`WorkflowEditor::enable_database_lookup`]. `request` is the task's `with` object with
    /// `operation` set to the listing to run. Answer with
    /// [`WorkflowEditor::set_database_names`].
    ListDatabase {
        node: String,
        operation: String,
        call: String,
        request: serde_json::Value,
    },
    /// Listen for database row changes on this table.
    ListenDatabaseEvent(String),
    /// Something to read out, for hosts without a screen reader interface of their own.
    Announce(String),
    /// Send the request of an HTTP node, for a host that called [`WorkflowEditor::enable_send`].
    /// `request` is the task's `with` object with its expressions still in it, to be filled from
    /// `input` or, without one, from the workflow input. Answer with
    /// [`WorkflowEditor::set_response`].
    SendRequest {
        node: String,
        request: serde_json::Value,
        input: Option<serde_json::Value>,
    },
}

pub(crate) const TOP_BAR_HEIGHT: f64 = 48.0;
pub(crate) const EXECUTION_LIST_WIDTH: f64 = 250.0;
pub(crate) const EXECUTION_DETAILS_WIDTH: f64 = 420.0;

/// The three sections of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Editor,
    Text,
    Executions,
}

/// A pointer gesture in progress. Node and connection positions are in canvas units; pointer
/// positions are in window pixels.
#[derive(Clone, Debug)]
pub(crate) enum Drag {
    Node {
        index: usize,
        pointer: (f64, f64),
        start: (f64, f64),
        moved: bool,
    },
    Pan {
        pointer: (f64, f64),
        start: (f64, f64),
    },
    Connect {
        from: String,
        start: (f64, f64),
        pointer: (f64, f64),
        canvas_pointer: (f64, f64),
    },
    Logs {
        pointer_y: f32,
        start_height: f32,
    },
}

/// Where the node library adds a new node: nowhere, after an output, or into a connection.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pending {
    Standalone,
    After(String),
    Insert(String, String),
    /// Choosing a new node type for the named task; the task keeps its name and connections.
    Replace(String),
}

/// The points a connection is drawn through, in canvas pixels.
pub(crate) type Polyline = Vec<(f32, f32)>;

/// A field of the node settings form that has an input. Edits go back to the definition.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FormTarget {
    Task(String),
    Trigger(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    Text,
    Integer,
    Decimal,
    /// A number when it reads as one, otherwise text such as an expression.
    Loose,
    /// Text shown as dots.
    Secret,
    /// A list of texts, one on each line.
    Lines,
    /// The entry at this index of a list of values, the last step of the field's pointer.
    Item(usize),
    /// JSON, saved once it parses.
    Json,
    /// `name: value` lines, all texts.
    /// `name: value` lines for the keys without a field of their own, which are listed.
    Extra(&'static [&'static str]),
    /// A setting that is taken out of the task when its field is emptied, with the objects
    /// left empty below the first `keep` steps of its pointer. `json` as for [`Self::Json`].
    Optional {
        keep: usize,
        json: bool,
    },
}

/// The canvas as it is drawn: the parsed definition, its nodes and where they sit.
pub(crate) struct Layout {
    pub doc: Value,
    pub tasks: Vec<Value>,
    pub triggers: Vec<Value>,
    pub positions: Vec<(f64, f64)>,
    pub trigger_positions: Vec<(f64, f64)>,
    pub connections: Vec<(String, String)>,
    pub add_position: (f64, f64),
}

pub struct WorkflowEditor {
    pub(crate) definition: String,
    pub(crate) definition_text: Entity<TextareaState>,
    pub(crate) task_draft: Entity<TextareaState>,
    pub(crate) node_name: Entity<InputState>,
    pub(crate) search: Entity<InputState>,
    pub(crate) focus: FocusHandle,
    pub(crate) form_inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    pub(crate) form_areas: HashMap<String, (Entity<TextareaState>, Subscription)>,
    /// Settings the generic form leaves out while it is drawn, as they have fields of their own.
    pub(crate) drawn_elsewhere: Vec<String>,
    /// The HTTP request shown in a node's settings, and the responses to it.
    pub(crate) http: http::HttpView,
    pub(crate) settings_sync: bool,
    /// Whether the settings panel shows its advanced part.
    pub(crate) advanced_open: bool,
    /// Set when the node library opens, so the next draw puts the cursor in its search box.
    pub(crate) focus_search: bool,
    /// The focus handles of the node cards, by [`keyboard::card_key`].
    pub(crate) node_focus: HashMap<String, FocusHandle>,
    /// The card that had the keyboard at the last draw.
    pub(crate) last_card_focus: Option<String>,
    /// Holds the keyboard inside the settings panel, and inside the node library.
    pub(crate) settings_focus: FocusHandle,
    pub(crate) library_focus: FocusHandle,
    /// Whether the settings were open at the last draw.
    pub(crate) settings_shown: bool,
    /// The node library's rows, for moving through them with the arrow keys.
    pub(crate) library_rows: Vec<FocusHandle>,
    /// What each of those rows is called, for reading out.
    pub(crate) library_names: Vec<String>,
    pub(crate) library_scroll: ScrollHandle,
    /// Where the keyboard was when the library opened, to go back to if it is closed.
    pub(crate) library_return: Option<FocusHandle>,
    /// The output a connection is being made from with the keyboard.
    pub(crate) connect_from: Option<String>,
    /// What to read out ahead of the name of the next card to get the keyboard.
    pub(crate) said_first: Option<&'static str>,
    /// The zoom and pan of the node editor, kept while Executions has its own.
    editor_view: Option<(i32, (f64, f64))>,
    /// Set when the canvas has changed size and the graph may need fitting into it.
    fit_pending: bool,
    pub(crate) text_error: Option<String>,
    pub(crate) edit_error: Option<String>,
    pub(crate) validation: ValidationState,
    pub(crate) execution: WorkflowExecution,
    pub(crate) history: Vec<WorkflowExecutionRecord>,
    pub(crate) examples: Vec<WorkflowExample>,
    pub(crate) examples_open: bool,
    pub(crate) notice: Option<String>,
    pub(crate) notice_dismissed: bool,
    database_lookup: bool,
    lookups: lookup::Lookups,
    pub(crate) database_backend: String,
    pub(crate) database_tables: Vec<String>,
    pub(crate) database_listening: bool,
    pub(crate) database_event: Option<String>,
    pub(crate) tab: Tab,
    pub(crate) selected_index: usize,
    pub(crate) selected_trigger: Option<usize>,
    pub(crate) inspector_open: bool,
    pub(crate) palette_open: bool,
    pub(crate) pending: Pending,
    pub(crate) more_menu: Option<usize>,
    pub(crate) zoom: i32,
    pub(crate) pan: (f64, f64),
    pub(crate) drag: Option<Drag>,
    pub(crate) preview_positions: Option<Vec<(f64, f64)>>,
    pub(crate) space_pressed: bool,
    pub(crate) selected_connection: Option<(String, String)>,
    pub(crate) edge_polylines: Vec<((String, String), Polyline)>,
    pub(crate) logs_open: bool,
    pub(crate) logs_height: f32,
    pub(crate) logs_run: Option<String>,
    pub(crate) logs_step: Option<usize>,
    pub(crate) logs_input: bool,
    pub(crate) execution_run: Option<String>,
    pub(crate) execution_node: Option<String>,
    pub(crate) canvas_bounds:
        std::rc::Rc<std::cell::Cell<Option<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for WorkflowEditor {}

impl WorkflowEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let definition_text = cx.new(|cx| TextareaState::new(window, cx).rows(12));
        let task_draft = cx.new(|cx| TextareaState::new(window, cx).rows(8));
        let node_name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search nodes"));
        let subscriptions = vec![
            cx.subscribe_in(
                &definition_text,
                window,
                |this, state, _: &InputEvent, _, cx| {
                    let text = state.read(cx).value().to_string();
                    this.on_text_edited(text, cx);
                },
            ),
            cx.subscribe_in(
                &node_name,
                window,
                |this, state, _: &InputEvent, window, cx| {
                    let name = state.read(cx).value().trim().to_owned();
                    this.rename_selected(name, window, cx);
                },
            ),
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    // Enter adds the first match, so the library works from the keyboard.
                    if matches!(event, InputEvent::PressEnter { .. }) && this.palette_open {
                        this.pick_first_match(window, cx);
                    }
                    cx.notify();
                },
            ),
        ];
        let starter = format_json(&starter_document());
        let mut editor = Self {
            definition: starter.clone(),
            definition_text: definition_text.clone(),
            task_draft,
            node_name,
            search,
            focus: cx.focus_handle(),
            form_inputs: HashMap::new(),
            form_areas: HashMap::new(),
            drawn_elsewhere: Vec::new(),
            http: http::HttpView::new(window, cx),
            database_lookup: false,
            lookups: Default::default(),
            settings_sync: false,
            advanced_open: false,
            focus_search: false,
            node_focus: HashMap::new(),
            last_card_focus: None,
            settings_focus: cx.focus_handle(),
            library_focus: cx.focus_handle(),
            settings_shown: false,
            library_rows: Vec::new(),
            library_names: Vec::new(),
            library_scroll: ScrollHandle::new(),
            library_return: None,
            connect_from: None,
            said_first: None,
            editor_view: None,
            fit_pending: false,
            text_error: None,
            edit_error: None,
            validation: ValidationState::default(),
            execution: WorkflowExecution::default(),
            history: Vec::new(),
            examples: Vec::new(),
            examples_open: false,
            notice: None,
            notice_dismissed: false,
            database_backend: String::new(),
            database_tables: Vec::new(),
            database_listening: false,
            database_event: None,
            tab: Tab::Editor,
            selected_index: 0,
            selected_trigger: None,
            inspector_open: false,
            palette_open: false,
            pending: Pending::Standalone,
            more_menu: None,
            zoom: 100,
            pan: (0.0, 0.0),
            drag: None,
            preview_positions: None,
            space_pressed: false,
            selected_connection: None,
            edge_polylines: Vec::new(),
            logs_open: false,
            logs_height: 300.0,
            logs_run: None,
            logs_step: None,
            logs_input: false,
            execution_run: None,
            execution_node: None,
            canvas_bounds: Default::default(),
            _subscriptions: subscriptions,
        };
        editor.set_text(starter, window, cx);
        editor
    }

    /// Replaces the definition, for example after an import or an example. The selection and
    /// any open settings are reset.
    pub fn set_definition(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text(text, window, cx);
        self.selected_index = 0;
        self.selected_trigger = None;
        self.inspector_open = false;
        self.selected_connection = None;
        self.text_error = None;
        self.edit_error = None;
        self.http.reset();
        cx.notify();
    }

    /// The definition text as the editor holds it.
    pub fn definition(&self) -> &str {
        &self.definition
    }

    pub fn set_validation(&mut self, validation: ValidationState, cx: &mut Context<Self>) {
        self.validation = validation;
        self.notice_dismissed = false;
        cx.notify();
    }

    pub fn set_execution(&mut self, execution: WorkflowExecution, cx: &mut Context<Self>) {
        self.execution = execution;
        cx.notify();
    }

    pub fn set_execution_history(
        &mut self,
        history: Vec<WorkflowExecutionRecord>,
        cx: &mut Context<Self>,
    ) {
        self.history = history;
        cx.notify();
    }

    pub fn set_examples(&mut self, examples: Vec<WorkflowExample>, cx: &mut Context<Self>) {
        self.examples = examples;
        cx.notify();
    }

    /// A message from the host, shown in the notification at the top right.
    pub fn set_notice(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.notice = notice;
        self.notice_dismissed = false;
        cx.notify();
    }

    /// The database the Database Trigger settings read tables from, and its listening state.
    pub fn set_database(
        &mut self,
        backend: String,
        tables: Vec<String>,
        listening: bool,
        event: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.database_backend = backend;
        self.database_tables = tables;
        self.database_listening = listening;
        self.database_event = event;
        cx.notify();
    }

    /// Sets the text of the definition and of the Text editor, without telling the host.
    pub(crate) fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.definition = text.clone();
        self.definition_text
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Takes the text typed in the Text editor as the definition.
    fn on_text_edited(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.definition {
            return;
        }
        self.definition = text.clone();
        self.text_error = None;
        cx.emit(EditorEvent::Change(text));
        cx.notify();
    }

    /// Writes a changed workflow back into the definition and tells the host.
    pub(crate) fn commit(&mut self, next: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let text = format_json(next);
        self.set_text(text.clone(), window, cx);
        cx.emit(EditorEvent::Change(text));
        cx.notify();
    }

    /// The definition, parsed. A definition that does not parse shows the starter workflow.
    pub(crate) fn document(&self) -> Value {
        parse_document(&self.definition).unwrap_or_else(|_| starter_document())
    }

    /// The canvas as it is drawn now, including the node positions of a drag in progress.
    pub(crate) fn layout(&self) -> Layout {
        let doc = self.document();
        let tasks = doc["do"].as_array().cloned().unwrap_or_default();
        let triggers = doc["document"]["metadata"]["triggers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let content_width = 1000.0_f64.max(500.0 + tasks.len() as f64 * 230.0);
        let default_start_x =
            (content_width - (132.0 + tasks.len().saturating_sub(1) as f64 * 230.0)) / 2.0;
        let stored = read_canvas_positions(&doc, &tasks, default_start_x);
        let positions = match &self.preview_positions {
            Some(preview) if preview.len() == tasks.len() => preview.clone(),
            _ => stored,
        };
        let content_height = positions
            .iter()
            .map(|(_, y)| y + 220.0)
            .fold(900.0_f64, f64::max);
        let add_position = positions
            .last()
            .map(|(x, y)| (x + 230.0, *y))
            .unwrap_or((content_width / 2.0 - 66.0, content_height / 2.0 - 48.0));
        let first_visible = tasks
            .iter()
            .enumerate()
            .find(|(_, task)| task_kind_is_supported(task))
            .and_then(|(index, _)| positions.get(index).copied());
        let trigger_positions = triggers
            .iter()
            .enumerate()
            .map(|(index, _)| match first_visible {
                Some(position) => (position.0 - 230.0, position.1 + index as f64 * 150.0),
                None => (
                    content_width / 2.0 - 296.0,
                    content_height / 2.0 - 48.0 + index as f64 * 150.0,
                ),
            })
            .collect();
        let visible: std::collections::HashSet<String> = tasks
            .iter()
            .filter(|task| task_kind_is_supported(task))
            .filter_map(task_name)
            .collect();
        let connections = read_canvas_connections(&doc, &tasks)
            .into_iter()
            .filter(|(from, to)| {
                let (source, _) = split_connection_source(from);
                visible.contains(source) && visible.contains(to)
            })
            .collect();
        Layout {
            doc,
            tasks,
            triggers,
            positions,
            trigger_positions,
            connections,
            add_position,
        }
    }

    /// The step of the selected node, clamped to the tasks that exist.
    pub(crate) fn selected_task(&self, layout: &Layout) -> Option<usize> {
        if layout.tasks.is_empty() {
            None
        } else {
            Some(self.selected_index.min(layout.tasks.len() - 1))
        }
    }

    /// Renames the selected task as the name field is typed in.
    fn rename_selected(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.inspector_task(cx) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let mut doc = self.document();
        let Some(old) = doc["do"]
            .as_array()
            .and_then(|tasks| tasks.get(index))
            .and_then(task_name)
        else {
            return;
        };
        if old == name {
            return;
        }
        // The body moves with the name: read it before the rename rewrites the task.
        let definition = task_definition_value(&doc["do"][index]);
        rename_canvas_node(&mut doc, &old, &name);
        replace_task_definition(&mut doc, index, &name, definition);
        self.commit(&doc, window, cx);
    }

    /// The index of the selected task when its settings are open, if any.
    pub(crate) fn inspector_task(&self, _cx: &Context<Self>) -> Option<usize> {
        if self.inspector_open && self.selected_trigger.is_none() {
            Some(self.selected_index)
        } else {
            None
        }
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        // Executions has a narrower canvas with its own view; the editor's comes back after.
        if tab == Tab::Executions && self.tab != Tab::Executions {
            self.editor_view = Some((self.zoom, self.pan));
            self.fit_pending = true;
        } else if tab != Tab::Executions
            && let Some((zoom, pan)) = self.editor_view.take()
        {
            (self.zoom, self.pan) = (zoom, pan);
        }
        if tab != self.tab {
            self.announce(
                match tab {
                    Tab::Editor => "Node editor",
                    Tab::Text => "Text editor",
                    Tab::Executions => "Executions",
                },
                cx,
            );
        }
        self.tab = tab;
        self.examples_open = false;
        self.more_menu = None;
        if tab == Tab::Text {
            self.text_error = None;
            cx.emit(EditorEvent::Validate(self.definition.clone()));
        }
        cx.notify();
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = [
            (Tab::Editor, "Node editor"),
            (Tab::Text, "Text editor"),
            (Tab::Executions, "Executions"),
        ];
        let mut tab_row = div().flex().gap_1();
        for (tab, label) in tabs {
            let active = self.tab == tab;
            let button = pressable(div().id(label), label)
                .role(Role::Tab)
                .aria_selected(active);
            tab_row = tab_row.child(
                button
                    .border_1()
                    .border_color(tint(0x00000000))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .text_color(color(if active { ACCENT } else { 0x9298a2 }))
                    .when(active, |tab| tab.bg(tint(0xc8f16912)))
                    .hover(|style| style.text_color(color(TEXT)))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx))),
            );
        }

        let running = self.execution.running;
        let blocked = self.validation.checking || !self.validation.valid || running;
        let run_title = if self.validation.checking {
            "Validating workflow"
        } else if !self.validation.valid {
            "Fix validation errors before running"
        } else if running {
            "Workflow is running"
        } else {
            "Run workflow"
        };
        let mut tools = div().flex().items_center().gap_1();
        tools = tools.child(self.render_examples_menu(cx));
        tools = tools.child(text_button("import", "Import", "icons/file.svg").on_click(
            cx.listener(|_, _, _, cx| {
                cx.emit(EditorEvent::Import);
            }),
        ));
        tools = tools.child(text_button("input", "Input", "").on_click(cx.listener(
            |_, _, _, cx| {
                cx.emit(EditorEvent::ConfigureInput);
            },
        )));
        tools = tools.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .mr_1()
                .pr_2()
                .border_r_1()
                .border_color(color(0x363b43))
                .child(
                    pressable(div().id("run-workflow"), run_title)
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(34.))
                        .px_3()
                        .rounded_md()
                        .border_1()
                        .border_color(color(ACCENT))
                        .bg(color(ACCENT))
                        .text_color(color(ACCENT_INK))
                        .font_weight(FontWeight::BOLD)
                        .when(blocked, |button| button.opacity(0.55))
                        .when(!blocked, |button| button.cursor_pointer())
                        .child(if running { "Running" } else { "Run" })
                        .child(icon_el(
                            if running {
                                "icons/clock.svg"
                            } else {
                                "icons/play.svg"
                            },
                            15.0,
                            ACCENT_INK,
                        ))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !blocked {
                                cx.emit(EditorEvent::Execute);
                            }
                        })),
                )
                .when(running, |group| {
                    group.child(div().text_xs().text_color(color(MUTED)).child(run_title))
                }),
        );
        tools = tools.child(
            icon_tool("add-node", "icons/plus.svg", "Add standalone node").on_click(cx.listener(
                |this, _, _, cx| {
                    this.open_palette(Pending::Standalone, cx);
                },
            )),
        );
        tools = tools.child(
            icon_tool("search-nodes", "icons/search.svg", "Search nodes").on_click(cx.listener(
                |this, _, _, cx| {
                    this.open_palette(Pending::Standalone, cx);
                },
            )),
        );

        div()
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(TOP_BAR_HEIGHT as f32))
            .px_4()
            .gap_2()
            .border_b_1()
            .border_color(color(LINE))
            .bg(color(TOOLBAR))
            .child(tab_row)
            .child(tools)
    }

    pub(crate) fn open_palette(&mut self, pending: Pending, cx: &mut Context<Self>) {
        self.pending = pending;
        self.palette_open = true;
        self.focus_search = true;
        self.examples_open = false;
        cx.notify();
    }

    fn render_examples_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut wrapper = div().relative().child(
            text_button("examples", "Examples…", "").on_click(cx.listener(|this, _, _, cx| {
                this.examples_open = !this.examples_open;
                cx.notify();
            })),
        );
        if self.examples_open && !self.examples.is_empty() {
            let mut list = div()
                .absolute()
                .top(px(40.))
                .right_0()
                .w(px(200.))
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(color(BORDER))
                .bg(color(PANEL))
                .shadow_lg()
                .occlude()
                .flex()
                .flex_col();
            for example in &self.examples {
                let id = example.id.clone();
                list = list.child(
                    pressable(
                        div().id(SharedString::from(format!("example-{}", example.id))),
                        format!("Example: {}", example.label),
                    )
                    .border_1()
                    .border_color(tint(0x00000000))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .text_sm()
                    .text_color(color(TEXT))
                    .hover(|style| style.bg(tint(0x2a2e35ff)))
                    .cursor_pointer()
                    .child(example.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.examples_open = false;
                        cx.emit(EditorEvent::SelectExample(id.clone()));
                        cx.notify();
                    })),
                );
            }
            // Deferred so the menu paints above the canvas, which comes later in the tree.
            wrapper = wrapper.child(deferred(list).with_priority(1));
        }
        wrapper
    }

    fn render_text(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = cx;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_4()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family("JetBrains Mono")
                    // Tab indents here, so Escape is the way out.
                    .capture_action(|_: &Escape, window, cx| {
                        cx.stop_propagation();
                        keyboard::step_focus("root::Tab", window, cx);
                    })
                    .child(
                        Textarea::new(&self.definition_text)
                            .h(relative(1.))
                            .aria_label("Workflow definition. Tab indents, Escape leaves."),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(color(MUTED))
                    .child("Tab indents. Press Escape to leave the editor."),
            )
            .when_some(self.text_error.clone(), |column, message| {
                column.child(div().text_sm().text_color(color(DANGER)).child(message))
            })
    }

    fn render_notice(&self, layout: &Layout, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let selected_node_open = self.palette_open || self.inspector_open;
        let _ = selected_node_open;
        let workflow_errors: Vec<String> = self
            .validation
            .errors
            .iter()
            .flat_map(|error| error.split("; "))
            .map(str::trim)
            .filter(|error| !error.is_empty())
            .map(format_validation_error)
            .collect();
        let show_validation =
            !self.validation.checking && !workflow_errors.is_empty() && !self.inspector_open;
        let _ = layout;
        if self.notice_dismissed || (self.notice.is_none() && !show_validation) {
            return None;
        }
        let heading = if self.notice.is_some() {
            "Workflow issue"
        } else {
            "Validation issues"
        };
        let mut card = div()
            .absolute()
            // Below the top bar, so it never covers Run.
            .top(px(60.))
            // Beside the Executions panel rather than over it.
            .right(px(if self.tab == Tab::Executions {
                EXECUTION_DETAILS_WIDTH as f32 + 16.0
            } else {
                16.0
            }))
            .w(px(440.))
            .max_h(px(480.))
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(color(DANGER_BORDER))
            .bg(tint(0x332222f2))
            .text_color(color(0xffc1b8))
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
                    .child(
                        pressable(div().id("dismiss-notice"), "Dismiss message")
                            .border_1()
                            .border_color(tint(0x00000000))
                            .cursor_pointer()
                            .child(icon_el("icons/x.svg", 14.0, 0xffc1b8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice_dismissed = true;
                                cx.notify();
                            })),
                    ),
            );
        if let Some(message) = self.notice.clone() {
            card = card.child(div().text_sm().child(message));
        }
        if show_validation {
            for (index, error) in workflow_errors.into_iter().enumerate() {
                card = card.child(
                    div()
                        .id(("validation", index))
                        .text_sm()
                        .child(format!("• {error}")),
                );
            }
        }
        Some(card)
    }
}

/// A text button with an optional icon, styled like the Dioxus toolbar.
pub(crate) fn text_button(
    id: &'static str,
    label: &str,
    icon: &'static str,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut button = pressable(div().id(id), label.to_owned())
        .flex()
        .items_center()
        .gap_2()
        .h(px(34.))
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(color(BORDER))
        .bg(color(0x202329))
        .text_size(px(12.))
        .text_color(color(TEXT_SOFT))
        .cursor_pointer()
        .hover(|style| {
            style
                .border_color(color(BORDER_HOVER))
                .bg(color(0x25282e))
                .text_color(color(TEXT))
        });
    if !icon.is_empty() {
        button = button.child(icon_el(icon, 15.0, TEXT_SOFT));
    }
    button.child(label.to_owned())
}

/// An icon-only toolbar button with a tooltip.
pub(crate) fn icon_tool(id: &'static str, icon: &'static str, title: &str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon_el(icon, 17.0, 0xb9bec7))
        .tooltip(title.to_owned())
}

/// An icon from the editor's set, drawn in one colour.
pub(crate) fn icon_el(path: &str, size: f32, hex: u32) -> Icon {
    Icon::empty()
        .path(path.to_owned())
        .w(px(size))
        .h(px(size))
        .text_color(color(hex))
}

/// The task definition's body; a task is `{ name: { kind: body } }`, see `task_definition`.
pub(crate) fn task_definition_value(task: &Value) -> Value {
    task_definition(task).unwrap_or_else(|| json!({}))
}

impl Render for WorkflowEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::sync(cx);
        let layout = self.layout();
        if std::mem::take(&mut self.fit_pending) {
            // The canvas has not been drawn at its new size yet, so work it out from the
            // panels beside it and the bar above it.
            let window_size = window.viewport_size();
            let view = (
                f64::from(f32::from(window_size.width))
                    - EXECUTION_LIST_WIDTH
                    - EXECUTION_DETAILS_WIDTH,
                f64::from(f32::from(window_size.height)) - TOP_BAR_HEIGHT,
            );
            self.fit_if_hidden(&layout, view);
        }
        self.follow_focus(&layout, window, cx);
        // The settings take the keyboard when they open, and leave it on their node's card.
        let settings_shown = self.tab == Tab::Editor && self.inspector_open;
        let opened = settings_shown && !self.settings_shown;
        let closed = !settings_shown && self.settings_shown;
        self.settings_shown = settings_shown;
        let card = match self.selected_trigger {
            Some(index) => keyboard::Card::Trigger(index),
            None => keyboard::Card::Task(self.selected_index),
        };
        if opened {
            window.focus(&self.settings_focus, cx);
            let name = match card {
                keyboard::Card::Task(index) => {
                    layout.tasks.get(index).and_then(document::task_name)
                }
                keyboard::Card::Trigger(_) => None,
            };
            let name = name.unwrap_or_else(|| "the trigger".to_owned());
            self.announce(format!("Settings for {name}. Escape closes."), cx);
        } else if closed && !self.palette_open {
            if keyboard::cards(&layout).contains(&card) {
                let handle = self.card_handle(keyboard::card_key(&layout, card), cx);
                window.focus(&handle, cx);
            } else {
                window.focus(&self.focus, cx);
            }
        }
        if std::mem::take(&mut self.focus_search) {
            self.library_return = window.focused(cx);
            self.announce(
                "Add a step. Type to search, then press the down arrow to browse.",
                cx,
            );
            self.search.update(cx, |state, cx| state.focus(window, cx));
        } else if (self.palette_open || self.inspector_open) && window.focused(cx).is_none() {
            // Without a focused element, Escape would never reach the editor.
            window.focus(&self.focus, cx);
        }
        let mut root = div()
            .id("workflow-editor")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(color(BACKGROUND))
            .text_color(color(TEXT))
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_mouse_move(
                cx.listener(|this, event: &gpui_kit::MouseMoveEvent, window, cx| {
                    this.on_drag_move(event.position, window, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.on_drag_end(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_canvas_key(event, window, cx);
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.on_canvas_key_up(event, cx);
            }))
            .child(self.render_topbar(cx));

        root = match self.tab {
            Tab::Text => root.child(self.render_text(cx)),
            _ => root.child(self.render_workspace(&layout, window, cx)),
        };
        if self.tab != Tab::Executions {
            root = root.child(self.render_logs_drawer(cx));
        }
        if self.palette_open {
            root = root.child(self.render_palette(cx));
        }
        if self.tab == Tab::Editor && self.inspector_open {
            root = root.child(self.render_settings(&layout, window, cx));
        }
        if let Some(notice) = self.render_notice(&layout, cx) {
            root = root.child(notice);
        }
        root
    }
}

impl WorkflowEditor {
    fn render_workspace(
        &mut self,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let executions = self.tab == Tab::Executions;
        let mut row = div().flex().flex_1().min_h_0().w_full();
        if executions {
            row = row.child(self.render_execution_list(cx));
        }
        row = row.child(self.render_stage(layout, window, cx));
        if executions {
            row = row.child(self.render_execution_details(cx));
        }
        row
    }

    /// Mouse moves drive every drag, so a drag keeps going when the pointer leaves its handle.
    fn on_drag_move(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = (f32::from(position.x) as f64, f32::from(position.y) as f64);
        let scale = self.zoom as f64 / 100.0;
        match self.drag.clone() {
            Some(Drag::Node {
                index,
                pointer,
                start,
                moved,
            }) => {
                let moved = moved || (x - pointer.0).abs() + (y - pointer.1).abs() > 3.0;
                let layout = self.layout();
                let mut positions = layout.positions.clone();
                if index < positions.len() {
                    positions[index] = (
                        (start.0 + (x - pointer.0) / scale).max(0.0),
                        (start.1 + (y - pointer.1) / scale).max(0.0),
                    );
                }
                self.preview_positions = Some(positions);
                self.drag = Some(Drag::Node {
                    index,
                    pointer,
                    start,
                    moved,
                });
            }
            Some(Drag::Pan { pointer, start }) => {
                self.pan = (start.0 + x - pointer.0, start.1 + y - pointer.1);
            }
            Some(Drag::Connect {
                from,
                start,
                pointer,
                ..
            }) => {
                let canvas_pointer = (
                    start.0 + (x - pointer.0) / scale,
                    start.1 + (y - pointer.1) / scale,
                );
                self.drag = Some(Drag::Connect {
                    from,
                    start,
                    pointer,
                    canvas_pointer,
                });
            }
            Some(Drag::Logs {
                pointer_y,
                start_height,
            }) => {
                self.logs_height = (start_height + pointer_y - y as f32)
                    .clamp(logs::MIN_LOGS_HEIGHT, logs::MAX_LOGS_HEIGHT);
            }
            None => return,
        }
        let _ = window;
        cx.notify();
    }

    /// Finishes a gesture. A node that was only clicked is selected; a node that moved is saved.
    fn on_drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Node { index, moved, .. } => {
                if moved {
                    if let Some(positions) = self.preview_positions.take() {
                        let mut doc = self.document();
                        let tasks = doc["do"].as_array().cloned().unwrap_or_default();
                        save_canvas_positions(&mut doc, &tasks, &positions);
                        self.commit(&doc, window, cx);
                    }
                } else {
                    self.preview_positions = None;
                    self.selected_index = index;
                    self.selected_trigger = None;
                    self.more_menu = None;
                }
            }
            Drag::Connect { .. } => {}
            _ => {}
        }
        self.preview_positions = None;
        cx.notify();
    }
}
