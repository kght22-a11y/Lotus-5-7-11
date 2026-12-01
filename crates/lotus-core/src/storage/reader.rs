//! Deserialization of Lotus 5-7-11 workbooks from the uncompressed hybrid format.

#[cfg(not(feature = "std"))]
use alloc::{boxed::Box, string::String, string::ToString, vec::Vec};

use crate::model::{
    cell::{Cell, CellValue},
    coord::Coord,
    sheet::Sheet,
    workbook::{CursorTarget, LockedInSnapshot, Workbook, WorkbookCheckpoint},
};
use crate::zlayer::{LayerAddress, LayerStatus, TurnOwner, ZLayer};
use crate::zlayer::manifest::ManifestEntry;

#[derive(Clone, Copy)]
enum LayerDestination {
    Accepted,
    Pending,
    Notes,
    External,
}

struct OpenLayer {
    sheet_id: String,
    z: u32,
    address: Option<LayerAddress>,
    order: Option<u64>,
    changes: Vec<(Coord, Option<Cell>)>,
    destination: LayerDestination,
}

#[derive(Debug)]
pub enum ParseError {
    UnexpectedEof,
    InvalidTag(usize),
    MalformedAttribute(usize),
    MissingAttribute(&'static str),
    InvalidHistory(String),
    InvalidCheckpoint(String),
    InvalidSettings(String),
    InvalidCoordinate(String),
    InvalidNumber(String),
    InvalidFormulaCache(String),
    BlobOverflow { expected: usize, available: usize },
}

/// Process pending z-layers and update workbook manifest and merkle chain during load/reload.
pub fn process_pending_zlayers(workbook: &mut Workbook) {
    workbook.ensure_history_provenance();
}

pub fn deserialize_workbook(input: &[u8]) -> Result<Workbook, ParseError> {
    let mut scanner = Scanner::new(input);
    let mut workbook = Workbook::new("wb", "Lotus Workbook");
    let mut current_sheet: Option<Sheet> = None;
    let mut current_checkpoint: Option<WorkbookCheckpoint> = None;
    let mut current_layer: Option<OpenLayer> = None;
    let mut open_history_containers = 0usize;
    let mut layer_destination = LayerDestination::Accepted;
    let mut workbook_closed = false;

    while !scanner.is_eof() {
        scanner.skip_whitespace_and_comments();
        if scanner.is_eof() {
            break;
        }

        if scanner.peek() == Some(b'<') {
            let tag = scanner.parse_tag_header()?;

            match tag.name {
                "workbook" => {
                    if !tag.is_closing {
                        if let Some(id) = tag.get_attr_unescaped("id") {
                            workbook.id = id;
                        }
                        if let Some(title) = tag.get_attr_unescaped("title") {
                            workbook.title = title;
                        }
                        if let Some(calc) = tag.get_attr("calculation") {
                            workbook.calc_mode = calc.to_string();
                        }
                    } else {
                        workbook_closed = true;
                    }
                }
                "settings" => {
                    if !tag.is_closing {
                        workbook.settings.turn_owner = match tag.get_attr("turnOwner") {
                            Some("human") | None => TurnOwner::Human,
                            Some("assistant") => TurnOwner::Assistant,
                            Some(value) => return Err(ParseError::InvalidSettings(
                                format!("Unknown turn owner '{}'", value),
                            )),
                        };
                        if let Some(value) = tag.get_attr("turnId") {
                            workbook.settings.turn_id = value.parse().map_err(|_| {
                                ParseError::InvalidSettings("Invalid turn identifier".into())
                            })?;
                        }
                    }
                }
                "acceptAlways" => {
                    if !tag.is_closing {
                        let sheet_id = tag.get_attr_unescaped("sheet")
                            .ok_or(ParseError::MissingAttribute("sheet"))?;
                        if workbook.get_sheet(&sheet_id).is_none() {
                            return Err(ParseError::InvalidSettings(format!(
                                "Accept-always refers to unknown sheet '{}'",
                                sheet_id
                            )));
                        }
                        if !workbook.settings.accept_always_sheets.contains(&sheet_id) {
                            workbook.settings.accept_always_sheets.push(sheet_id);
                        }
                    }
                }
                "toc" => {
                    // Skip over TOC contents during read, as TOC is calculated dynamically on demand
                    if !tag.is_self_closing && !tag.is_closing {
                        scanner.skip_until_closing_tag("toc")?;
                    }
                }
                "sheet" => {
                    if tag.is_closing {
                        if let Some(sheet) = current_sheet.take() {
                            if let Some(checkpoint) = current_checkpoint.as_mut() {
                                checkpoint.sheets.push(sheet);
                            } else {
                                workbook.sheets.push(sheet);
                            }
                        }
                    } else {
                        let id = tag.get_attr_unescaped("id").unwrap_or_else(|| "sheet".to_string());
                        let name = tag.get_attr_unescaped("name").unwrap_or_else(|| "Sheet".to_string());
                        let mut sheet = Sheet::new(id, name);
                        sheet.default_col_width = tag.get_attr("defColW").and_then(|s| s.parse().ok()).unwrap_or(100.0);
                        sheet.default_row_height = tag.get_attr("defRowH").and_then(|s| s.parse().ok()).unwrap_or(24.0);
                        current_sheet = Some(sheet);
                    }
                }
                "checkpoint" => {
                    if tag.is_closing {
                        if current_sheet.is_some() {
                            return Err(ParseError::InvalidCheckpoint(
                                "Checkpoint closed before its sheet".into(),
                            ));
                        }
                        let checkpoint = current_checkpoint.take().ok_or_else(|| {
                            ParseError::InvalidCheckpoint(
                                "Closing checkpoint without an open checkpoint".into(),
                            )
                        })?;
                        workbook.checkpoints.push(checkpoint);
                    } else {
                        if current_checkpoint.is_some() || current_sheet.is_some() {
                            return Err(ParseError::InvalidCheckpoint(
                                "Nested checkpoints are not allowed".into(),
                            ));
                        }
                        let active_z = tag
                            .get_attr("z")
                            .ok_or(ParseError::MissingAttribute("z"))?
                            .parse::<u32>()
                            .map_err(|_| {
                                ParseError::InvalidCheckpoint(
                                    "Invalid checkpoint Z position".into(),
                                )
                            })?;
                        let checkpoint = WorkbookCheckpoint {
                            active_z,
                            sheets: Vec::new(),
                        };
                        if tag.is_self_closing {
                            workbook.checkpoints.push(checkpoint);
                        } else {
                            current_checkpoint = Some(checkpoint);
                        }
                    }
                }
                "documents" => {
                    // Container tag, scanner will process child document tags
                }
                "checkpoints" => {
                    // Container tag, scanner will process individual checkpoint snapshots
                }
                "lockedLayer" => {
                    if !tag.is_closing {
                        let sheet_id = tag
                            .get_attr_unescaped("sheet")
                            .ok_or(ParseError::MissingAttribute("sheet"))?;
                        let turn = tag
                            .get_attr("turn")
                            .ok_or(ParseError::MissingAttribute("turn"))?
                            .parse::<u32>()
                            .map_err(|_| ParseError::InvalidHistory("Invalid locked layer turn".into()))?;
                        let index = tag
                            .get_attr("index")
                            .ok_or(ParseError::MissingAttribute("index"))?
                            .parse::<u32>()
                            .map_err(|_| ParseError::InvalidHistory("Invalid locked layer index".into()))?;
                        let timestamp = tag
                            .get_attr("order")
                            .ok_or(ParseError::MissingAttribute("order"))?
                            .parse::<u64>()
                            .map_err(|_| ParseError::InvalidHistory("Invalid locked layer order".into()))?;
                        workbook.manifest.layers.push(ManifestEntry {
                            address: LayerAddress::new(turn, index),
                            sheet_id,
                            status: LayerStatus::LockedIn,
                            timestamp,
                        });
                    }
                }
                "lockedInSnapshot" => {
                    if !tag.is_closing {
                        let locked_at_z = tag
                            .get_attr("z")
                            .ok_or(ParseError::MissingAttribute("z"))?
                            .parse::<u32>()
                            .map_err(|_| ParseError::InvalidHistory("Invalid lock-in Z position".into()))?;
                        let len = tag
                            .get_attr("bytes")
                            .ok_or(ParseError::MissingAttribute("bytes"))?
                            .parse::<usize>()
                            .map_err(|_| ParseError::InvalidHistory("Invalid lock-in snapshot size".into()))?;
                        let bytes = scanner.consume_exact_bytes(len)?;
                        scanner.expect_closing_tag("lockedInSnapshot")?;
                        let archived = deserialize_workbook(bytes).map_err(|error| {
                            ParseError::InvalidHistory(format!(
                                "Invalid locked-in snapshot: {:?}",
                                error
                            ))
                        })?;
                        workbook.locked_in_snapshots.push(LockedInSnapshot {
                            locked_at_z,
                            workbook: Box::new(archived),
                        });
                    }
                }
                "lockedLayers" | "lockedInSnapshots" => {
                    // Container tags; children are parsed individually.
                }
                "history" => {
                    if tag.is_closing {
                        open_history_containers = open_history_containers.checked_sub(1)
                            .ok_or_else(|| ParseError::InvalidHistory("Closing history without an open history block".into()))?;
                        layer_destination = LayerDestination::Accepted;
                    } else if !tag.is_self_closing {
                        open_history_containers += 1;
                        layer_destination = if workbook_closed {
                            LayerDestination::External
                        } else {
                            LayerDestination::Accepted
                        };
                    }
                }
                "pending" => {
                    if tag.is_closing {
                        layer_destination = LayerDestination::Accepted;
                    } else {
                        layer_destination = LayerDestination::Pending;
                    }
                }
                "notes" => {
                    if tag.is_closing {
                        layer_destination = LayerDestination::Accepted;
                    } else {
                        layer_destination = LayerDestination::Notes;
                    }
                }
                "layer" => {
                    if tag.is_closing {
                        let open_layer = current_layer.take().ok_or_else(|| {
                            ParseError::InvalidHistory("Closing layer without an open layer".into())
                        })?;
                        finish_layer(&mut workbook, open_layer)?;
                    } else {
                        if current_layer.is_some() {
                            return Err(ParseError::InvalidHistory("Nested history layers are not allowed".into()));
                        }
                        let sheet_id = tag.get_attr_unescaped("sheet")
                            .ok_or(ParseError::MissingAttribute("sheet"))?;
                        let z = match tag.get_attr("localZ").or_else(|| tag.get_attr("z")) {
                            Some(value) => value.parse::<u32>().map_err(|_| {
                                ParseError::InvalidHistory("Invalid layer Z position".into())
                            })?,
                            None => 0,
                        };
                        let turn = tag.get_attr("turn").map(|value| value.parse::<u32>())
                            .transpose()
                            .map_err(|_| ParseError::InvalidHistory("Invalid layer turn".into()))?;
                        let index = tag.get_attr("index").map(|value| value.parse::<u32>())
                            .transpose()
                            .map_err(|_| ParseError::InvalidHistory("Invalid layer index".into()))?;
                        let order = tag.get_attr("order").map(|value| value.parse::<u64>())
                            .transpose()
                            .map_err(|_| ParseError::InvalidHistory("Invalid manifest order".into()))?;
                        if tag.get_attr("turn").is_some() != tag.get_attr("index").is_some() {
                            return Err(ParseError::InvalidHistory(
                                "Layer address requires both turn and index".into(),
                            ));
                        }
                        let destination = if matches!(layer_destination, LayerDestination::Accepted) && workbook_closed {
                            LayerDestination::External
                        } else {
                            layer_destination
                        };
                        let address = match (turn, index) {
                            (Some(turn), Some(index)) => Some(LayerAddress::new(turn, index)),
                            _ => None,
                        };
                        let open_layer = OpenLayer {
                            sheet_id,
                            z,
                            address,
                            order,
                            changes: Vec::new(),
                            destination,
                        };
                        if tag.is_self_closing {
                            finish_layer(&mut workbook, open_layer)?;
                        } else {
                            current_layer = Some(open_layer);
                        }
                    }
                }
                "delete" => {
                    if tag.is_closing || !tag.is_self_closing {
                        return Err(ParseError::InvalidHistory("History deletions must use self-closing <delete /> tags".into()));
                    }
                    let open_layer = current_layer.as_mut().ok_or_else(|| {
                        ParseError::InvalidHistory("Deletion outside a history layer".into())
                    })?;
                    let coord_str = tag.get_attr("ref").ok_or(ParseError::MissingAttribute("ref"))?;
                    let coord = Coord::parse_a1(coord_str)
                        .ok_or_else(|| ParseError::InvalidCoordinate(coord_str.to_string()))?;
                    open_layer.changes.push((coord, None));
                }
                "col" => {
                    if tag.is_self_closing {
                        let index = tag.get_attr("index").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let width = tag.get_attr("w").and_then(|s| s.parse().ok()).unwrap_or(100.0);
                        if let Some(ref mut sheet) = current_sheet {
                            sheet.set_col_width(index, width);
                        }
                    }
                }
                "row" => {
                    if tag.is_self_closing {
                        let index = tag.get_attr("index").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let height = tag.get_attr("h").and_then(|s| s.parse().ok()).unwrap_or(24.0);
                        if let Some(ref mut sheet) = current_sheet {
                            sheet.set_row_height(index, height);
                        }
                    }
                }
                "document" => {
                    if !tag.is_closing {
                        let id = tag.get_attr_unescaped("id").unwrap_or_else(|| "doc".to_string());
                        let title = tag.get_attr_unescaped("title").unwrap_or_else(|| "Document".to_string());
                        let doc_type = tag.get_attr_unescaped("type").unwrap_or_else(|| "text/markdown".to_string());
                        let body = if let Some(len) = tag.get_attr("bytes").and_then(|value| value.parse::<usize>().ok()) {
                            let bytes = scanner.consume_exact_bytes(len)?;
                            scanner.expect_closing_tag("document")?;
                            core::str::from_utf8(bytes).unwrap_or("").to_string()
                        } else {
                            let inner_bytes = scanner.consume_until_closing_tag("document")?;
                            let mut s = core::str::from_utf8(inner_bytes).unwrap_or("").trim();
                            if s.starts_with("<![CDATA[") && s.ends_with("]]>") {
                                s = &s[9..s.len() - 3];
                                s = s.trim();
                            }
                            s.to_string()
                        };
                        let mut doc = crate::doc::Document::new(id, title, body);
                        doc.content_type = doc_type.to_string();
                        workbook.documents.push(doc);
                    }
                }
                "cell" => {
                    if tag.is_closing {
                        // Handled inline below
                    } else {
                        let coord_str = tag
                            .get_attr("ref")
                            .ok_or(ParseError::MissingAttribute("ref"))?;
                        let coord = Coord::parse_a1(coord_str)
                            .ok_or_else(|| ParseError::InvalidCoordinate(coord_str.to_string()))?;

                        let cell_type = tag.get_attr("type").unwrap_or("empty");
                        let cell_id = tag.get_attr_unescaped("id");
                        let cell_name = tag.get_attr_unescaped("name");

                        let value = if tag.is_self_closing {
                            CellValue::Empty
                        } else {
                            match cell_type {
                                "blob" => {
                                    let bytes_len: usize = tag
                                        .get_attr("bytes")
                                        .and_then(|s| s.parse().ok())
                                        .unwrap_or(0);

                                    let raw_slice = scanner.consume_exact_bytes(bytes_len)?;
                                    scanner.expect_closing_tag("cell")?;
                                    CellValue::Blob {
                                        bytes: raw_slice.to_vec(),
                                    }
                                }
                                "basic" => {
                                    let source = if let Some(len) = tag.get_attr("bytes").and_then(|value| value.parse::<usize>().ok()) {
                                        let bytes = scanner.consume_exact_bytes(len)?;
                                        scanner.expect_closing_tag("cell")?;
                                        core::str::from_utf8(bytes).unwrap_or("").to_string()
                                    } else {
                                        let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                        let mut s = core::str::from_utf8(inner_bytes).unwrap_or("").trim();
                                        if s.starts_with("<![CDATA[") && s.ends_with("]]>") {
                                            s = &s[9..s.len() - 3];
                                            s = s.trim();
                                        }
                                        s.to_string()
                                    };
                                    CellValue::Basic { source }
                                }
                                "formula" => {
                                    let expr = tag.get_attr_unescaped("formula").unwrap_or_default();
                                    let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                    let inner_str = core::str::from_utf8(inner_bytes).unwrap_or("");
                                    let cached_type = tag.get_attr("cachedType");
                                    let (cached_num, cached_text, cached_bool) = match cached_type {
                                        Some("number") => {
                                            let value = inner_str.trim().parse::<f64>()
                                                .map_err(|_| ParseError::InvalidNumber(inner_str.trim().to_string()))?;
                                            (Some(value), None, None)
                                        }
                                        Some("boolean") => (None, None, Some(inner_str.trim().eq_ignore_ascii_case("true"))),
                                        Some("text") => (None, Some(unescape_xml(inner_str)), None),
                                        Some("empty") | None => {
                                            let legacy = inner_str.trim();
                                            let number = legacy.parse::<f64>().ok();
                                            let text = if number.is_none() && !legacy.is_empty() { Some(unescape_xml(legacy)) } else { None };
                                            (number, text, None)
                                        }
                                        Some(other) => return Err(ParseError::InvalidFormulaCache(other.to_string())),
                                    };

                                    CellValue::Formula {
                                        expr,
                                        cached_num,
                                        cached_text,
                                        cached_bool,
                                    }
                                }
                                "number" => {
                                    let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                    let s = core::str::from_utf8(inner_bytes)
                                        .unwrap_or("")
                                        .trim();
                                    let n = s
                                        .parse::<f64>()
                                        .map_err(|_| ParseError::InvalidNumber(s.to_string()))?;
                                    CellValue::Number(n)
                                }
                                "text" => {
                                    let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                    let s = core::str::from_utf8(inner_bytes).unwrap_or("");
                                    CellValue::Text(unescape_xml(s))
                                }
                                "boolean" => {
                                    let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                    let s = core::str::from_utf8(inner_bytes)
                                        .unwrap_or("")
                                        .trim();
                                    CellValue::Boolean(s.eq_ignore_ascii_case("true"))
                                }
                                "error" => {
                                    let inner_bytes = scanner.consume_until_closing_tag("cell")?;
                                    let s = core::str::from_utf8(inner_bytes)
                                        .unwrap_or("")
                                        .trim();
                                    CellValue::Error(unescape_xml(s))
                                }
                                _ => {
                                    scanner.consume_until_closing_tag("cell")?;
                                    CellValue::Empty
                                }
                            }
                        };

                        let mut cell = Cell::new(coord, value);
                        cell.id = cell_id;
                        cell.name = cell_name;
                        cell.col_span = tag.get_attr("colSpan").and_then(|s| s.parse().ok()).unwrap_or(1);
                        cell.row_span = tag.get_attr("rowSpan").and_then(|s| s.parse().ok()).unwrap_or(1);
                        cell.overlay = tag.get_attr_unescaped("overlay");
                        cell.document_refs = tag.get_attr_unescaped("documentRefs")
                            .unwrap_or_default()
                            .split(',')
                            .map(str::trim)
                            .filter(|target| !target.is_empty())
                            .map(ToString::to_string)
                            .collect();
                        if matches!(&cell.value, CellValue::Basic { .. }) {
                            cell.basic_reads = tag.get_attr_unescaped("reads").unwrap_or_default()
                                .split(',').map(str::trim).filter(|name| !name.is_empty()).map(ToString::to_string).collect();
                            cell.basic_writes = tag.get_attr_unescaped("writes").unwrap_or_default()
                                .split(',').map(str::trim).filter(|name| !name.is_empty()).map(ToString::to_string).collect();
                        }

                        if let Some(open_layer) = current_layer.as_mut() {
                            open_layer.changes.push((coord, Some(cell)));
                        } else if let Some(ref mut sheet) = current_sheet {
                            sheet.set_cell(cell);
                        }
                    }
                }
                "cursor" => {
                    if !tag.is_closing {
                        let sheet_id = tag.get_attr_unescaped("sheet").unwrap_or_default();
                        let x = tag.get_attr("x").and_then(|s| s.parse::<u32>().ok());
                        let y = tag.get_attr("y").and_then(|s| s.parse::<u32>().ok());
                        let z = tag.get_attr("z").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                        if !sheet_id.is_empty() {
                            if let (Some(x), Some(y)) = (x, y) {
                                workbook.ai_cursor = Some(CursorTarget {
                                    sheet: sheet_id,
                                    coord: Coord::new(x, y),
                                    z,
                                });
                            }
                        }
                    }
                }
                _ => {
                    // Ignore unknown tags safely
                    if !tag.is_self_closing && !tag.is_closing {
                        let _ = scanner.skip_until_closing_tag(tag.name);
                    }
                }
            }
        } else {
            scanner.advance(1);
        }
    }

    if current_layer.is_some()
        || current_sheet.is_some()
        || current_checkpoint.is_some()
        || open_history_containers != 0
    {
        return Err(ParseError::UnexpectedEof);
    }
    if let Some(sheet) = current_sheet.take() {
        workbook.sheets.push(sheet);
    }

    if workbook.ai_cursor.is_none() {
        if let Ok(text) = core::str::from_utf8(input) {
            if let Some(last_line) = text.lines().rev().find(|l| !l.trim().is_empty()) {
                if let Some(target) = CursorTarget::parse_tag(last_line) {
                    workbook.ai_cursor = Some(target);
                }
            }
        }
    }

    process_pending_zlayers(&mut workbook);
    workbook.manifest.sort_by_timestamp();

    Ok(workbook)
}

fn finish_layer(workbook: &mut Workbook, layer: OpenLayer) -> Result<(), ParseError> {
    if workbook.get_sheet(&layer.sheet_id).is_none() {
        return Err(ParseError::InvalidHistory(format!(
            "Unknown history sheet '{}'",
            layer.sheet_id
        )));
    }

    match layer.destination {
        LayerDestination::Accepted => {
            if layer.z == 0 {
                return Err(ParseError::MissingAttribute("z"));
            }
            let address = layer.address.unwrap_or_else(|| workbook.next_layer_address());
            workbook
                .insert_accepted_layer(&layer.sheet_id, address.clone(), layer.z, layer.changes)
                .map_err(|message| ParseError::InvalidHistory(message.into()))?;
            if let Some(order) = layer.order {
                workbook.manifest.set_timestamp(&address, order);
            }
        }
        LayerDestination::Pending | LayerDestination::External => {
            let address = layer.address.unwrap_or_else(|| workbook.next_layer_address());
            let zlayer = ZLayer::new(address.clone(), layer.sheet_id, layer.changes);
            if matches!(layer.destination, LayerDestination::External) {
                workbook.receive_layer(zlayer).map(|_| ())
            } else {
                workbook.stage_layer(zlayer)
            }
            .map_err(|message| ParseError::InvalidHistory(message.into()))?;
            if let Some(order) = layer.order {
                workbook.manifest.set_timestamp(&address, order);
            }
        }
        LayerDestination::Notes => {
            let address = layer.address.unwrap_or_else(|| workbook.next_layer_address());
            workbook
                .restore_kept_note(ZLayer::new(address.clone(), layer.sheet_id, layer.changes))
                .map_err(|message| ParseError::InvalidHistory(message.into()))?;
            if let Some(order) = layer.order {
                workbook.manifest.set_timestamp(&address, order);
            }
        }
    }
    Ok(())
}

struct Tag<'a> {
    name: &'a str,
    is_closing: bool,
    is_self_closing: bool,
    attrs: Vec<(&'a str, &'a str)>,
}

