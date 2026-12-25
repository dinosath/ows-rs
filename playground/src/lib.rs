//! The OWS workflow playground: the GPUI node editor with a runner, as a desktop app and as a web
//! app. The web app runs entirely in the page, so it can be hosted on GitHub Pages.

mod examples;
mod host;
mod question;
mod runner;

use examples::{STARTER_WORKFLOW, WORKFLOW_EXAMPLES};
use futures_util::StreamExt as _;
use gpui_kit::component::{
    Disableable as _, FocusTrapElement as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TaskExt as _, Window, div, px,
};
use host::PlaygroundHost;
use ows_gpui_editor::{
    EditorAssets, EditorEvent, ValidationState, WorkflowEditor, WorkflowExample, WorkflowExecution,
    WorkflowExecutionRecord,
};
use question::QuestionDialog;
use runner::{Engine, elapsed_ms, fetch_text, normalize_import, now_ms, validate_ows};
use serde_json::Value;
use std::borrow::Cow;

/// The fonts the editor is drawn with. They are bundled so the web app looks the same everywhere.
fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!("../fonts/IBMPlexSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-Regular.ttf").as_slice()),
    ]
}

/// Starts the GPUI services every window needs.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    ows_gpui_editor::apply_theme(cx);
    cx.text_system()
        .add_fonts(bundled_fonts())
        .expect("the bundled fonts are valid");
}

/// The playground window: the editor, and the import and input dialogs over it.
pub struct Playground {
    editor: Entity<WorkflowEditor>,
    definition: String,
    validation: ValidationState,
    execution: WorkflowExecution,
    history: Vec<WorkflowExecutionRecord>,
    run_count: u64,
    run_input: String,
    import: Option<Import>,
    input: Option<InputDialog>,
    /// What a running workflow is asking for.
    question: Option<QuestionDialog>,
    engine: Engine,
    /// Holds the keyboard for a dialog that has no text field.
    dialog_focus: FocusHandle,
    /// Where the keyboard was before a dialog opened, to go back to when it closes.
    dialog_return: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

/// The import dialog: a URL, pasted text, or (on the desktop) a file.
struct Import {
    url: Entity<InputState>,
    paste: Entity<TextareaState>,
    error: Option<String>,
    importing: bool,
}

/// The dialog for the JSON value a run is given.
struct InputDialog {
    draft: Entity<TextareaState>,
    error: Option<String>,
}

fn examples() -> Vec<WorkflowExample> {
    WORKFLOW_EXAMPLES
        .iter()
        .map(|(id, label, _)| WorkflowExample {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
        })
        .collect()
}

fn now_iso() -> String {
    #[cfg(target_family = "wasm")]
    {
        js_sys::Date::new_0()
            .to_iso_string()
            .as_string()
            .unwrap_or_default()
    }
    #[cfg(not(target_family = "wasm"))]
    {
        chrono::Utc::now().to_rfc3339()
    }
}

/// A workflow of one task that runs `call` with `request`.
fn listing(call: &str, request: &serde_json::Value) -> String {
    serde_json::json!({
        "document": {"dsl": "1.0.3", "namespace": "editor", "name": "listing", "version": "0.1.0"},
        "do": [{"list": {"call": call, "with": request}}]
    })
    .to_string()
}

/// The names in the rows a listing answered with.
fn names_of(
    operation: &str,
    result: Result<serde_json::Value, String>,
) -> Result<Vec<String>, String> {
    let column = match operation {
        "listSchemas" => "schema_name",
        "listTables" => "table_name",
        _ => "column_name",
    };
    Ok(result?
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row[column].as_str())
        .map(str::to_owned)
        .collect())
}

