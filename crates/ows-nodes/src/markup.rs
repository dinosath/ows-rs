//! The HTML, XML, Markdown and RSS nodes.

use crate::Host;
use crate::util::*;
use quick_xml::events::Event;
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::{Map, Value, json};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn each_item(
    input: &Value,
    mut change: impl FnMut(Value) -> Result<Value, String>,
) -> Result<Value, String> {
    items_or_empty(input)
        .into_iter()
        .map(&mut change)
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

pub(crate) fn html(with: &Value, input: &Value) -> Result<Value, String> {
    match text_or(with, "operation", "generate") {
        "generate" => {
            let template = required(with, "template", "HTML")?;
            each_item(input, |item| {
                Ok(json!({ "html": render(template, &item)? }))
            })
        }
        "table" => Ok(json!([{ "table": table(&items(input)) }])),
        "extract" => {
            let selectors = with["selectors"]
                .as_array()
                .filter(|list| !list.is_empty())
                .ok_or("HTML needs at least one entry in `selectors`")?;
            each_item(input, |item| {
                let document = Html::parse_document(&source(with, "html", &item, "html", "HTML")?);
                let mut extracted = Map::new();
                for entry in selectors {
                    let key = required(entry, "key", "HTML")?;
                    let css = required(entry, "selector", "HTML")?;
                    let selector = Selector::parse(css)
                        .map_err(|error| format!("HTML: `{css}` is not a CSS selector: {error}"))?;
                    let attribute = text(entry, "attribute");
                    let mut found =
                        document
                            .select(&selector)
                            .filter_map(|element| match attribute {
                                "" => Some(element.text().collect::<String>().trim().to_owned()),
                                "html" => Some(element.inner_html()),
                                name => element.value().attr(name).map(str::to_owned),
                            });
                    let value = if entry["all"].as_bool() == Some(true) {
                        json!(found.collect::<Vec<_>>())
                    } else {
                        found.next().map_or(Value::Null, Value::String)
                    };
                    extracted.insert(key.to_owned(), value);
                }
                Ok(Value::Object(extracted))
            })
        }
        other => Err(format!(
            "HTML has no operation `{other}`; use generate, extract or table"
        )),
    }
}

/// Replaces `{{ field }}` with the item's value, escaped for HTML.
fn render(template: &str, item: &Value) -> Result<String, String> {
    let mut output = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let end = rest[start..]
            .find("}}")
            .ok_or("HTML: a `{{` in the template is not closed")?;
        let path = rest[start + 2..start + end]
            .trim()
            .trim_start_matches("$json.")
            .trim_start_matches('.');
        output.push_str(&rest[..start]);
        output.push_str(&escape(
            &lookup(item, path).map(display).unwrap_or_default(),
        ));
        rest = &rest[start + end + 2..];
    }
    output.push_str(rest);
    Ok(output)
}

