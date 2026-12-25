//! The settings of an HTTP call, laid out as HTTP clients lay out a request: the method and
//! address with a Send button, tabs for parameters, headers, authentication and body, and the
//! response beside them.

mod model;

use std::collections::HashMap;

use gpui_kit::component::{
    Disableable as _, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
    select::{Select, SelectEvent, SelectState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Div, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use serde_json::Value;

use self::model::{Auth, BodyMode, Row, Scheme, Table};
use crate::document::{task_definition, task_name};
use crate::theme::*;
use crate::{EditorEvent, FormTarget, WorkflowEditor, pressable};

/// The longest response body drawn. Copy takes all of it.
const SHOWN_CHARS: usize = 20_000;

/// What came back from a request sent from a node's settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HttpExchange {
    /// The address that was requested.
    pub url: String,
    /// `None` when no response arrived.
    pub status: Option<u16>,
    pub duration_ms: i64,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Why there is no response.
    pub error: Option<String>,
}

enum Response {
    Sending,
    Done(HttpExchange),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RequestTab {
    Params,
    Headers,
    Auth,
    Body,
    Settings,
}

struct KvRow {
    id: u64,
    enabled: bool,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// The value as the task holds it, so that a number stays a number.
    held: Value,
    _subscriptions: [Subscription; 2],
}

/// The inputs showing one node's request.
struct Form {
    node: String,
    /// The task definition the inputs show. They are made again when it changes elsewhere.
    written: Value,
    url: Entity<InputState>,
    /// The inputs of the authentication scheme in use.
    auth: Vec<(model::Field, Entity<InputState>)>,
    body: Entity<TextareaState>,
    body_mode: BodyMode,
    body_invalid: bool,
    /// `None` when the table is written as an expression.
    params: Option<Vec<KvRow>>,
    headers: Option<Vec<KvRow>>,
    _subscriptions: Vec<Subscription>,
}

pub(crate) struct HttpView {
    form: Option<Form>,
    pub(crate) tab: RequestTab,
    response_headers: bool,
    method: Entity<SelectState<Vec<&'static str>>>,
    /// The last response of each node, by its name.
    responses: HashMap<String, Response>,
    can_send: bool,
    next_row: u64,
    _subscription: Subscription,
}

impl HttpView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<WorkflowEditor>) -> Self {
        let method = cx.new(|cx| SelectState::new(model::METHODS.to_vec(), None, window, cx));
        let subscription = cx.subscribe_in(
            &method,
            window,
            |this, _, event: &SelectEvent<Vec<&'static str>>, window, cx| {
                let SelectEvent::Confirm(Some(method)) = event else {
                    return;
                };
                let method = *method;
                this.edit_http(
                    |definition| model::set_method(definition, method),
                    window,
                    cx,
                );
            },
        );
        Self {
            form: None,
            tab: RequestTab::Params,
            response_headers: false,
            method,
            responses: HashMap::new(),
            can_send: false,
            next_row: 0,
            _subscription: subscription,
        }
    }

    /// Forgets the inputs and responses, when another workflow is loaded.
    pub(crate) fn reset(&mut self) {
        self.form = None;
        self.responses.clear();
    }
}

impl WorkflowEditor {
    /// Says that this host answers [`EditorEvent::SendRequest`], which shows the Send button.
    pub fn enable_send(&mut self, cx: &mut Context<Self>) {
        self.http.can_send = true;
        cx.notify();
    }

    /// The answer to a [`EditorEvent::SendRequest`] for the node of this name.
    pub fn set_response(&mut self, node: String, response: HttpExchange, cx: &mut Context<Self>) {
        let summary = match response.status {
            Some(status) => format!("Response {status} {}", reason(status)),
            None => "The request failed".to_owned(),
        };
        self.announce(summary, cx);
        self.http.responses.insert(node, Response::Done(response));
        cx.notify();
    }

    pub(crate) fn http_definition(&self, node: &str) -> Option<Value> {
        self.document()["do"]
            .as_array()?
            .iter()
            .find(|task| task_name(task).as_deref() == Some(node))
            .and_then(task_definition)
    }