impl Playground {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| WorkflowEditor::new(window, cx));
        let validation = validate_ows(STARTER_WORKFLOW);
        editor.update(cx, |editor, cx| {
            editor.set_definition(STARTER_WORKFLOW.to_owned(), window, cx);
            editor.set_validation(validation.clone(), cx);
            editor.set_examples(examples(), cx);
            editor.enable_send(cx);
            editor.enable_database_lookup(cx);
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &EditorEvent, window, cx| {
                this.on_editor_event(event, window, cx);
            },
        );
        let (host, mut questions) = PlaygroundHost::new();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(ask) = questions.next().await {
                let shown =
                    this.update_in(cx, |this, window, cx| this.open_question(ask, window, cx));
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            question: None,
            engine: Engine::new(host),
            editor,
            definition: STARTER_WORKFLOW.to_owned(),
            validation,
            execution: WorkflowExecution::default(),
            history: Vec::new(),
            run_count: 0,
            run_input: "{}".to_owned(),
            import: None,
            input: None,
            dialog_focus: cx.focus_handle(),
            dialog_return: None,
            _subscriptions: vec![subscription],
        }
    }

    fn on_editor_event(
        &mut self,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Change(text) => {
                self.definition = text.clone();
                self.set_validation(validate_ows(text), cx);
                self.set_notice(None, cx);
            }
            EditorEvent::Validate(text) => self.set_validation(validate_ows(text), cx),
            EditorEvent::Execute => self.execute(cx),
            EditorEvent::Import => self.open_import(window, cx),
            EditorEvent::ConfigureInput => self.open_input(window, cx),
            EditorEvent::SelectExample(id) => self.select_example(id, window, cx),
            EditorEvent::Announce(message) => announce(message),
            EditorEvent::SendRequest {
                node,
                request,
                input,
            } => self.send_request(node.clone(), request.clone(), input.clone(), cx),
            EditorEvent::ListDatabase {
                node,
                operation,
                call,
                request,
            } => self.list_database(
                node.clone(),
                operation.clone(),
                call.clone(),
                request.clone(),
                cx,
            ),
            EditorEvent::ListenDatabaseEvent(_) => {
                self.set_notice(
                    Some("Database events are not connected in this static playground.".to_owned()),
                    cx,
                );
            }
        }
    }

    /// Runs a database node as a listing, to offer the names it finds.
    fn list_database(
        &mut self,
        node: String,
        operation: String,
        call: String,
        request: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .engine
            .run(listing(&call, &request), serde_json::Value::Null);
        cx.spawn(async move |this, cx| {
            let names = names_of(&operation, asked.await.result);
            let _ = this.update(cx, |this, cx| {
                this.editor.update(cx, |editor, cx| {
                    editor.set_database_names(node, operation, names, cx);
                });
            });
        })
        .detach();
    }

    fn set_validation(&mut self, validation: ValidationState, cx: &mut Context<Self>) {
        self.validation = validation.clone();
        self.editor
            .update(cx, |editor, cx| editor.set_validation(validation, cx));
    }

    fn set_notice(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_notice(notice, cx));
    }

    fn select_example(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, _, source)) = WORKFLOW_EXAMPLES
            .iter()
            .find(|(example, _, _)| *example == id)
        else {
            return;
        };
        match normalize_import(source) {
            Ok((source, validation)) => {
                self.run_input = "{}".to_owned();
                self.definition = source.clone();
                self.validation = validation.clone();
                self.editor.update(cx, |editor, cx| {
                    editor.set_definition(source, window, cx);
                    editor.set_validation(validation, cx);
                    editor.set_notice(None, cx);
                });
            }
            Err(error) => self.set_notice(Some(format!("Could not load example: {error}")), cx),
        }
    }

    /// Sends the request of one node, for the response pane of its settings.
    fn send_request(
        &mut self,
        node: String,
        request: Value,
        input: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let input = match input {
            Some(input) => Ok(input),
            None => serde_json::from_str(&self.run_input),
        };
        let sent = input.map(|input| self.engine.send(request, input));
        cx.spawn(async move |this, cx| {
            let exchange = match sent {
                Ok(sent) => sent.await,
                Err(error) => ows_gpui_editor::HttpExchange {
                    error: Some(format!("Run input must be valid JSON: {error}")),
                    ..Default::default()
                },
            };
            this.update(cx, |this, cx| {
                this.editor
                    .update(cx, |editor, cx| editor.set_response(node, exchange, cx));
            })
            .ok();
        })
        .detach();
    }

    /// Runs the definition with the saved input. The run shows in the logs as soon as it starts,
    /// and its steps and result replace that when it ends.
    fn execute(&mut self, cx: &mut Context<Self>) {
        if !self.validation.valid || self.validation.checking {
            self.set_notice(
                Some("Fix validation issues before running the workflow.".to_owned()),
                cx,
            );
            return;
        }
        let started = now_ms();
        let input: Value = match serde_json::from_str(&self.run_input) {
            Ok(input) => input,
            Err(error) => {
                self.set_notice(Some(format!("Run input must be valid JSON: {error}")), cx);
                return;
            }
        };
        let started_at = now_iso();
        let id = format!("browser-{}", self.run_count + 1);
        self.run_count += 1;
        let source = self.definition.clone();
        let input_json = serde_json::to_string_pretty(&input).unwrap_or_else(|_| "{}".to_owned());
        self.execution = WorkflowExecution {
            running: true,
            execution_id: Some(id.clone()),
            status: Some("running".to_owned()),
            started_at: Some(started_at.clone()),
            duration_ms: None,
            input_json: Some(input_json.clone()),
            output: None,
            error: None,
            steps: Vec::new(),
        };
        self.push_execution(cx);
        let running = self.engine.run(source, input.clone());
        cx.spawn(async move |this, cx| {
            let outcome = running.await;
            let steps = outcome.steps;
            let (status, output, error) = match outcome.result {
                Ok(output) => ("succeeded".to_owned(), Some(output), None),
                Err(error) => ("failed".to_owned(), None, Some(error)),
            };
            let duration_ms = elapsed_ms(started);
            let output_json = output
                .as_ref()
                .and_then(|value| serde_json::to_string_pretty(value).ok());
            this.update(cx, |this, cx| {
                this.execution = WorkflowExecution {
                    running: false,
                    execution_id: Some(id.clone()),
                    status: Some(status.clone()),
                    started_at: Some(started_at.clone()),
                    duration_ms: Some(duration_ms),
                    input_json: Some(input_json.clone()),
                    output: output_json.clone(),
                    error: error.clone(),
                    steps: steps.clone(),
                };
                this.history.insert(
                    0,
                    WorkflowExecutionRecord {
                        execution_id: id,
                        status,
                        started_at,
                        duration_ms: Some(duration_ms),
                        input_json,
                        output_json,
                        error: error.clone(),
                        steps,
                    },
                );
                this.push_execution(cx);
                announce(&match &error {
                    Some(error) => format!("Workflow failed: {error}"),
                    None => "Workflow succeeded".to_owned(),
                });
                this.set_notice(error, cx);
            })
            .ok();
        })
        .detach();
    }

    fn push_execution(&mut self, cx: &mut Context<Self>) {
        let execution = self.execution.clone();
        let history = self.history.clone();
        self.editor.update(cx, |editor, cx| {
            editor.set_execution(execution, cx);
            editor.set_execution_history(history, cx);
        });
    }

    /// Remembers where the keyboard is before a dialog takes it, and says which dialog.
    fn before_dialog(&mut self, title: &str, window: &Window, cx: &App) {
        if self.import.is_none() && self.input.is_none() && self.question.is_none() {
            self.dialog_return = window.focused(cx);
        }
        announce(title);
    }

    fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.before_dialog("Import workflow", window, cx);
        let url = cx
            .new(|cx| InputState::new(window, cx).placeholder("https://example.com/workflow.yaml"));
        let paste = cx.new(|cx| TextareaState::new(window, cx).rows(8));
        self.import = Some(Import {
            url,
            paste,
            error: None,
            importing: false,
        });
        if let Some(import) = &self.import {
            import.paste.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Takes an imported document as the definition, or says why it could not be read.
    fn import_source(
        &mut self,
        source: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match normalize_import(source) {
            Ok((json, validation)) => {
                self.definition = json.clone();
                self.validation = validation.clone();
                self.import = None;
                self.editor.update(cx, |editor, cx| {
                    editor.set_definition(json, window, cx);
                    editor.set_validation(validation, cx);
                    editor.set_notice(None, cx);
                });
            }
            Err(error) => {
                if let Some(import) = self.import.as_mut() {
                    import.error = Some(format!("Could not import {name}: {error}"));
                    import.importing = false;
                }
            }
        }
        cx.notify();
    }

    fn import_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(import) = self.import.as_ref() else {
            return;
        };
        let text = import.paste.read(cx).value().to_string();
        self.import_source(&text, "the pasted workflow", window, cx);
    }

    fn import_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(import) = self.import.as_mut() else {
            return;
        };
        let url = import.url.read(cx).value().trim().to_owned();
        if url.is_empty() {
            return;
        }
        import.importing = true;
        import.error = None;
        let entity = cx.entity();
        window
            .spawn(cx, async move |cx| {
                let source = fetch_text(&url).await;
                cx.update(|window, cx| {
                    entity.update(cx, |this, cx| match source {
                        Ok(source) => this.import_source(&source, &url, window, cx),
                        Err(error) => {
                            if let Some(import) = this.import.as_mut() {
                                import.error = Some(error);
                                import.importing = false;
                            }
                            cx.notify();
                        }
                    })
                })
                .ok();
            })
            .detach();
    }

    #[cfg(not(target_family = "wasm"))]
    fn import_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let entity = cx.entity();
        window
            .spawn(cx, async move |cx| {
                let Ok(Ok(Some(paths))) = picked.await else {
                    return;
                };
                let Some(path) = paths.first().cloned() else {
                    return;
                };
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let source = std::fs::read_to_string(&path)
                    .map_err(|error| format!("Could not read {name}: {error}"));
                cx.update(|window, cx| {
                    entity.update(cx, |this, cx| match source {
                        Ok(source) => this.import_source(&source, &name, window, cx),
                        Err(error) => {
                            if let Some(import) = this.import.as_mut() {
                                import.error = Some(error);
                            }
                            cx.notify();
                        }
                    })
                })
                .ok();
            })
            .detach();
    }

    fn open_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.before_dialog("Workflow input", window, cx);
        let draft = cx.new(|cx| TextareaState::new(window, cx).rows(10));
        let current = self.run_input.clone();
        draft.update(cx, |state, cx| state.set_value(current, window, cx));
        draft.update(cx, |state, cx| state.focus(window, cx));
        self.input = Some(InputDialog { draft, error: None });
        cx.notify();
    }

    fn save_input(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.input.as_mut() else {
            return;
        };
        let text = dialog.draft.read(cx).value().to_string();
        match serde_json::from_str::<Value>(&text) {
            Ok(_) => {
                self.run_input = text;
                self.input = None;
            }
            Err(error) => {
                dialog.error = Some(format!("Input must be valid JSON: {error}"));
            }
        }
        cx.notify();
    }
}

