//! Picking the name of a schema, table or column from what the database holds. The host does
//! the asking: the editor never connects anywhere itself.

use crate::theme::*;
use crate::{EditorEvent, FieldKind, FormTarget, WorkflowEditor};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, Textarea},
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, SharedString, Window, div};
use serde_json::{Value, json};

/// What became of one question to the database.
pub(crate) enum Names {
    Asking,
    Found(Vec<String>),
    Failed(String),
}

/// The names asked for, by node and operation.
pub(crate) type Lookups = std::collections::HashMap<(String, String), Names>;

impl WorkflowEditor {
    /// Says that this host answers [`EditorEvent::ListDatabase`], which shows the buttons that
    /// load the names of schemas, tables and columns.
    pub fn enable_database_lookup(&mut self, cx: &mut Context<Self>) {
        self.database_lookup = true;
        cx.notify();
    }

    /// The answer to a [`EditorEvent::ListDatabase`].
    pub fn set_database_names(
        &mut self,
        node: String,
        operation: String,
        names: Result<Vec<String>, String>,
        cx: &mut Context<Self>,
    ) {
        let found = match names {
            Ok(names) => {
                self.announce(format!("{} names loaded", names.len()), cx);
                Names::Found(names)
            }
            Err(error) => {
                self.announce("Loading the names failed", cx);
                Names::Failed(error)
            }
        };
        self.lookups.insert((node, operation), found);
        cx.notify();
    }

    /// A field whose value can be typed, or picked once the names have been loaded. With
    /// `several` it holds one name on each line, and picking adds one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lookup_field(
        &mut self,
        target: &FormTarget,
        pointer: &str,
        label: &'static str,
        operation: &'static str,
        kind: FieldKind,
        held: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let several = matches!(kind, FieldKind::Lines);
        let chosen: Vec<String> = match held {
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            Some(Value::String(text)) => vec![text.clone()],
            _ => Vec::new(),
        };
        let field: AnyElement = if several {
            let area = self.form_area(target, pointer, chosen.join("\n"), kind, window, cx);
            div()
                .w_full()
                .child(crate::tab_through(Textarea::new(&area).aria_label(label)))
                .into_any_element()
        } else {
            let text = chosen.first().cloned().unwrap_or_default();
            let input = self.form_input(target, pointer, text, kind, window, cx);
            Input::new(&input).aria_label(label).into_any_element()
        };
        let FormTarget::Task(node) = target else {
            return field;
        };
        if !self.database_lookup {
            return field;
        }
        let key = (node.clone(), operation.to_owned());
        let asking = matches!(self.lookups.get(&key), Some(Names::Asking));
        let asked = node.clone();
        let load = Button::new(SharedString::from(format!("load-{pointer}")))
            .outline()
            .small()
            .label(if asking { "Loading…" } else { "Load names" })
            .disabled(asking)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.ask_database(asked.clone(), operation, cx);
            }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(field)
            .child(div().flex().child(load));
        match self.lookups.get(&key) {
            Some(Names::Failed(error)) => {
                column = column.child(
                    div()
                        .text_xs()
                        .text_color(color(MUTED))
                        .child(error.clone()),
                );
            }
            Some(Names::Found(names)) => {
                let mut choices = div().flex().flex_wrap().gap_1();
                for name in names {
                    let value = if several {
                        let mut list = chosen.clone();
                        if !list.contains(name) {
                            list.push(name.clone());
                        }
                        json!(list)
                    } else {
                        json!(name)
                    };
                    let (target, pointer) = (target.clone(), pointer.to_owned());
                    choices = choices.child(
                        Button::new(SharedString::from(format!("pick-{pointer}-{name}")))
                            .ghost()
                            .small()
                            .label(name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // The field must show what was picked.
                                this.forget_form_inputs();
                                this.apply_form_value(&target, &pointer, value.clone(), window, cx);
                            })),
                    );
                }
                column = column.child(choices);
            }
            _ => {}
        }
        column.into_any_element()
    }

    fn ask_database(&mut self, node: String, operation: &str, cx: &mut Context<Self>) {
        let Some(definition) = self.http_definition(&node) else {
            return;
        };
        let Some(call) = definition["call"].as_str().map(str::to_owned) else {
            return;
        };
        let mut request = definition["with"].clone();
        request["operation"] = json!(operation);
        self.lookups
            .insert((node.clone(), operation.to_owned()), Names::Asking);
        self.announce("Loading names", cx);
        cx.emit(EditorEvent::ListDatabase {
            node,
            operation: operation.to_owned(),
            call,
            request,
        });
        cx.notify();
    }
}