impl<'a> Tag<'a> {
    /// Attribute value with XML entities decoded (for free-text attributes: id, name, title, formula).
    fn get_attr_unescaped(&self, key: &str) -> Option<String> {
        self.get_attr(key).map(unescape_xml)
    }

    fn get_attr(&self, key: &str) -> Option<&'a str> {
        self.attrs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }
}

struct Scanner<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn advance(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.data.len());
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            // Whitespace
            while self.pos < self.data.len() && self.data[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }

            // Comments
            if self.pos + 4 <= self.data.len() && &self.data[self.pos..self.pos + 4] == b"<!--" {
                self.pos += 4;
                while self.pos + 3 <= self.data.len() {
                    if &self.data[self.pos..self.pos + 3] == b"-->" {
                        self.pos += 3;
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn parse_tag_header(&mut self) -> Result<Tag<'a>, ParseError> {
        if self.peek() != Some(b'<') {
            return Err(ParseError::InvalidTag(self.pos));
        }
        self.advance(1); // skip '<'

        let is_closing = if self.peek() == Some(b'/') {
            self.advance(1);
            true
        } else {
            false
        };

        // Extract tag name
        let name_start = self.pos;
        while self.pos < self.data.len()
            && !self.data[self.pos].is_ascii_whitespace()
            && self.data[self.pos] != b'>'
            && self.data[self.pos] != b'/'
        {
            self.pos += 1;
        }

        let name = core::str::from_utf8(&self.data[name_start..self.pos])
            .map_err(|_| ParseError::InvalidTag(name_start))?;

        let mut attrs = Vec::new();
        let mut is_self_closing = false;

        // Parse attributes
        loop {
            while self.pos < self.data.len() && self.data[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }

            if self.pos >= self.data.len() {
                return Err(ParseError::UnexpectedEof);
            }

            if self.data[self.pos] == b'/' {
                is_self_closing = true;
                self.advance(1);
                continue;
            }

            if self.data[self.pos] == b'>' {
                self.advance(1); // end of tag
                break;
            }

            // Read attribute key
            let key_start = self.pos;
            while self.pos < self.data.len()
                && self.data[self.pos] != b'='
                && !self.data[self.pos].is_ascii_whitespace()
                && self.data[self.pos] != b'>'
                && self.data[self.pos] != b'/'
            {
                self.pos += 1;
            }

            let key = core::str::from_utf8(&self.data[key_start..self.pos])
                .map_err(|_| ParseError::MalformedAttribute(key_start))?;

            while self.pos < self.data.len() && self.data[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }

            if self.pos < self.data.len() && self.data[self.pos] == b'=' {
                self.advance(1);
                while self.pos < self.data.len() && self.data[self.pos].is_ascii_whitespace() {
                    self.pos += 1;
                }

                let quote = self.peek().ok_or(ParseError::UnexpectedEof)?;
                if quote == b'"' || quote == b'\'' {
                    self.advance(1);
                    let val_start = self.pos;
                    while self.pos < self.data.len() && self.data[self.pos] != quote {
                        self.pos += 1;
                    }
                    let val = core::str::from_utf8(&self.data[val_start..self.pos])
                        .map_err(|_| ParseError::MalformedAttribute(val_start))?;
                    self.advance(1); // consume closing quote
                    attrs.push((key, val));
                }
            }
        }

        Ok(Tag {
            name,
            is_closing,
            is_self_closing,
            attrs,
        })
    }

    fn consume_exact_bytes(&mut self, n: usize) -> Result<&'a [u8], ParseError> {
        if self.pos + n > self.data.len() {
            return Err(ParseError::BlobOverflow {
                expected: n,
                available: self.data.len().saturating_sub(self.pos),
            });
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn consume_until_closing_tag(&mut self, tag: &str) -> Result<&'a [u8], ParseError> {
        let needle = [b'<', b'/'];
        let start = self.pos;

        while self.pos + 2 + tag.len() + 1 <= self.data.len() {
            if &self.data[self.pos..self.pos + 2] == &needle {
                let tag_slice = &self.data[self.pos + 2..self.pos + 2 + tag.len()];
                if tag_slice.eq_ignore_ascii_case(tag.as_bytes()) {
                    let content = &self.data[start..self.pos];
                    self.pos += 2 + tag.len();
                    while self.pos < self.data.len() && self.data[self.pos] != b'>' {
                        self.pos += 1;
                    }
                    if self.pos < self.data.len() {
                        self.pos += 1; // skip '>'
                    }
                    return Ok(content);
                }
            }
            self.pos += 1;
        }

        Err(ParseError::UnexpectedEof)
    }

    fn expect_closing_tag(&mut self, tag: &str) -> Result<(), ParseError> {
        self.skip_whitespace_and_comments();
        if self.pos + 2 + tag.len() + 1 > self.data.len() {
            return Err(ParseError::UnexpectedEof);
        }
        if &self.data[self.pos..self.pos + 2] != b"</" {
            return Err(ParseError::InvalidTag(self.pos));
        }
        self.pos += 2;
        let tag_slice = &self.data[self.pos..self.pos + tag.len()];
        if !tag_slice.eq_ignore_ascii_case(tag.as_bytes()) {
            return Err(ParseError::InvalidTag(self.pos));
        }
        self.pos += tag.len();
        while self.pos < self.data.len() && self.data[self.pos] != b'>' {
            self.pos += 1;
        }
        if self.pos < self.data.len() {
            self.pos += 1;
        }
        Ok(())
    }

    fn skip_until_closing_tag(&mut self, tag: &str) -> Result<(), ParseError> {
        let _ = self.consume_until_closing_tag(tag)?;
        Ok(())
    }
}

fn unescape_xml(s: &str) -> String {
    // `&amp;` must be decoded last, otherwise "&amp;lt;" would collapse to "<".
    s.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