/// A full-window backdrop with a card in its middle, like the editor's own dialogs.
fn dialog_card(title: &str, body: impl IntoElement, focus: &FocusHandle) -> gpui_kit::Div {
    let card = div()
        .w(px(560.))
        .max_h(px(720.))
        .flex()
        .flex_col()
        .rounded(px(13.))
        .border_1()
        .border_color(ows_gpui_editor_color(0x3c424b))
        .bg(ows_gpui_editor_color(0x191c21))
        .text_color(ows_gpui_editor_color(0xe8eaed))
        .shadow_lg()
        // Tab stays inside the dialog while it is open.
        .focus_trap("dialog", focus)
        .role(Role::Dialog)
        .aria_label(SharedString::from(title.to_owned()))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_4()
                .border_b_1()
                .border_color(ows_gpui_editor_color(0x30343b))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_owned()),
                ),
        )
        .child(
            div()
                .id("dialog-body")
                .flex_1()
                .min_h_0()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .overflow_y_scroll()
                .child(body),
        );
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .right_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p_5()
        .bg(ows_gpui_editor_color_alpha(0x090a0ccc))
        .occlude()
        .child(card)
}

fn ows_gpui_editor_color(hex: u32) -> gpui_kit::Hsla {
    gpui_kit::rgb(hex).into()
}