fn table(rows: &[Value]) -> String {
    let rows: Vec<Map<String, Value>> = rows.iter().cloned().map(object).collect();
    let mut columns: Vec<&String> = Vec::new();
    for key in rows.iter().flat_map(Map::keys) {
        if !columns.contains(&key) {
            columns.push(key);
        }
    }
    let mut html = String::from("<table><thead><tr>");
    for column in &columns {
        html.push_str(&format!("<th>{}</th>", escape(column)));
    }
    html.push_str("</tr></thead><tbody>");
    for row in &rows {
        html.push_str("<tr>");
        for column in &columns {
            html.push_str(&format!(
                "<td>{}</td>",
                escape(&row.get(*column).map(display).unwrap_or_default())
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    html
}

pub(crate) fn xml(with: &Value, input: &Value) -> Result<Value, String> {
    match text_or(with, "operation", "jsonToXml") {
        "jsonToXml" => {
            let root = text_or(with, "root", "root");
            each_item(input, |item| {
                let mut xml = String::new();
                write_element(&mut xml, root, &item, 0)?;
                Ok(json!({ "data": xml }))
            })
        }
        "xmlToJson" => each_item(input, |item| {
            xml_to_json(&source(with, "xml", &item, "data", "XML")?)
        }),
        other => Err(format!(
            "XML has no operation `{other}`; use jsonToXml or xmlToJson"
        )),
    }
}

/// Writes a value as an element: `$` holds attributes, `_` text, and a list repeats the element.
fn write_element(xml: &mut String, name: &str, value: &Value, depth: usize) -> Result<(), String> {
    let valid = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-.:".contains(c));
    if !valid {
        return Err(format!("XML: `{name}` is not a valid element name"));
    }
    if depth > 100 {
        return Err("XML: the data is nested too deeply".to_owned());
    }
    if let Value::Array(values) = value {
        // A list at the top needs one element around it, so the document has a single root.
        if depth == 0 {
            xml.push_str(&format!("<{name}>"));
            for value in values {
                write_element(xml, "item", value, depth + 1)?;
            }
            xml.push_str(&format!("</{name}>"));
        } else {
            for value in values {
                write_element(xml, name, value, depth)?;
            }
        }
        return Ok(());
    }
    xml.push_str(&format!("<{name}"));
    if let Some(attributes) = value.get("$").and_then(Value::as_object) {
        for (key, value) in attributes {
            if !key
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.:".contains(c))
            {
                return Err(format!("XML: `{key}` is not a valid attribute name"));
            }
            xml.push_str(&format!(" {key}=\"{}\"", escape(&display(value))));
        }
    }
    let mut body = String::new();
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                match key.as_str() {
                    "$" => {}
                    "_" => body.push_str(&escape(&display(value))),
                    _ => write_element(&mut body, key, value, depth + 1)?,
                }
            }
        }
        other => body.push_str(&escape(&display(other))),
    }
    if body.is_empty() {
        xml.push_str("/>");
    } else {
        xml.push_str(&format!(">{body}</{name}>"));
    }
    Ok(())
}

/// Reads XML the way n8n's XML node does: text-only elements become strings, attributes go
/// under `$`, and elements that repeat become lists.
pub(crate) fn xml_to_json(xml: &str) -> Result<Value, String> {
    struct Element {
        name: String,
        attributes: Map<String, Value>,
        children: Map<String, Value>,
        text: String,
    }
    fn add(parent: &mut Map<String, Value>, name: String, value: Value) {
        match parent.get_mut(&name) {
            Some(Value::Array(list)) => list.push(value),
            Some(existing) => *existing = Value::Array(vec![existing.take(), value]),
            None => {
                parent.insert(name, value);
            }
        }
    }
    let invalid = |error: &dyn std::fmt::Display| format!("XML: {error}");
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut stack = vec![Element {
        name: String::new(),
        attributes: Map::new(),
        children: Map::new(),
        text: String::new(),
    }];
    let open = |start: &quick_xml::events::BytesStart<'_>| -> Result<Element, String> {
        let mut attributes = Map::new();
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|error| invalid(&error))?;
            let value = String::from_utf8_lossy(&attribute.value).into_owned();
            let value = quick_xml::escape::unescape(&value)
                .map_err(|error| invalid(&error))?
                .into_owned();
            attributes.insert(
                String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
                Value::String(value),
            );
        }
        Ok(Element {
            name: String::from_utf8_lossy(start.name().as_ref()).into_owned(),
            attributes,
            children: Map::new(),
            text: String::new(),
        })
    };
    let close = |element: Element, stack: &mut Vec<Element>| {
        let text = element.text.trim().to_owned();
        let value = if element.attributes.is_empty() && element.children.is_empty() {
            Value::String(text)
        } else {
            let mut fields = element.children;
            if !element.attributes.is_empty() {
                fields.insert("$".to_owned(), Value::Object(element.attributes));
            }
            if !text.is_empty() {
                fields.insert("_".to_owned(), Value::String(text));
            }
            Value::Object(fields)
        };
        if let Some(parent) = stack.last_mut() {
            add(&mut parent.children, element.name, value);
        }
    };
    loop {
        match reader.read_event().map_err(|error| invalid(&error))? {
            Event::Start(start) => {
                if stack.len() > 100 {
                    return Err("XML: the document is nested too deeply".to_owned());
                }
                stack.push(open(&start)?);
            }
            Event::Empty(start) => close(open(&start)?, &mut stack),
            Event::End(_) => {
                let element = stack
                    .pop()
                    .filter(|_| !stack.is_empty())
                    .ok_or("XML: unexpected closing tag")?;
                close(element, &mut stack);
            }
            Event::Text(text) => {
                let text = String::from_utf8_lossy(&text).into_owned();
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(&text);
                }
            }
            Event::CData(data) => {
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(&String::from_utf8_lossy(&data));
                }
            }
            // Entities such as `&amp;` arrive on their own.
            Event::GeneralRef(reference) => {
                let name = String::from_utf8_lossy(&reference).into_owned();
                let resolved = quick_xml::escape::unescape(&format!("&{name};"))
                    .map_err(|error| invalid(&error))?
                    .into_owned();
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(&resolved);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let document = stack
        .pop()
        .filter(|_| stack.is_empty())
        .ok_or("XML: a tag is not closed")?;
    if document.children.is_empty() {
        return Err("XML: no element found".to_owned());
    }
    Ok(Value::Object(document.children))
}

pub(crate) fn markdown(with: &Value, input: &Value) -> Result<Value, String> {
    let destination = text_or(with, "destination", "data");
    match text_or(with, "operation", "markdownToHtml") {
        "markdownToHtml" => each_item(input, |item| {
            let source = source(with, "markdown", &item, "markdown", "Markdown")?;
            let mut html = String::new();
            pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new(&source));
            Ok(json!({ destination: html.trim_end() }))
        }),
        "htmlToMarkdown" => each_item(input, |item| {
            let document = Html::parse_fragment(&source(with, "html", &item, "html", "Markdown")?);
            let mut markdown = String::new();
            to_markdown(document.root_element(), &mut markdown, 0);
            while markdown.contains("\n\n\n") {
                markdown = markdown.replace("\n\n\n", "\n\n");
            }
            Ok(json!({ destination: markdown.trim() }))
        }),
        other => Err(format!(
            "Markdown has no operation `{other}`; use markdownToHtml or htmlToMarkdown"
        )),
    }
}

