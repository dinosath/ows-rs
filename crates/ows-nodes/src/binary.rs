//! Files inside items, and the nodes that make and read them: Convert to File, Extract From
//! File, Compression and Edit Image.

use crate::util::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage, imageops::FilterType};
use serde_json::{Map, Value, json};
use std::io::{Cursor, Read, Write};

/// The most a file may hold, and the most an archive may expand to.
pub(crate) const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

pub(crate) struct Binary {
    pub name: String,
    pub data: Vec<u8>,
}

impl Binary {
    pub(crate) fn to_value(&self) -> Value {
        json!({ "fileName": self.name, "mimeType": mime_type(&self.name), "data": STANDARD.encode(&self.data) })
    }

    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        let data = STANDARD.decode(value["data"].as_str()?).ok()?;
        Some(Self {
            name: value["fileName"].as_str().unwrap_or("file").to_owned(),
            data,
        })
    }
}

/// The file an item holds under `property`.
pub(crate) fn file_in(item: &Value, property: &str, node: &str) -> Result<Binary, String> {
    lookup(item, property)
        .and_then(Binary::from_value)
        .ok_or_else(|| format!("{node} needs a file in the item field `{property}`; a Convert to File or Read File node makes one"))
}

fn mime_type(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("txt") => "text/plain",
        Some("html") => "text/html",
        Some("xml") => "application/xml",
        Some("md") => "text/markdown",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gz") => "application/gzip",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

fn with_file(item: Value, property: &str, file: &Binary) -> Value {
    let mut fields = object(item);
    fields.insert(property.to_owned(), file.to_value());
    Value::Object(fields)
}

pub(crate) fn convert_to_file(with: &Value, input: &Value) -> Result<Value, String> {
    let operation = text_or(with, "operation", "json");
    let property = text_or(with, "property", "file");
    let items = items(input);
    let one = |name: &str, data: Vec<u8>| {
        let file = Binary {
            name: text_or(with, "fileName", name).to_owned(),
            data,
        };
        json!([{ property: file.to_value() }])
    };
    match operation {
        "json" => {
            let data = serde_json::to_vec_pretty(&items).map_err(|error| error.to_string())?;
            Ok(one("data.json", data))
        }
        "csv" => Ok(one("data.csv", to_csv(items)?)),
        "text" | "html" | "binary" => {
            let default_name = match operation {
                "text" => "data.txt",
                "html" => "data.html",
                _ => "data.bin",
            };
            let field = text_or(with, "field", "data");
            items
                .iter()
                .map(|item| {
                    let value = lookup(item, field).ok_or_else(|| {
                        format!("Convert to File: an item has no field `{field}`")
                    })?;
                    let data = if operation == "binary" {
                        STANDARD
                            .decode(display(value))
                            .map_err(|_| format!("Convert to File: `{field}` is not base64"))?
                    } else {
                        display(value).into_bytes()
                    };
                    let file = Binary {
                        name: text_or(with, "fileName", default_name).to_owned(),
                        data,
                    };
                    Ok(json!({ property: file.to_value() }))
                })
                .collect::<Result<Vec<_>, String>>()
                .map(Value::Array)
        }
        other => Err(format!(
            "Convert to File has no operation `{other}`; use json, csv, text, html or binary"
        )),
    }
}

fn to_csv(items: Vec<Value>) -> Result<Vec<u8>, String> {
    let rows: Vec<Map<String, Value>> = items.into_iter().map(object).collect();
    let mut columns: Vec<&String> = Vec::new();
    for key in rows.iter().flat_map(Map::keys) {
        if !columns.contains(&key) {
            columns.push(key);
        }
    }
    let mut writer = csv::Writer::from_writer(Vec::new());
    if !columns.is_empty() {
        writer
            .write_record(&columns)
            .map_err(|error| error.to_string())?;
        for row in &rows {
            writer
                .write_record(
                    columns
                        .iter()
                        .map(|column| row.get(*column).map(display).unwrap_or_default()),
                )
                .map_err(|error| error.to_string())?;
        }
    }
    writer.into_inner().map_err(|error| error.to_string())
}

pub(crate) fn extract_from_file(with: &Value, input: &Value) -> Result<Value, String> {
    let operation = text_or(with, "operation", "json");
    let property = text_or(with, "property", "file");
    let destination = text_or(with, "destination", "data");
    let mut output = Vec::new();
    for item in items_or_empty(input) {
        let file = file_in(&item, property, "Extract From File")?;
        let text = || {
            String::from_utf8(file.data.clone())
                .map_err(|_| format!("Extract From File: `{}` is not text", file.name))
        };
        match operation {
            "json" => {
                let value: Value = serde_json::from_str(&text()?)
                    .map_err(|error| format!("Extract From File: not JSON: {error}"))?;
                output.extend(items(&value));
            }
            "csv" => {
                let content = text()?;
                let mut reader =
                    csv::Reader::from_reader(content.trim_start_matches('\u{feff}').as_bytes());
                let headers = reader.headers().map_err(|error| error.to_string())?.clone();
                for record in reader.records() {
                    let record =
                        record.map_err(|error| format!("Extract From File: not CSV: {error}"))?;
                    let row: Map<String, Value> = headers
                        .iter()
                        .zip(record.iter())
                        .map(|(key, value)| (key.to_owned(), json!(value)))
                        .collect();
                    output.push(Value::Object(row));
                }
            }
            "text" => output.push(json!({ destination: text()? })),
            "base64" => output.push(json!({ destination: STANDARD.encode(&file.data) })),
            other => {
                return Err(format!(
                    "Extract From File has no operation `{other}`; use json, csv, text or base64"
                ));
            }
        }
    }
    Ok(Value::Array(output))
}

fn read_capped(reader: impl Read, total: &mut u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    reader
        .take(MAX_FILE_BYTES.saturating_sub(*total) + 1)
        .read_to_end(&mut data)
        .map_err(|error| format!("Compression: {error}"))?;
    *total += data.len() as u64;
    if *total > MAX_FILE_BYTES {
        return Err("Compression: the content expands past 50 MB".to_owned());
    }
    Ok(data)
}

pub(crate) fn compression(with: &Value, input: &Value) -> Result<Value, String> {
    let operation = text_or(with, "operation", "compress");
    let property = text_or(with, "property", "file");
    let format = text_or(with, "format", "zip");
    let items = items_or_empty(input);
    let failed = |error: &dyn std::fmt::Display| format!("Compression: {error}");
    match (operation, format) {
        ("compress", "gzip") => items
            .into_iter()
            .map(|item| {
                let file = file_in(&item, property, "Compression")?;
                let mut encoder =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                encoder
                    .write_all(&file.data)
                    .map_err(|error| failed(&error))?;
                let data = encoder.finish().map_err(|error| failed(&error))?;
                Ok(with_file(
                    item,
                    property,
                    &Binary {
                        name: format!("{}.gz", file.name),
                        data,
                    },
                ))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array),
        ("compress", "zip") => {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let mut names = std::collections::HashSet::new();
            for item in &items {
                let file = file_in(item, property, "Compression")?;
                let mut name = file.name.clone();
                let mut copy = 1;
                while !names.insert(name.clone()) {
                    copy += 1;
                    name = format!("{copy}-{}", file.name);
                }
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .map_err(|error| failed(&error))?;
                writer
                    .write_all(&file.data)
                    .map_err(|error| failed(&error))?;
            }
            let data = writer
                .finish()
                .map_err(|error| failed(&error))?
                .into_inner();
            let file = Binary {
                name: text_or(with, "outputName", "archive.zip").to_owned(),
                data,
            };
            Ok(json!([{ property: file.to_value() }]))
        }
        ("decompress", _) => {
            let mut output = Vec::new();
            let mut total = 0;
            for item in items {
                let file = file_in(&item, property, "Compression")?;
                if file.data.starts_with(b"PK") {
                    let mut archive = zip::ZipArchive::new(Cursor::new(&file.data))
                        .map_err(|error| failed(&error))?;
                    for index in 0..archive.len() {
                        let entry = archive.by_index(index).map_err(|error| failed(&error))?;
                        if entry.is_dir() {
                            continue;
                        }
                        let name = entry.name().map_err(|error| failed(&error))?.into_owned();
                        let data = read_capped(entry, &mut total)?;
                        output.push(json!({ property: Binary { name, data }.to_value() }));
                    }
                } else if file.data.starts_with(&[0x1f, 0x8b]) {
                    let data = read_capped(
                        flate2::read::GzDecoder::new(file.data.as_slice()),
                        &mut total,
                    )?;
                    let name = file.name.strip_suffix(".gz").unwrap_or("file").to_owned();
                    output.push(with_file(item, property, &Binary { name, data }));
                } else {
                    return Err(format!(
                        "Compression: `{}` is neither a zip nor a gzip file",
                        file.name
                    ));
                }
            }
            Ok(Value::Array(output))
        }
        ("compress", other) => Err(format!(
            "Compression has no format `{other}`; use zip or gzip"
        )),
        (other, _) => Err(format!(
            "Compression has no operation `{other}`; use compress or decompress"
        )),
    }
}

/// The largest side an image may have.
const MAX_SIDE: i64 = 10_000;

fn side(with: &Value, key: &str, default: i64) -> Result<u32, String> {
    let value = number(with, key, default)?;
    if !(1..=MAX_SIDE).contains(&value) {
        return Err(format!(
            "Edit Image: `{key}` must be between 1 and {MAX_SIDE}"
        ));
    }
    Ok(value as u32)
}

fn color(text: &str) -> Result<Rgba<u8>, String> {
    let digits = text.trim_start_matches('#');
    let channel = |at: usize| {
        digits
            .get(at..at + 2)
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
    };
    let alpha = if digits.len() == 8 {
        channel(6)
    } else {
        Some(255)
    };
    match (channel(0), channel(2), channel(4), alpha) {
        (Some(r), Some(g), Some(b), Some(a)) if digits.len() == 6 || digits.len() == 8 => {
            Ok(Rgba([r, g, b, a]))
        }
        _ => Err(format!("Edit Image: `{text}` is not a colour like #ff8800")),
    }
}

fn encode(image: &DynamicImage, format: ImageFormat, name: &str) -> Result<Binary, String> {
    let mut data = Cursor::new(Vec::new());
    // JPEG has no transparency.
    let image = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        image.clone()
    };
    image
        .write_to(&mut data, format)
        .map_err(|error| format!("Edit Image: {error}"))?;
    let extension = if format == ImageFormat::Jpeg {
        "jpg"
    } else {
        "png"
    };
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    Ok(Binary {
        name: format!("{stem}.{extension}"),
        data: data.into_inner(),
    })
}

pub(crate) fn edit_image(with: &Value, input: &Value) -> Result<Value, String> {
    let operation = text_or(with, "operation", "create");
    let property = text_or(with, "property", "file");
    let items = items_or_empty(input);
    if operation == "create" {
        let pixel = color(text_or(with, "color", "#ffffff"))?;
        let image =
            RgbaImage::from_pixel(side(with, "width", 100)?, side(with, "height", 100)?, pixel);
        let file = encode(&image.into(), ImageFormat::Png, "image")?;
        return items
            .into_iter()
            .map(|item| Ok(with_file(item, property, &file)))
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array);
    }
    items
        .into_iter()
        .map(|item| {
            let file = file_in(&item, property, "Edit Image")?;
            let format = image::guess_format(&file.data)
                .map_err(|_| "Edit Image: only PNG and JPEG images are supported".to_owned())?;
            let image = image::load_from_memory(&file.data)
                .map_err(|error| format!("Edit Image: {error}"))?;
            let (width, height) = (image.width(), image.height());
            let edited = match operation {
                "information" => {
                    let mut fields = object(item);
                    fields.insert("width".to_owned(), json!(width));
                    fields.insert("height".to_owned(), json!(height));
                    fields.insert(
                        "format".to_owned(),
                        json!(format!("{format:?}").to_lowercase()),
                    );
                    return Ok(Value::Object(fields));
                }
                "resize" => {
                    let target = (
                        side(with, "width", i64::from(width))?,
                        side(with, "height", i64::from(height))?,
                    );
                    if with["keepAspectRatio"].as_bool() == Some(true) {
                        image.resize(target.0, target.1, FilterType::Lanczos3)
                    } else {
                        image.resize_exact(target.0, target.1, FilterType::Lanczos3)
                    }
                }
                "crop" => {
                    let x = u32::try_from(number(with, "x", 0)?)
                        .map_err(|_| "Edit Image: `x` cannot be negative".to_owned())?;
                    let y = u32::try_from(number(with, "y", 0)?)
                        .map_err(|_| "Edit Image: `y` cannot be negative".to_owned())?;
                    if x >= width || y >= height {
                        return Err(format!(
                            "Edit Image: the crop starts outside the {width}x{height} image"
                        ));
                    }
                    image.crop_imm(
                        x,
                        y,
                        side(with, "width", i64::from(width - x))?,
                        side(with, "height", i64::from(height - y))?,
                    )
                }
                "rotate" => match number(with, "degrees", 90)?.rem_euclid(360) {
                    0 => image,
                    90 => image.rotate90(),
                    180 => image.rotate180(),
                    270 => image.rotate270(),
                    _ => return Err("Edit Image rotates in steps of 90 degrees".to_owned()),
                },
                "flip" => {
                    if text(with, "direction") == "vertical" {
                        image.flipv()
                    } else {
                        image.fliph()
                    }
                }
                "grayscale" => image.grayscale(),
                "blur" => image.blur(number(with, "sigma", 2)?.clamp(1, 50) as f32),
                "convert" => image,
                other => return Err(format!("Edit Image has no operation `{other}`")),
            };
            let format = match text(with, "format") {
                "png" => ImageFormat::Png,
                "jpg" | "jpeg" => ImageFormat::Jpeg,
                "" => format,
                other => {
                    return Err(format!(
                        "Edit Image cannot write `{other}`; use png or jpeg"
                    ));
                }
            };
            Ok(with_file(
                item,
                property,
                &encode(&edited, format, &file.name)?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()
        .map(Value::Array)
}