fn ows_gpui_editor_color_alpha(hex_alpha: u32) -> gpui_kit::Hsla {
    gpui_kit::rgba(hex_alpha).into()
}

fn muted(text: &str) -> gpui_kit::Div {
    div()
        .text_sm()
        .text_color(ows_gpui_editor_color(0x8d939e))
        .child(text.to_owned())
}

fn error_text(message: &str) -> gpui_kit::Div {
    div()
        .text_sm()
        .text_color(ows_gpui_editor_color(0xff8a7a))
        .child(message.to_owned())
}

impl Playground {
    fn render_import(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let import = self.import.as_ref()?;
        let importing = import.importing;
        let url_empty = import.url.read(cx).value().trim().is_empty();
        let mut body = div().flex().flex_col().gap_3();
        #[cfg(not(target_family = "wasm"))]
        {
            body = body.child(
                Button::new("choose-workflow-file")
                    .outline()
                    .label("Choose a workflow file…")
                    .disabled(importing)
                    .on_click(cx.listener(|this, _, window, cx| this.import_file(window, cx))),
            );
        }
        body = body
            .child(muted("Or paste a workflow (JSON or YAML)"))
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .child(ows_gpui_editor::tab_through(
                        Textarea::new(&import.paste).aria_label("Pasted workflow"),
                    )),
            )
            .child(
                Button::new("import-pasted")
                    .outline()
                    .label("Import pasted workflow")
                    .disabled(importing)
                    .on_click(cx.listener(|this, _, window, cx| this.import_pasted(window, cx))),
            )
            .child(muted("Or import from a URL"))
            .child(Input::new(&import.url).aria_label("Workflow URL"))
            .child(muted("The URL must allow browser cross-origin requests (CORS). The response is read in your browser and is not uploaded."));
        if let Some(error) = import.error.as_deref() {
            body = body.child(error_text(error));
        }
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("import-url")
                        .primary()
                        .label(if importing {
                            "Importing…"
                        } else {
                            "Import workflow"
                        })
                        .disabled(importing || url_empty)
                        .on_click(cx.listener(|this, _, window, cx| this.import_url(window, cx))),
                )
                .child(
                    Button::new("cancel-import")
                        .outline()
                        .label("Cancel")
                        .disabled(importing)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.import = None;
                            cx.notify();
                        })),
                ),
        );
        Some(dialog_card("Import workflow", body, &self.dialog_focus))
    }

    fn render_input(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let dialog = self.input.as_ref()?;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(muted("Provide the JSON value passed to the workflow."))
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .child(ows_gpui_editor::tab_through(
                        Textarea::new(&dialog.draft).aria_label("Workflow input"),
                    )),
            )
            .child(muted("Use {} when the workflow needs no input. The value is kept until you close the playground."));
        if let Some(error) = dialog.error.as_deref() {
            body = body.child(error_text(error));
        }
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("save-input")
                        .primary()
                        .label("Save input")
                        .on_click(cx.listener(|this, _, _, cx| this.save_input(cx))),
                )
                .child(
                    Button::new("cancel-input")
                        .outline()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.input = None;
                            cx.notify();
                        })),
                ),
        );
        Some(dialog_card("Workflow input", body, &self.dialog_focus))
    }
}

