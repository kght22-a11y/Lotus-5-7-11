//! Serialization of Lotus 5-7-11 workbooks to the uncompressed hybrid format.

#[cfg(not(feature = "std"))]
use alloc::{format, string::String, vec::Vec};

use crate::model::{Cell, CellValue, Workbook};
use crate::zlayer::{LayerStatus, TurnOwner};

/// Serializes a `Workbook` into a `.lotus` byte buffer.
///
/// The resulting format is:
/// - Human-readable in Notepad.
/// - Clearly marked with ASCII tags in a hex editor.
/// - Directly inspectable and editable by an AI as structured text.
/// - Preserves raw, uncompressed binary payloads byte-for-byte in `<cell type="blob">` tags.
pub fn serialize_workbook(wb: &Workbook) -> Vec<u8> {
    let mut out = Vec::new();

    // 1. Header
    out.extend_from_slice(b"<!-- LOTUS-5-7-11 WORKBOOK v1.0 -->\n");
    let wb_tag = format!(
        "<workbook id=\"{}\" title=\"{}\" calculation=\"{}\">\n",
        escape_attr(&wb.id),
        escape_attr(&wb.title),
        escape_attr(&wb.calc_mode)
    );
    out.extend_from_slice(wb_tag.as_bytes());

    // 2. Dynamic Table of Contents (TOC)
    let toc = wb.compute_toc();
    let toc_tag = format!(
        "  <toc ref=\"{}\" extentX=\"{}\" extentY=\"{}\">\n",
        toc.pos.to_a1(),
        toc.extent_col,
        toc.extent_row
    );
    out.extend_from_slice(toc_tag.as_bytes());

    for entry in &toc.entries {
        let entry_line = format!(
            "    <entry sheet=\"{}\" ref=\"{}\" name=\"{}\" type=\"{}\" bytes=\"{}\" />\n",
            escape_attr(&entry.sheet_id),
            entry.coord.to_a1(),
            escape_attr(&entry.name),
            entry.type_name,
            entry.byte_size
        );
        out.extend_from_slice(entry_line.as_bytes());
    }
    out.extend_from_slice(b"  </toc>\n\n");

    // 3. Sheets and Cells
    for sheet in &wb.sheets {
        write_sheet(&mut out, sheet, "  ");
    }

    // 4. Embedded Documents
    if !wb.documents.is_empty() {
        out.extend_from_slice(b"\n  <documents>\n");
        for doc in &wb.documents {
            let doc_header = format!(
                "    <document id=\"{}\" title=\"{}\" type=\"{}\" bytes=\"{}\">",
                escape_attr(&doc.id),
                escape_attr(&doc.title),
                escape_attr(&doc.content_type),
                doc.body.as_bytes().len()
            );
            out.extend_from_slice(doc_header.as_bytes());
            out.extend_from_slice(doc.body.as_bytes());
            out.extend_from_slice(b"</document>\n");
        }
        out.extend_from_slice(b"  </documents>\n");
    }

    // 5. Settings are persisted outside the base sheets.
    let turn_owner = match wb.settings.turn_owner {
        TurnOwner::Human => "human",
        TurnOwner::Assistant => "assistant",
    };
    out.extend_from_slice(
        format!(
            "\n  <settings turnOwner=\"{}\" turnId=\"{}\">\n",
            turn_owner, wb.settings.turn_id
        )
        .as_bytes(),
    );
    for sheet_id in &wb.settings.accept_always_sheets {
        out.extend_from_slice(
            format!("    <acceptAlways sheet=\"{}\" />\n", escape_attr(sheet_id)).as_bytes(),
        );
    }
    out.extend_from_slice(b"  </settings>\n");

    // 6. Accepted state layers, emitted in workbook-wide active order.
    if !wb.manifest.active_sequence.is_empty() {
        out.extend_from_slice(b"\n  <history>\n");
        for (active_z, active) in wb.manifest.active_sequence.iter().enumerate() {
            if let Some(records) = wb.history
                .get(&active.sheet_id)
                .and_then(|history| history.layers.get(&active.local_z))
            {
                write_layer(
                    &mut out,
                    &active.sheet_id,
                    &active.address,
                    Some((active_z as u32 + 1, active.local_z)),
                    wb.manifest.layers.iter()
                        .find(|entry| entry.address == active.address)
                        .map_or(active_z as u64, |entry| entry.timestamp),
                    records,
                );
            }
        }
        out.extend_from_slice(b"  </history>\n");
    }

    // 7. Pending updates and kept notes never participate in sheet composition.
    if !wb.pending_layers.is_empty() {
        out.extend_from_slice(b"\n  <pending>\n");
        for layer in &wb.pending_layers {
            let order = wb.manifest.layers.iter()
                .find(|entry| entry.address == layer.address)
                .map_or(0, |entry| entry.timestamp);
            write_pending_layer(&mut out, layer, order);
        }
        out.extend_from_slice(b"  </pending>\n");
    }
    if !wb.kept_notes.is_empty() {
        out.extend_from_slice(b"\n  <notes>\n");
        for layer in &wb.kept_notes {
            let order = wb.manifest.layers.iter()
                .find(|entry| entry.address == layer.address)
                .map_or(0, |entry| entry.timestamp);
            write_pending_layer(&mut out, layer, order);
        }
        out.extend_from_slice(b"  </notes>\n");
    }

    // 8. Checkpoints retain derived snapshots without replacing accepted history.
    if !wb.checkpoints.is_empty() {
        out.extend_from_slice(b"\n  <checkpoints>\n");
        for checkpoint in &wb.checkpoints {
            out.extend_from_slice(
                format!("    <checkpoint z=\"{}\">\n", checkpoint.active_z).as_bytes(),
            );
            for sheet in &checkpoint.sheets {
                write_sheet(&mut out, sheet, "      ");
            }
            out.extend_from_slice(b"    </checkpoint>\n");
        }
        out.extend_from_slice(b"  </checkpoints>\n");
    }

    // 9. Locked-in layers remain addressable provenance outside active composition.
    let locked_layers: Vec<_> = wb
        .manifest
        .layers
        .iter()
        .filter(|entry| entry.status == LayerStatus::LockedIn)
        .collect();
    if !locked_layers.is_empty() {
        out.extend_from_slice(b"\n  <lockedLayers>\n");
        for entry in locked_layers {
            out.extend_from_slice(
                format!(
                    "    <lockedLayer sheet=\"{}\" turn=\"{}\" index=\"{}\" order=\"{}\" />\n",
                    escape_attr(&entry.sheet_id),
                    entry.address.turn,
                    entry.address.index,
                    entry.timestamp
                )
                .as_bytes(),
            );
        }
        out.extend_from_slice(b"  </lockedLayers>\n");
    }

    // 10. Historical segments remain available for browsing but not composition.
    if !wb.locked_in_snapshots.is_empty() {
        out.extend_from_slice(b"\n  <lockedInSnapshots>\n");
        for snapshot in &wb.locked_in_snapshots {
            let archived = serialize_workbook(&snapshot.workbook);
            out.extend_from_slice(
                format!(
                    "    <lockedInSnapshot z=\"{}\" bytes=\"{}\">",
                    snapshot.locked_at_z,
                    archived.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&archived);
            out.extend_from_slice(b"</lockedInSnapshot>\n");
        }
        out.extend_from_slice(b"  </lockedInSnapshots>\n");
    }

    // 11. Closing Tag
    out.extend_from_slice(b"</workbook>\n");

    out
}

fn write_sheet(out: &mut Vec<u8>, sheet: &crate::model::Sheet, indent: &str) {
    let child_indent = format!("{}  ", indent);
    out.extend_from_slice(
        format!(
            "{}<sheet id=\"{}\" name=\"{}\" defColW=\"{}\" defRowH=\"{}\">\n",
            indent,
            escape_attr(&sheet.id),
            escape_attr(&sheet.name),
            sheet.default_col_width,
            sheet.default_row_height
        )
        .as_bytes(),
    );

    for (col, width) in &sheet.col_widths {
        out.extend_from_slice(
            format!("{}<col index=\"{}\" w=\"{}\" />\n", child_indent, col, width).as_bytes(),
        );
    }
    for (row, height) in &sheet.row_heights {
        out.extend_from_slice(
            format!("{}<row index=\"{}\" h=\"{}\" />\n", child_indent, row, height).as_bytes(),
        );
    }
    for cell in sheet.cells.values() {
        write_cell_with_indent(out, cell, &child_indent);
    }
    out.extend_from_slice(format!("{}</sheet>\n", indent).as_bytes());
}

fn write_layer(
    out: &mut Vec<u8>,
    sheet_id: &str,
    address: &crate::zlayer::LayerAddress,
    z: Option<(u32, u32)>,
    order: u64,
    records: &[crate::history::HistoricalRecord],
) {
    let z_attrs = z.map_or_else(String::new, |(active_z, local_z)| {
        format!(" z=\"{}\" localZ=\"{}\"", active_z, local_z)
    });
    out.extend_from_slice(
        format!(
            "    <layer sheet=\"{}\" turn=\"{}\" index=\"{}\" order=\"{}\"{}>\n",
            escape_attr(sheet_id),
            address.turn,
            address.index,
            order,
            z_attrs
        )
        .as_bytes(),
    );
    for record in records {
        if let Some(cell) = &record.cell {
            write_cell(out, cell);
        } else {
            out.extend_from_slice(
                format!("      <delete ref=\"{}\" />\n", record.coord.to_a1()).as_bytes(),
            );
        }
    }
    out.extend_from_slice(b"    </layer>\n");
}

fn write_pending_layer(out: &mut Vec<u8>, layer: &crate::zlayer::ZLayer, order: u64) {
    out.extend_from_slice(
        format!(
            "    <layer sheet=\"{}\" turn=\"{}\" index=\"{}\" order=\"{}\">\n",
            escape_attr(&layer.sheet_id),
            layer.address.turn,
            layer.address.index,
            order
        )
        .as_bytes(),
    );
    for (coord, cell) in &layer.content {
        if let Some(cell) = cell {
            write_cell(out, cell);
        } else {
            out.extend_from_slice(
                format!("      <delete ref=\"{}\" />\n", coord.to_a1()).as_bytes(),
            );
        }
    }
    out.extend_from_slice(b"    </layer>\n");
}

fn write_cell(out: &mut Vec<u8>, cell: &Cell) {
    write_cell_with_indent(out, cell, "    ");
}

fn write_cell_with_indent(out: &mut Vec<u8>, cell: &Cell, indent: &str) {
    let mut attrs = format!(" ref=\"{}\"", cell.coord.to_a1());

    if let Some(ref id) = cell.id {
        attrs.push_str(&format!(" id=\"{}\"", escape_attr(id)));
    }

    if let Some(ref name) = cell.name {
        attrs.push_str(&format!(" name=\"{}\"", escape_attr(name)));
    }
    if !cell.document_refs.is_empty() {
        attrs.push_str(&format!(
            " documentRefs=\"{}\"",
            escape_attr(&cell.document_refs.join(","))
        ));
    }
    if cell.col_span != 1 {
        attrs.push_str(&format!(" colSpan=\"{}\"", cell.col_span));
    }
    if cell.row_span != 1 {
        attrs.push_str(&format!(" rowSpan=\"{}\"", cell.row_span));
    }
    if let Some(ref ov) = cell.overlay {
        attrs.push_str(&format!(" overlay=\"{}\"", escape_attr(ov)));
    }

    match &cell.value {
        CellValue::Empty => {
            let line = format!("{}<cell{} type=\"empty\" />\n", indent, attrs);
            out.extend_from_slice(line.as_bytes());
        }
        CellValue::Number(n) => {
            let line = format!("{}<cell{} type=\"number\">{}</cell>\n", indent, attrs, n);
            out.extend_from_slice(line.as_bytes());
        }
        CellValue::Text(t) => {
            let line = format!(
                "{}<cell{} type=\"text\">{}</cell>\n",
                indent,
                attrs,
                escape_xml_text(t)
            );
            out.extend_from_slice(line.as_bytes());
        }
        CellValue::Boolean(b) => {
            let line = format!("{}<cell{} type=\"boolean\">{}</cell>\n", indent, attrs, b);
            out.extend_from_slice(line.as_bytes());
        }
        CellValue::Formula {
            expr,
            cached_num,
            cached_text,
            cached_bool,
        } => {
            let mut val_str = String::new();
            let mut cached_type = String::new();
            if let Some(n) = cached_num {
                val_str = format!("{}", n);
                cached_type = "number".into();
            } else if let Some(value) = cached_bool {
                val_str = value.to_string();
                cached_type = "boolean".into();
            } else if let Some(ref t) = cached_text {
                val_str = escape_xml_text(t);
                cached_type = "text".into();
            }

            let cache_attr = if cached_type.is_empty() { String::new() } else {
                format!(" cachedType=\"{}\"", cached_type)
            };

            let line = format!(
                "{}<cell{} type=\"formula\" formula=\"{}\"{}>{}</cell>\n",
                indent,
                attrs,
                escape_attr(expr),
                cache_attr,
                val_str
            );
            out.extend_from_slice(line.as_bytes());
        }
        CellValue::Basic { source } => {
            if !cell.basic_reads.is_empty() {
                attrs.push_str(&format!(" reads=\"{}\"", escape_attr(&cell.basic_reads.join(","))));
            }
            if !cell.basic_writes.is_empty() {
                attrs.push_str(&format!(" writes=\"{}\"", escape_attr(&cell.basic_writes.join(","))));
            }
            let open = format!("{}<cell{} type=\"basic\" bytes=\"{}\">", indent, attrs, source.as_bytes().len());
            out.extend_from_slice(open.as_bytes());
            out.extend_from_slice(source.as_bytes());
            out.extend_from_slice(b"</cell>\n");
        }
        CellValue::Blob { bytes } => {
            let open = format!(
                "{}<cell{} type=\"blob\" bytes=\"{}\">",
                indent,
                attrs,
                bytes.len()
            );
            out.extend_from_slice(open.as_bytes());
            // Embed exact, uncompressed raw payload bytes
            out.extend_from_slice(bytes);
            out.extend_from_slice(b"</cell>\n");
        }
        CellValue::Error(e) => {
            let line = format!(
                "{}<cell{} type=\"error\">{}</cell>\n",
                indent,
                attrs,
                escape_xml_text(e)
            );
            out.extend_from_slice(line.as_bytes());
        }
    }
}

fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("&quot;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}
