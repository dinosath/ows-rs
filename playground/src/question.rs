//! The dialog the n8n Form and Chat nodes ask through.

use crate::host::Ask;
use crate::{Playground, dialog_card, error_text, muted};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString, Styled as _,
    Window, div,
};
use ows_core_nodes::{Field, FieldKind, Question};
use serde_json::{Map, Value, json};

/// One field of the question and what has been entered in it.
enum Entry {
    Text(Entity<InputState>),
    Choice(bool),
}

pub(crate) struct QuestionDialog {
    ask: Ask,
    entries: Vec<Entry>,
    error: Option<String>,
}

impl Playground {
    pub(crate) fn open_question(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let entries: Vec<Entry> = ask
            .question
            .fields
            .iter()
            .map(|field| match field.kind {
                FieldKind::Boolean => Entry::Choice(field.default == "true"),
                _ => {
                    let input = cx.new(|cx| InputState::new(window, cx));
                    input.update(cx, |input, cx| {
                        input.set_value(field.default.clone(), window, cx)
                    });
                    Entry::Text(input)
                }
            })
            .collect();
        self.before_dialog(&ask.question.title, window, cx);
        let first_field = entries.iter().find_map(|entry| match entry {
            Entry::Text(input) => Some(input.clone()),
            Entry::Choice(_) => None,
        });
        match first_field {
            Some(input) => input.update(cx, |state, cx| state.focus(window, cx)),
            None => window.focus(&self.dialog_focus, cx),
        }
        // A question still open belongs to an earlier run; dropping it cancels that run.
        self.question = Some(QuestionDialog {
            ask,
            entries,
            error: None,
        });
        cx.notify();
    }

    fn answer_question(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.question.as_ref() else {
            return;
        };
        let answers = answers(&dialog.ask.question, &dialog.entries, cx);
        match answers {
            Ok(answers) => {
                if let Some(dialog) = self.question.take() {
                    let _ = dialog.ask.reply.send(Ok(answers));
                }
            }
            Err(error) => {
                if let Some(dialog) = self.question.as_mut() {
                    dialog.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn render_question(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let dialog = self.question.as_ref()?;
        let question = &dialog.ask.question;
        let mut body = div().flex().flex_col().gap_3();
        if !question.description.is_empty() {
            body = body.child(muted(&question.description));
        }
        for (index, (field, entry)) in question.fields.iter().zip(&dialog.entries).enumerate() {
            let label = if field.required {
                format!("{} *", field.label)
            } else {
                field.label.clone()
            };
            let spoken = if field.required {
                format!("{}, required", field.label)
            } else {
                field.label.clone()
            };
            let control = match entry {
                Entry::Text(input) => {
                    div().child(Input::new(input).aria_label(SharedString::from(spoken)))
                }
                Entry::Choice(checked) => div().child(
                    Button::new(("question-choice", index))
                        .outline()
                        .label(if *checked { "Yes" } else { "No" })
                        .accessibility_label(format!(
                            "{}: {}",
                            field.label,
                            if *checked { "yes" } else { "no" }
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Entry::Choice(checked)) = this
                                .question
                                .as_mut()
                                .and_then(|dialog| dialog.entries.get_mut(index))
                            {
                                *checked = !*checked;
                                cx.notify();
                            }
                        })),
                ),
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(muted(&label))
                    .child(control),
            );
        }
        if let Some(error) = dialog.error.as_deref() {
            body = body.child(error_text(error));
        }
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("answer-question")
                        .primary()
                        .label("Submit")
                        .on_click(cx.listener(|this, _, _, cx| this.answer_question(cx))),
                )
                .child(
                    Button::new("cancel-question")
                        .outline()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.question = None;
                            cx.notify();
                        })),
                ),
        );
        Some(dialog_card(&question.title, body, &self.dialog_focus))
    }
}

/// The entered values, typed as their fields ask.
fn answers(
    question: &Question,
    entries: &[Entry],
    cx: &Context<Playground>,
) -> Result<Map<String, Value>, String> {
    question
        .fields
        .iter()
        .zip(entries)
        .map(|(field, entry)| {
            let value = match entry {
                Entry::Choice(checked) => json!(checked),
                Entry::Text(input) => typed(field, input.read(cx).value().trim())?,
            };
            Ok((field.name.clone(), value))
        })
        .collect()
}

fn typed(field: &Field, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return if field.required {
            Err(format!("{} is required", field.label))
        } else {
            Ok(Value::Null)
        };
    }
    match field.kind {
        FieldKind::Number => text
            .parse::<i64>()
            .map(|number| json!(number))
            .or_else(|_| text.parse::<f64>().map(|number| json!(number)))
            .map_err(|_| format!("{} must be a number", field.label)),
        _ => Ok(Value::String(text.to_owned())),
    }
}