impl Playground {
    /// Closes the dialog on top, as Escape does. A running workflow's question is cancelled.
    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        if self.question.take().is_none()
            && self.input.take().is_none()
            && self.import.as_ref().is_some_and(|import| !import.importing)
        {
            self.import = None;
        }
        cx.notify();
    }
}

/// Reads a message out to a screen reader in the browser, through the page's live region.
/// On the desktop the window itself is readable, so there is nothing to add.
fn announce(message: &str) {
    #[cfg(target_family = "wasm")]
    if let Some(region) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("announcer"))
    {
        region.set_text_content(Some(message));
    }
    #[cfg(not(target_family = "wasm"))]
    let _ = message;
}

impl Render for Playground {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.import.is_none()
            && self.input.is_none()
            && self.question.is_none()
            && let Some(back) = self.dialog_return.take()
        {
            window.focus(&back, cx);
        }
        div()
            .size_full()
            .relative()
            .bg(ows_gpui_editor_color(0x101114))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_dialog(cx);
                }
            }))
            .child(self.editor.clone())
            .when_some(self.render_import(cx), |root, dialog| root.child(dialog))
            .when_some(self.render_input(cx), |root, dialog| root.child(dialog))
            .when_some(self.render_question(cx), |root, dialog| root.child(dialog))
    }
}