fn to_markdown(element: ElementRef<'_>, out: &mut String, depth: usize) {
    if depth > 100 {
        return;
    }
    for child in element.children() {
        match child.value() {
            Node::Text(text) => {
                let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if collapsed.is_empty() {
                    continue;
                }
                if text.starts_with(char::is_whitespace)
                    && !out.is_empty()
                    && !out.ends_with(['\n', ' '])
                {
                    out.push(' ');
                }
                out.push_str(&collapsed);
                if text.ends_with(char::is_whitespace) {
                    out.push(' ');
                }
            }
            Node::Element(tag) => {
                let Some(child) = ElementRef::wrap(child) else {
                    continue;
                };
                let inner = || {
                    let mut inner = String::new();
                    to_markdown(child, &mut inner, depth + 1);
                    inner.trim().to_owned()
                };
                match tag.name() {
                    name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                        let level = name[1..].parse().unwrap_or(1);
                        out.push_str(&format!("\n\n{} {}\n\n", "#".repeat(level), inner()));
                    }
                    "p" | "div" | "section" | "article" => {
                        out.push_str(&format!("\n\n{}\n\n", inner()))
                    }
                    "br" => out.push_str("  \n"),
                    "hr" => out.push_str("\n\n---\n\n"),
                    "strong" | "b" => out.push_str(&format!("**{}**", inner())),
                    "em" | "i" => out.push_str(&format!("*{}*", inner())),
                    "code" => out.push_str(&format!("`{}`", inner())),
                    "pre" => out.push_str(&format!(
                        "\n\n```\n{}\n```\n\n",
                        child.text().collect::<String>().trim_end()
                    )),
                    "a" => match tag.attr("href") {
                        Some(href) => out.push_str(&format!("[{}]({href})", inner())),
                        None => out.push_str(&inner()),
                    },
                    "img" => out.push_str(&format!(
                        "![{}]({})",
                        tag.attr("alt").unwrap_or_default(),
                        tag.attr("src").unwrap_or_default()
                    )),
                    "blockquote" => {
                        let quoted = inner()
                            .lines()
                            .map(|line| format!("> {line}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        out.push_str(&format!("\n\n{quoted}\n\n"));
                    }
                    list @ ("ul" | "ol") => {
                        out.push_str("\n\n");
                        for (index, item) in child
                            .children()
                            .filter_map(ElementRef::wrap)
                            .filter(|e| e.value().name() == "li")
                            .enumerate()
                        {
                            let mut text = String::new();
                            to_markdown(item, &mut text, depth + 1);
                            let marker = if list == "ol" {
                                format!("{}.", index + 1)
                            } else {
                                "-".to_owned()
                            };
                            out.push_str(&format!(
                                "{marker} {}\n",
                                text.trim().replace('\n', "\n  ")
                            ));
                        }
                        out.push('\n');
                    }
                    "script" | "style" | "head" => {}
                    _ => to_markdown(child, out, depth + 1),
                }
            }
            _ => {}
        }
    }
}

/// Reads an RSS 2.0 or Atom feed into one item per entry.
pub(crate) async fn rss(with: &Value, host: &dyn Host) -> Result<Value, String> {
    let url = required(with, "url", "RSS Read")?.to_owned();
    let feed = xml_to_json(&host.http_get(url).await?)?;
    let entries = feed["rss"]["channel"]
        .get("item")
        .or_else(|| feed["rdf:RDF"].get("item"))
        .or_else(|| feed["feed"].get("entry"));
    if entries.is_none()
        && feed["rss"].is_null()
        && feed["feed"].is_null()
        && feed["rdf:RDF"].is_null()
    {
        return Err("RSS Read: the address did not return an RSS or Atom feed".to_owned());
    }
    let text_of = |value: &Value| value.get("_").unwrap_or(value).clone();
    let items = entries.map(items).unwrap_or_default();
    Ok(Value::Array(
        items
            .into_iter()
            .map(|entry| {
                let mut item = Map::new();
                let fields: [(&str, &[&str]); 6] = [
                    ("title", &["title"]),
                    ("link", &["link"]),
                    ("pubDate", &["pubDate", "published", "updated", "dc:date"]),
                    (
                        "content",
                        &["content:encoded", "description", "content", "summary"],
                    ),
                    ("guid", &["guid", "id"]),
                    ("creator", &["dc:creator", "author"]),
                ];
                for (name, sources) in fields {
                    let Some(value) = sources.iter().find_map(|source| entry.get(*source)) else {
                        continue;
                    };
                    // An Atom link is an attribute, and there may be several.
                    let value = match (name, value) {
                        ("link", Value::Array(links)) => links
                            .first()
                            .map_or(Value::Null, |link| link["$"]["href"].clone()),
                        ("link", link) if link.get("$").is_some() => link["$"]["href"].clone(),
                        ("creator", author) if author.get("name").is_some() => {
                            author["name"].clone()
                        }
                        (_, value) => text_of(value),
                    };
                    item.insert(name.to_owned(), value);
                }
                Value::Object(item)
            })
            .collect(),
    ))
}