    /// Changes the definition of the node the form shows.
    fn edit_http(
        &mut self,
        change: impl FnOnce(&mut Value),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.http.form.as_ref().map(|form| form.node.clone()) else {
            return;
        };
        let Some(mut definition) = self.http_definition(&node) else {
            return;
        };
        let before = definition.clone();
        change(&mut definition);
        if definition == before {
            cx.notify();
            return;
        }
        self.apply_form_value(&FormTarget::Task(node.clone()), "", definition, window, cx);
        let written = self.http_definition(&node);
        if let (Some(form), Some(written)) = (self.http.form.as_mut(), written) {
            form.written = written;
        }
        // The advanced JSON shows the same task.
        self.settings_sync = true;
        cx.notify();
    }

    fn text_input(
        &mut self,
        text: String,
        placeholder: &'static str,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .masked(masked)
        });
        input.update(cx, |state, cx| state.set_value(text, window, cx));
        input
    }

    fn kv_row(
        &mut self,
        table: Table,
        row: Row,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KvRow {
        self.http.next_row += 1;
        let text = if row.value.is_null() {
            String::new()
        } else {
            model::shown(&row.value)
        };
        let name = self.text_input(row.name, "Name", false, window, cx);
        let value = self.text_input(text, "Value", false, window, cx);
        let subscriptions = [&name, &value].map(|input| {
            cx.subscribe_in(
                input,
                window,
                move |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.table_edited(table, window, cx);
                    }
                },
            )
        });
        KvRow {
            id: self.http.next_row,
            enabled: row.enabled,
            name,
            value,
            held: row.value,
            _subscriptions: subscriptions,
        }
    }

    /// The rows of a table, with an empty one at the end to type the next into.
    fn kv_rows(
        &mut self,
        definition: &Value,
        table: Table,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<KvRow>> {
        let mut rows = model::rows(definition, table)?;
        rows.push(empty_row());
        Some(
            rows.into_iter()
                .map(|row| self.kv_row(table, row, window, cx))
                .collect(),
        )
    }

    fn table(&self, table: Table) -> Option<&Vec<KvRow>> {
        let form = self.http.form.as_ref()?;
        match table {
            Table::Query => form.params.as_ref(),
            Table::Headers => form.headers.as_ref(),
        }
    }

    fn table_mut(&mut self, table: Table) -> Option<&mut Vec<KvRow>> {
        let form = self.http.form.as_mut()?;
        match table {
            Table::Query => form.params.as_mut(),
            Table::Headers => form.headers.as_mut(),
        }
    }

    /// Writes a table's inputs into the task.
    fn table_edited(&mut self, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rows) = self.table(table) else {
            return;
        };
        let read: Vec<Row> = rows
            .iter()
            .map(|row| {
                let text = row.value.read(cx).value().to_string();
                Row {
                    enabled: row.enabled,
                    name: row.name.read(cx).value().to_string(),
                    value: model::typed_over(&row.held, &text),
                }
            })
            .collect();
        let grow = read.last().is_some_and(|row| {
            !row.name.is_empty() || row.value.as_str().is_none_or(|value| !value.is_empty())
        });
        if grow {
            let next = self.kv_row(table, empty_row(), window, cx);
            if let Some(rows) = self.table_mut(table) {
                rows.push(next);
            }
        }
        self.edit_http(
            |definition| model::set_rows(definition, table, &read),
            window,
            cx,
        );
    }

    /// Makes the inputs for this node, unless they already show its definition.
    fn sync_http_form(
        &mut self,
        node: &str,
        definition: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .http
            .form
            .as_ref()
            .is_some_and(|form| form.node == node && form.written == *definition)
        {
            return;
        }
        let url = self.text_input(
            model::url(definition),
            "https://api.example.com/items",
            false,
            window,
            cx,
        );
        let auth = match model::auth(definition) {
            Auth::Scheme(scheme) => model::fields(scheme, &model::grant(definition)),
            Auth::None | Auth::Other(_) => Vec::new(),
        };
        let auth: Vec<_> = auth
            .into_iter()
            .map(|field| {
                let text = model::auth_value(definition, field);
                let input = self.text_input(text, field.placeholder, field.masked, window, cx);
                (field, input)
            })
            .collect();
        let body = cx.new(|cx| TextareaState::new(window, cx).rows(12));
        let text = model::body_text(definition);
        body.update(cx, |state, cx| state.set_value(text, window, cx));

        let mut subscriptions = vec![cx.subscribe_in(
            &url,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let url = input.read(cx).value().to_string();
                    this.edit_http(|definition| model::set_url(definition, &url), window, cx);
                }
                InputEvent::Blur => this.take_query_from_url(window, cx),
                InputEvent::PressEnter { .. } => {
                    this.take_query_from_url(window, cx);
                    this.send_request(cx);
                }
                _ => {}
            },
        )];
        for (field, input) in &auth {
            let field = *field;
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.edit_http(
                            |definition| model::set_auth_value(definition, field, &text),
                            window,
                            cx,
                        );
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &body,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.body_edited(window, cx);
                }
            },
        ));

        let params = self.kv_rows(definition, Table::Query, window, cx);
        let headers = self.kv_rows(definition, Table::Headers, window, cx);
        self.http.form = Some(Form {
            node: node.to_owned(),
            written: definition.clone(),
            url,
            auth,
            body,
            body_mode: model::body_mode(definition),
            body_invalid: false,
            params,
            headers,
            _subscriptions: subscriptions,
        });
    }

    fn take_query_from_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.http.form.as_ref().map(|form| form.node.clone()) else {
            return;
        };
        let Some(mut definition) = self.http_definition(&node) else {
            return;
        };
        if !model::absorb_query(&mut definition) {
            return;
        }
        let url = model::url(&definition);
        let params = self.kv_rows(&definition, Table::Query, window, cx);
        self.edit_http(|held| *held = definition, window, cx);
        if let Some(form) = self.http.form.as_mut() {
            form.params = params;
            let input = form.url.clone();
            input.update(cx, |state, cx| state.set_value(url, window, cx));
        }
    }

    fn body_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.http.form.as_ref() else {
            return;
        };
        let mode = form.body_mode;
        let text = form.body.read(cx).value().to_string();
        let read = model::read_body(mode, &text);
        if let Some(form) = self.http.form.as_mut() {
            form.body_invalid = mode == BodyMode::Json && read.is_none();
        }
        match read {
            Some(body) => {
                self.edit_http(|definition| definition["with"]["body"] = body, window, cx)
            }
            None => cx.notify(),
        }
    }

    fn format_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.http.form.as_ref().map(|form| form.body.clone()) else {
            return;
        };
        let text = input.read(cx).value().to_string();
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if let Ok(text) = serde_json::to_string_pretty(&value) {
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    /// Sends the request of the node the form shows, if the host can.
    pub(crate) fn send_request(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.http.form.as_ref().map(|form| form.node.clone()) else {
            return;
        };
        let sending = matches!(self.http.responses.get(&node), Some(Response::Sending));
        if !self.http.can_send || sending {
            return;
        }
        let Some(definition) = self.http_definition(&node) else {
            return;
        };
        // What this node was given in the last run, so its expressions mean the same here.
        let input = self
            .execution
            .steps
            .iter()
            .rev()
            .find(|step| step.name == node)
            .and_then(|step| step.input_json.as_deref())
            .and_then(|text| serde_json::from_str(text).ok());
        self.http.responses.insert(node.clone(), Response::Sending);
        self.announce("Sending request", cx);
        cx.emit(EditorEvent::SendRequest {
            node,
            request: definition["with"].clone(),
            input,
        });
        cx.notify();
    }

    /// The request and its response. `wide` puts them side by side.
    pub(crate) fn render_http(
        &mut self,
        node: &str,
        definition: &Value,
        wide: bool,
        advanced: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_http_form(node, definition, window, cx);
        let method = model::method(definition);
        let select = self.http.method.clone();
        if select.read(cx).selected_value().copied() != Some(method.as_str()) {
            let index = model::METHODS.iter().position(|held| *held == method);
            select.update(cx, |state, cx| {
                state.set_selected_index(index.map(IndexPath::new), window, cx)
            });
        }
        let Some(url) = self.http.form.as_ref().map(|form| form.url.clone()) else {
            return div().into_any_element();
        };
        let sending = matches!(self.http.responses.get(node), Some(Response::Sending));

        let bar = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(130.))
                    .flex_shrink_0()
                    .child(Select::new(&select).accessibility_label("Method")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&url).aria_label("URL")),
            )
            .when(self.http.can_send, |bar| {
                bar.child(
                    Button::new("http-send")
                        .primary()
                        .label(if sending { "Sending…" } else { "Send" })
                        .tooltip("Send this request (Ctrl+Enter)")
                        .disabled(sending)
                        .on_click(cx.listener(|this, _, _, cx| this.send_request(cx))),
                )
            });

        let request = self.render_request(definition, advanced, cx);
        let response = self.render_response(node, cx);

        let columns = if wide {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .border_r_1()
                        .border_color(color(LINE))
                        .child(request.0)
                        .child(
                            div()
                                .id("http-request-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .child(request.1),
                        ),
                )
                .child(
                    div().flex().flex_col().flex_1().min_w_0().min_h_0().child(
                        div()
                            .id("http-response-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(response),
                    ),
                )
        } else {
            div().flex().flex_col().flex_1().min_h_0().child(
                div()
                    .id("http-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(request.0)
                    .child(request.1)
                    .child(response),
            )
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(color(LINE))
                    .child(bar),
            )
            .child(columns)
            .into_any_element()
    }

    /// The tab strip of the request, and the content of the chosen tab.
    fn render_request(
        &mut self,
        definition: &Value,
        advanced: AnyElement,
        cx: &mut Context<Self>,
    ) -> (Div, Div) {
        let count = |table| {
            model::rows(definition, table)
                .into_iter()
                .flatten()
                .filter(|row| row.enabled)
                .count()
        };
        let counted = |label: &str, count: usize| match count {
            0 => label.to_owned(),
            count => format!("{label} {count}"),
        };
        let marked = |label: &str, set: bool| match set {
            true => format!("{label} •"),
            false => label.to_owned(),
        };
        let tabs = [
            (RequestTab::Params, counted("Params", count(Table::Query))),
            (
                RequestTab::Headers,
                counted("Headers", count(Table::Headers)),
            ),
            (
                RequestTab::Auth,
                marked("Auth", model::auth(definition) != Auth::None),
            ),
            (
                RequestTab::Body,
                marked("Body", model::body_mode(definition) != BodyMode::None),
            ),
            (RequestTab::Settings, "Settings".to_owned()),
        ];
        let mut strip = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(color(LINE));
        for (index, (tab, label)) in tabs.into_iter().enumerate() {
            strip = strip.child(tab_button(
                ("http-tab", index),
                label,
                self.http.tab == tab,
                cx.listener(move |this, _, _, cx| {
                    this.http.tab = tab;
                    cx.notify();
                }),
            ));
        }
        let content = match self.http.tab {
            RequestTab::Params => {
                let preview = model::preview_url(definition);
                self.render_table(Table::Query, cx)
                    .when(!preview.is_empty(), |column| {
                        column.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_2()
                                .child(hint("URL preview"))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_xs()
                                        .text_color(color(TEXT_SOFT))
                                        .child(preview),
                                ),
                        )
                    })
            }
            RequestTab::Headers => self.render_table(Table::Headers, cx),
            RequestTab::Auth => self.render_auth(definition, cx),
            RequestTab::Body => self.render_body(cx),
            RequestTab::Settings => self.render_request_settings(definition, cx).child(advanced),
        };
        (strip, content.p_4())
    }

    fn render_table(&mut self, table: Table, cx: &mut Context<Self>) -> Div {
        let column = div().flex().flex_col().gap_2();
        let noun = match table {
            Table::Query => "Parameter",
            Table::Headers => "Header",
        };
        let Some(rows) = self.table(table) else {
            return column.child(hint(format!(
                "These {}s come from an expression. Edit it under Settings.",
                noun.to_lowercase()
            )));
        };
        let last = rows.len().saturating_sub(1);
        let mut names = Vec::new();
        let mut list = column.child(
            div()
                .flex()
                .gap_2()
                .child(div().w(px(20.)))
                .child(div().flex_1().child(hint("Name")))
                .child(div().flex_1().child(hint("Value")))
                .child(div().w(px(28.))),
        );
        for (index, row) in rows.iter().enumerate() {
            let id = row.id;
            let name = row.name.read(cx).value().to_string();
            let trailing = index == last;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(!row.enabled, |line| line.opacity(0.55))
                    .child(div().w(px(20.)).when(!trailing, |cell| {
                        cell.child(
                            Checkbox::new(("http-row-on", id as usize))
                                .checked(row.enabled)
                                .accessibility_label(format!("Send {noun} {name}"))
                                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                    let row = this
                                        .table_mut(table)
                                        .and_then(|rows| rows.iter_mut().find(|row| row.id == id));
                                    if let Some(row) = row {
                                        row.enabled = *on;
                                    }
                                    this.table_edited(table, window, cx);
                                })),
                        )
                    }))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&row.name)
                                .small()
                                .aria_label(format!("{noun} name")),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&row.value)
                                .small()
                                .aria_label(format!("{noun} value")),
                        ),
                    )
                    .child(div().w(px(28.)).when(!trailing, |cell| {
                        cell.child(
                            Button::new(("http-row-remove", id as usize))
                                .ghost()
                                .small()
                                .label("×")
                                .accessibility_label(format!("Remove {noun} {name}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(rows) = this.table_mut(table) {
                                        rows.retain(|row| row.id != id);
                                    }
                                    this.table_edited(table, window, cx);
                                })),
                        )
                    })),
            );
            if row.enabled && !name.is_empty() {
                names.push(name);
            }
        }
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(color(DANGER))
                    .child("A name is repeated. Only its last value is sent."),
            );
        }
        list
    }

    fn render_auth(&mut self, definition: &Value, cx: &mut Context<Self>) -> Div {
        let auth = model::auth(definition);
        let column = div().flex().flex_col().gap_3();
        if let Auth::Other(name) = &auth {
            return column
                .child(hint(format!(
                    "This request signs in with `{name}`, which has no fields here. Edit it \
                     under Settings, or remove it to choose another."
                )))
                .child(
                    div().child(
                        Button::new("http-auth-remove")
                            .outline()
                            .small()
                            .label("Remove authentication")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_http(
                                    |definition| {
                                        // `set_auth` leaves schemes it does not know alone.
                                        let url = model::url(definition);
                                        definition["with"]["endpoint"] = url.into();
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    ),
                );
        }
        let mut choices = div().flex().flex_wrap().gap_1();
        let options = [("No auth", Auth::None)].into_iter().chain(
            Scheme::ALL
                .into_iter()
                .map(|scheme| (scheme.label(), Auth::Scheme(scheme))),
        );
        for (index, (label, next)) in options.enumerate() {
            let chosen = next == auth;
            choices = choices.child(choice(
                ("http-auth", index),
                label,
                chosen,
                cx.listener(move |this, _, window, cx| {
                    if !chosen {
                        this.edit_http(|definition| model::set_auth(definition, &next), window, cx);
                        // Show the fields of the new scheme.
                        this.http.form = None;
                    }
                }),
            ));
        }
        let mut column = column.child(choices);
        let Auth::Scheme(scheme) = auth else {
            return column.child(hint("This request is sent without signing in."));
        };
        if scheme.has_grant() {
            let held = model::grant(definition);
            let mut grants = div().flex().flex_wrap().gap_1();
            for (index, (grant, label)) in model::GRANTS.into_iter().enumerate() {
                let chosen = grant == held;
                grants = grants.child(choice(
                    ("http-grant", index),
                    label,
                    chosen,
                    cx.listener(move |this, _, window, cx| {
                        if !chosen {
                            this.edit_http(
                                |definition| model::set_grant(definition, grant),
                                window,
                                cx,
                            );
                            this.http.form = None;
                        }
                    }),
                ));
            }
            column = column.child(field("Grant", grants));
        }
        let Some(form) = self.http.form.as_ref() else {
            return column;
        };
        for (shown, input) in &form.auth {
            let input = Input::new(input)
                .when(shown.masked, Input::mask_toggle)
                .aria_label(shown.label);
            column = column.child(field(shown.label, input));
        }
        match scheme {
            Scheme::Reference => column.child(hint(
                "The policy is declared in the workflow under use.authentications. Send cannot \
                 see it; run the workflow to sign in with it.",
            )),
            Scheme::OAuth2 | Scheme::Oidc => column
                .child(hint(
                    "Settings not shown here, such as audiences or how the client signs in, are \
                     kept. Edit them under Settings.",
                ))
                .child(secret_hint()),
            _ => column.child(secret_hint()),
        }
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> Div {
        let column = div().flex().flex_col().gap_3();
        let Some(form) = self.http.form.as_ref() else {
            return column;
        };
        let (mode, invalid, body) = (form.body_mode, form.body_invalid, form.body.clone());
        let mut choices = div().flex().flex_wrap().items_center().gap_1();
        for (index, (label, next)) in [
            ("None", BodyMode::None),
            ("JSON", BodyMode::Json),
            ("Text", BodyMode::Text),
        ]
        .into_iter()
        .enumerate()
        {
            choices = choices.child(choice(
                ("http-body", index),
                label,
                mode == next,
                cx.listener(move |this, _, window, cx| {
                    if mode != next {
                        this.edit_http(
                            |definition| model::set_body_mode(definition, next),
                            window,
                            cx,
                        );
                        // The body and its Content-Type header both changed.
                        this.http.form = None;
                    }
                }),
            ));
        }
        if mode == BodyMode::Json {
            choices = choices.child(div().flex_1()).child(
                Button::new("http-body-format")
                    .ghost()
                    .small()
                    .label("Format")
                    .tooltip("Indent the JSON")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.format_body(window, cx);
                        this.body_edited(window, cx);
                    })),
            );
        }
        let column = column.child(choices);
        if mode == BodyMode::None {
            return column.child(hint("This request has no body."));
        }
        column
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .child(crate::tab_through(
                        Textarea::new(&body).aria_label("Request body"),
                    )),
            )
            .child(if invalid {
                div()
                    .text_xs()
                    .text_color(color(DANGER))
                    .child("Not valid JSON yet. The last valid body is kept.")
            } else if mode == BodyMode::Json {
                hint("JSON, or an expression such as ${ . }")
            } else {
                hint(
                    "The playground sends this as written. The ows-rs runtime sends it as a \
                     quoted JSON string.",
                )
            })
    }

    fn render_request_settings(&mut self, definition: &Value, cx: &mut Context<Self>) -> Div {
        let output = definition["with"]["output"]
            .as_str()
            .unwrap_or("content")
            .to_owned();
        let mut choices = div().flex().flex_wrap().gap_1();
        for (index, (label, value)) in [
            ("Response body", "content"),
            ("Status, headers and body", "response"),
            ("Raw bytes", "raw"),
        ]
        .into_iter()
        .enumerate()
        {
            choices = choices.child(choice(
                ("http-output", index),
                label,
                output == value,
                cx.listener(move |this, _, window, cx| {
                    this.edit_http(
                        |definition| definition["with"]["output"] = value.into(),
                        window,
                        cx,
                    );
                }),
            ));
        }
        let redirect = definition["with"]["redirect"].as_bool().unwrap_or(false);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("The task returns", choices))
            .child(
                Checkbox::new("http-redirect")
                    .checked(redirect)
                    .label("Treat redirect (3xx) responses as success")
                    .on_click(cx.listener(|this, on: &bool, window, cx| {
                        let on = *on;
                        this.edit_http(
                            |definition| definition["with"]["redirect"] = on.into(),
                            window,
                            cx,
                        );
                    })),
            )
    }

    fn render_response(&mut self, node: &str, cx: &mut Context<Self>) -> Div {
        let column = div().flex().flex_col().gap_3().p_4();
        let title = div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child("Response");
        let exchange = match self.http.responses.get(node) {
            None if !self.http.can_send => {
                return column
                    .child(title)
                    .child(hint("This application does not send requests."));
            }
            None => {
                return column
                    .child(title)
                    .child(hint("Send the request to see the response here."))
                    .child(hint(
                        "Expressions are filled from this node's input in the last run, or \
                         else from the workflow input.",
                    ));
            }
            Some(Response::Sending) => return column.child(title).child(hint("Sending…")),
            Some(Response::Done(exchange)) => exchange.clone(),
        };
        let sent = div()
            .font_family("JetBrains Mono")
            .text_xs()
            .text_color(color(MUTED))
            .child(exchange.url.clone());
        let Some(status) = exchange.status else {
            return column
                .child(title)
                .child(
                    div().text_sm().text_color(color(DANGER)).child(
                        exchange
                            .error
                            .unwrap_or_else(|| "No response arrived.".to_owned()),
                    ),
                )
                .child(sent);
        };
        let tone = match status {
            200..=299 => SUCCESS,
            300..=399 => RUNNING,
            _ => DANGER,
        };
        let headers = self.http.response_headers;
        let shown = if headers {
            exchange
                .headers
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            pretty(&exchange.body)
        };
        let copied = shown.clone();
        let cut = shown.chars().count() > SHOWN_CHARS;
        let shown: String = shown.chars().take(SHOWN_CHARS).collect();

        column
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(title)
                    .child(
                        div()
                            .px_2()
                            .rounded_md()
                            .border_1()
                            .border_color(color(tone))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(tone))
                            .child(format!("{status} {}", reason(status))),
                    )
                    .child(hint(format!("{} ms", exchange.duration_ms)))
                    .child(hint(size(exchange.body.len()))),
            )
            .child(sent)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(tab_button(
                        "http-response-body",
                        "Body".to_owned(),
                        !headers,
                        cx.listener(|this, _, _, cx| {
                            this.http.response_headers = false;
                            cx.notify();
                        }),
                    ))
                    .child(tab_button(
                        "http-response-headers",
                        format!("Headers {}", exchange.headers.len()),
                        headers,
                        cx.listener(|this, _, _, cx| {
                            this.http.response_headers = true;
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("http-response-copy")
                            .ghost()
                            .small()
                            .label("Copy")
                            .tooltip("Copy what is shown")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                                this.announce("Copied", cx);
                            })),
                    ),
            )
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(color(LINE))
                    .font_family("JetBrains Mono")
                    .text_xs()
                    .child(if shown.is_empty() {
                        "(empty)".to_owned()
                    } else {
                        shown
                    }),
            )
            .when(cut, |column| {
                column.child(hint(format!(
                    "Only the first {SHOWN_CHARS} characters are shown. Copy takes all of it."
                )))
            })
    }
}