/// Opens the playground in a new window.
pub fn open_playground(cx: &mut App) {
    #[cfg(not(target_family = "wasm"))]
    let options = desktop_window_options(cx);
    #[cfg(target_family = "wasm")]
    let options = gpui_kit::WindowOptions::default();
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Playground::new(window, cx))
    })
    .detach_and_log_err(cx);
}

/// Where the desktop window opens: a 1280 by 800 window, centred on the screen.
#[cfg(not(target_family = "wasm"))]
fn desktop_window_options(cx: &App) -> gpui_kit::WindowOptions {
    use gpui_kit::{Bounds, SharedString, Size, TitlebarOptions, WindowBounds, px, size};
    let preferred = size(px(1280.), px(800.));
    let window_size = cx.primary_display().map_or(preferred, |display| {
        let available = display.bounds().size;
        Size {
            width: preferred.width.min(available.width * 0.9),
            height: preferred.height.min(available.height * 0.9),
        }
    });
    gpui_kit::WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            window_size,
            cx,
        ))),
        window_min_size: Some(size(px(720.), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("OWS Workflow Playground")),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Runs the playground as a desktop app.
#[cfg(not(target_family = "wasm"))]
pub fn run_desktop() {
    gpui_kit::application()
        .with_assets(EditorAssets::new(gpui_kit::assets::Assets))
        .run(|cx| {
            init(cx);
            open_playground(cx);
            cx.activate(true);
        });
}

/// The browser entry point: GPUI draws into a canvas, and the component icons come from the
/// page's own `assets` folder (under the folder the page is served from).
#[cfg(target_family = "wasm")]
mod browser {
    use super::*;
    use gpui_kit::{
        Application, ApplicationHandle,
        platform::web_init,
        web::{CanvasFontFallback, WebBackendPreference, WebPlatform},
    };
    use std::{cell::RefCell, rc::Rc, sync::Arc};
    use wasm_bindgen::prelude::*;

    thread_local! {
        /// Keeps the application alive after `start` returns.
        static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
    }

    #[wasm_bindgen(start)]
    pub fn start() {
        console_error_panic_hook::set_once();
        web_init();
        let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
            false,
            WebBackendPreference::Auto,
            CanvasFontFallback::EmojiAndCjk,
        ));
        let http_client = Arc::new(platform.fetch_http_client());
        let base = page_base();
        let application = Application::with_platform(platform)
            .with_http_client(http_client)
            .with_assets(EditorAssets::new(gpui_kit::assets::Assets::new(base)));
        let handle = application.run_embedded(move |cx| {
            init(cx);
            open_playground(cx);
            cx.activate(true);
        });
        APPLICATION.with(|slot| *slot.borrow_mut() = Some(handle));
    }

    /// The address the page is served from, without a trailing slash, e.g. `https://dinosath.github.io/ows-rs`.
    fn page_base() -> String {
        let location = web_sys::window().map(|window| window.location());
        let origin = location
            .as_ref()
            .and_then(|location| location.origin().ok())
            .unwrap_or_default();
        let path = location
            .and_then(|location| location.pathname().ok())
            .unwrap_or_else(|| "/".to_owned());
        let directory = if path.ends_with('/') {
            path
        } else {
            format!(
                "{}/",
                path.rsplit_once('/').map_or("", |(directory, _)| directory)
            )
        };
        format!("{origin}{}", directory.trim_end_matches('/'))
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_listing_is_a_workflow_and_its_rows_are_names() {
        let source = listing("core.sqlite", &json!({"operation": "listTables"}));
        let workflow: serde_json::Value = serde_json::from_str(&source).unwrap();
        assert_eq!(workflow["do"][0]["list"]["call"], "core.sqlite");
        let rows = json!([{"table_name": "a"}, {"table_name": "b"}]);
        assert_eq!(
            names_of("listTables", Ok(rows)),
            Ok(vec!["a".to_owned(), "b".to_owned()])
        );
        assert!(names_of("listColumns", Err("no".to_owned())).is_err());
    }
}