fn empty_row() -> Row {
    Row {
        enabled: true,
        name: String::new(),
        value: Value::String(String::new()),
    }
}

fn hint(text: impl Into<SharedString>) -> Div {
    div().text_xs().text_color(color(MUTED)).child(text.into())
}

fn secret_hint() -> Div {
    hint(
        "Saved in the workflow as typed. To keep a secret out of it, use an expression such as \
         ${ .token } and pass it in the workflow input.",
    )
}

fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(color(TEXT_SOFT)).child(label))
        .child(control)
}

/// One of a row of exclusive choices.
fn choice(
    id: (&'static str, usize),
    label: &'static str,
    chosen: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .when(chosen, |button| button.primary())
        .when(!chosen, |button| button.outline())
        .on_click(on_click)
}

fn tab_button(
    id: impl Into<gpui_kit::ElementId>,
    label: String,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> gpui_kit::Stateful<Div> {
    pressable(div().id(id), label.clone())
        .role(Role::Tab)
        .aria_selected(selected)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(tint(0x00000000))
        .text_sm()
        .cursor_pointer()
        .text_color(color(if selected { ACCENT } else { MUTED }))
        .when(selected, |tab| tab.bg(tint(0xc8f16914)))
        .child(label)
        .on_click(on_click)
}

/// A JSON body indented; anything else as it came.
fn pretty(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| body.to_owned())
}

fn size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}
