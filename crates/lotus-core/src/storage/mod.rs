pub mod reader;
pub mod writer;

pub use reader::{deserialize_workbook, ParseError};
pub use writer::serialize_workbook;

#[cfg(not(feature = "std"))]
use alloc::{string::String, vec::Vec};

use crate::{
    model::{Sheet, Workbook},
    zlayer::{LayerStatus, ZLayer},
};

#[derive(Debug)]
pub enum LayerBatchError {
    Parse(ParseError),
    NoPendingLayers,
    ContainsNonPendingState,
}

/// Serialize one pending Z-layer as a workbook-shaped, paste-ready batch.
pub fn serialize_layer_batch(layer: &ZLayer) -> Result<String, &'static str> {
    if layer.status != LayerStatus::Pending {
        return Err("Only pending layers can be exported");
    }

    let mut batch = Workbook::new("lotus-exchange", "Lotus Exchange Batch");
    batch
        .sheets
        .push(Sheet::new(&layer.sheet_id, &layer.sheet_id));
    batch.stage_layer(layer.clone())?;

    let serialized = serialize_workbook(&batch);
    let mut text = String::from(
        "<!-- Lotus manual exchange batch; return pending layers to Lotus for review. -->\n",
    );
    text.push_str(core::str::from_utf8(&serialized).map_err(|_| {
        "Serialized exchange batch is not valid UTF-8"
    })?);
    Ok(text)
}

/// Parse a pasted batch and return only pending layers; accepted state and notes are rejected.
pub fn deserialize_layer_batch(input: &[u8]) -> Result<Vec<ZLayer>, LayerBatchError> {
    let workbook = deserialize_workbook(input).map_err(LayerBatchError::Parse)?;
    if workbook.manifest.layers.iter().any(|entry| entry.status != LayerStatus::Pending)
        || !workbook.manifest.active_sequence.is_empty()
        || !workbook.kept_notes.is_empty()
    {
        return Err(LayerBatchError::ContainsNonPendingState);
    }
    if workbook.pending_layers.is_empty() {
        return Err(LayerBatchError::NoPendingLayers);
    }
    if workbook.pending_layers.len() != workbook.manifest.layers.len() {
        return Err(LayerBatchError::ContainsNonPendingState);
    }
    Ok(workbook.pending_layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cell, CellValue, Coord, Sheet, Workbook};
    use crate::zlayer::{LayerAddress, LayerStatus, ZLayer};

    #[test]
    fn manual_exchange_batch_roundtrips_as_pending_layers() {
        let layer = ZLayer::new(
            LayerAddress::new(4, 2),
            "main",
            vec![
                (Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 42.0))),
                (Coord::new(1, 0), None),
            ],
        );

        let serialized = serialize_layer_batch(&layer).unwrap();
        let imported = deserialize_layer_batch(serialized.as_bytes()).unwrap();

        assert_eq!(imported, vec![layer]);
        let workbook = deserialize_workbook(serialized.as_bytes()).unwrap();
        assert_eq!(workbook.pending_layers.len(), 1);
        assert_eq!(
            workbook.manifest.get_status(&LayerAddress::new(4, 2)),
            Some(LayerStatus::Pending)
        );
        assert!(workbook.manifest.active_sequence.is_empty());
    }

    #[test]
    fn manual_exchange_rejects_empty_or_already_accepted_workbooks() {
        let empty = Workbook::new("empty", "Empty");
        assert!(matches!(
            deserialize_layer_batch(&serialize_workbook(&empty)),
            Err(LayerBatchError::NoPendingLayers)
        ));

        let mut accepted = Workbook::new("accepted", "Accepted")
            .with_sheet(Sheet::new("main", "Main"));
        accepted
            .record_history_layer(
                "main",
                vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 1.0)))],
            )
            .unwrap();
        assert!(matches!(
            deserialize_layer_batch(&serialize_workbook(&accepted)),
            Err(LayerBatchError::ContainsNonPendingState)
        ));
    }

    #[test]
    fn test_full_workbook_roundtrip() {
        let mut wb = Workbook::new("test-wb", "Lotus Test Workspace");
        let mut sheet = Sheet::new("main", "Main");

        // Cell A1: Number 100.5
        sheet.set_cell(Cell::number(Coord::new(0, 0), 100.5).with_name("input_a"));

        // Cell B1: Number 200.0
        sheet.set_cell(Cell::number(Coord::new(1, 0), 200.0).with_name("input_b"));

        // Cell C1: Formula =A1+B1
        sheet.set_cell(Cell::formula(Coord::new(2, 0), "=A1+B1").with_name("result_sum"));

        // Cell A2: Embedded BASIC procedure
        let basic_code = "SUB Calculate()\n  LET a = GET_CELL(\"A1\")\n  SET_CELL(\"B1\", a * 2)\nEND SUB";
        sheet.set_cell(Cell::basic(Coord::new(0, 1), "sim.bas", basic_code));

        // Cell B2: Named Raw Binary Payload (contains null bytes and high bytes)
        let binary_payload: Vec<u8> = vec![0x00, 0xFF, 0x55, 0xAA, 0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01];
        sheet.set_cell(Cell::blob(Coord::new(1, 1), "kernel.bin", binary_payload.clone()));

        // Cell C26: Furthest cell in extent (Col C is 2, Row 26 is 25)
        sheet.set_cell(Cell::text(Coord::new(2, 25), "Extent Cell"));

        wb.sheets.push(sheet);

        // 1. Verify dynamic TOC calculation before serialization
        // Furthest col is 2 (C), furthest row is 25 (26)
        // TOC must be at col 3 (D), row 26 (27) -> "D27"
        let toc = wb.compute_toc();
        assert_eq!(toc.pos, Coord::new(3, 26));
        assert_eq!(toc.pos.to_a1(), "D27");

        // 2. Serialize to bytes
        let serialized = serialize_workbook(&wb);

        // Verify that the serialized format contains human-readable XML framing
        let serialized_str = String::from_utf8_lossy(&serialized);
        assert!(serialized_str.contains("<workbook id=\"test-wb\""));
        assert!(serialized_str.contains("<toc ref=\"D27\""));
        assert!(serialized_str.contains("name=\"sim.bas\""));
        assert!(serialized_str.contains("name=\"kernel.bin\""));
        assert!(serialized_str.contains("type=\"blob\" bytes=\"10\""));

        // 3. Deserialize back
        let restored = deserialize_workbook(&serialized).expect("Deserialization failed");

        assert_eq!(restored.id, "test-wb");
        assert_eq!(restored.title, "Lotus Test Workspace");
        assert_eq!(restored.sheets.len(), 1);

        let restored_sheet = &restored.sheets[0];
        assert_eq!(restored_sheet.cells.len(), 6);

        // Check Number cell
        let a1 = restored_sheet.get_cell(Coord::new(0, 0)).unwrap();
        assert_eq!(a1.name.as_deref(), Some("input_a"));
        assert_eq!(a1.value, CellValue::Number(100.5));

        // Check Formula cell
        let c1 = restored_sheet.get_cell(Coord::new(2, 0)).unwrap();
        assert_eq!(c1.name.as_deref(), Some("result_sum"));
        match &c1.value {
            CellValue::Formula { expr, .. } => assert_eq!(expr, "=A1+B1"),
            _ => panic!("Expected formula"),
        }

        // Check BASIC cell
        let a2 = restored_sheet.get_cell(Coord::new(0, 1)).unwrap();
        assert_eq!(a2.name.as_deref(), Some("sim.bas"));
        match &a2.value {
            CellValue::Basic { source } => assert_eq!(source, basic_code),
            _ => panic!("Expected basic"),
        }

        // Check Binary Blob cell (byte-for-byte exactness)
        let b2 = restored_sheet.get_cell(Coord::new(1, 1)).unwrap();
        assert_eq!(b2.name.as_deref(), Some("kernel.bin"));
        match &b2.value {
            CellValue::Blob { bytes } => assert_eq!(bytes, &binary_payload),
            _ => panic!("Expected blob"),
        }

        // 4. Test Cell-as-a-File Ejection
        let ejected = restored.eject_cell("kernel.bin").expect("Ejection failed");
        assert_eq!(ejected, binary_payload.as_slice());

        // Test BASIC source ejection
        let ejected_basic = restored.eject_cell("sim.bas").expect("Eject basic failed");
        assert_eq!(ejected_basic, basic_code.as_bytes());

        // 5. Test Dynamic TOC on restored workbook
        let restored_toc = restored.compute_toc();
        assert_eq!(restored_toc.pos.to_a1(), "D27");
    }

    #[test]
    fn test_embedded_document_roundtrip() {
        use crate::doc::Document;

        let mut wb = Workbook::new("doc-wb", "Document Workspace");
        let mut sheet = Sheet::new("main", "Main");
        sheet.set_cell(Cell::number(Coord::new(0, 0), 42.0)
            .with_name("answer")
            .with_document_refs(vec!["analysis-01#summary".into()]));
        wb.sheets.push(sheet);

        let doc_body = "# Analysis\nThe calculated answer is {{cell:answer}}.";
        wb = wb.with_document(Document::new("analysis-01", "Analysis Report", doc_body));
        wb.record_history_layer("main", vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 44.0).with_name("answer")))]).unwrap();

        let serialized = serialize_workbook(&wb);
        let restored = deserialize_workbook(&serialized).expect("Deserialization failed");

        assert_eq!(restored.documents.len(), 1);
        let doc = &restored.documents[0];
        assert_eq!(doc.id, "analysis-01");
        assert_eq!(doc.title, "Analysis Report");
        assert_eq!(doc.body, doc_body);
        assert_eq!(restored.primary_sheet().unwrap().get_cell(Coord::new(0, 0)).unwrap().document_refs, vec!["analysis-01#summary"]);
        assert_eq!(restored.documents_linked_from_cell("main", Coord::new(0, 0)).iter().map(|doc| doc.id.as_str()).collect::<Vec<_>>(), vec!["analysis-01"]);
        assert_eq!(restored.documents_referencing_cell("main", Coord::new(0, 0)).iter().map(|doc| doc.id.as_str()).collect::<Vec<_>>(), vec!["analysis-01"]);
        assert!(restored.documents_linked_from_cell_at_z("main", Coord::new(0, 0), 1).is_empty());
        assert_eq!(restored.documents_referencing_cell_at_z("main", Coord::new(0, 0), 1).len(), 1);

        // Test live rendering
        let rendered = doc.render_live(&restored.sheets[0], Some(&restored));
        assert_eq!(rendered, "# Analysis\nThe calculated answer is 42.00.");

        // Test document ejection
        let ejected = restored.eject_cell("analysis-01").expect("Document ejection failed");
        assert_eq!(ejected, doc_body.as_bytes());
    }

    #[test]
    fn test_z_layer_roundtrip_and_composition() {
        let mut sheet = Sheet::new("main", "Main");
        sheet.set_col_width(0, 132.0);
        sheet.set_cell(Cell::number(Coord::new(0, 0), 100.0));
        sheet.set_cell(Cell::text(Coord::new(1, 0), "keep in base"));
        let mut wb = Workbook::new("history-wb", "History Workspace").with_sheet(sheet);

        let z1 = wb.record_history_layer("main", vec![
            (Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 900.0)
                .with_document_refs(vec!["analysis#results".into()]))),
            (Coord::new(1, 0), None),
            (Coord::new(2, 0), Some(Cell::blob(Coord::new(2, 0), "payload", b"x</cell>\0\xff".to_vec()))),
        ]).unwrap();
        assert_eq!(z1, 1);
        wb.record_history_layer("main", vec![
            (Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 1200.0))),
        ]).unwrap();
        assert_eq!(wb.manifest.layers.len(), 2);
        assert_eq!(wb.manifest.active_sequence.len(), 2);
        assert!(wb.merkle_chain.nodes.is_empty(), "secure hashing is intentionally blocked");
        assert_eq!(wb.create_checkpoint().unwrap(), 2);
        assert_eq!(
            wb.checkpoints[0].sheets[0]
                .get_cell(Coord::new(0, 0))
                .unwrap()
                .value,
            CellValue::Number(1200.0)
        );

        let encoded = serialize_workbook(&wb);
        let restored = deserialize_workbook(&encoded).expect("History workbook should parse");
        assert_eq!(restored, wb);
        assert_eq!(restored.checkpoints[0].sheets[0].col_width(0), 132.0);

        // The base remains unchanged; historical layers compose only when selected.
        assert_eq!(restored.get_sheet("main").unwrap().get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(100.0));
        assert_eq!(restored.sheet_at_z("main", 0).unwrap().get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(100.0));

        let at_z1 = restored.sheet_at_z("main", 1).unwrap();
        assert_eq!(at_z1.get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(900.0));
        assert_eq!(at_z1.get_cell(Coord::new(0, 0)).unwrap().document_refs, vec!["analysis#results"]);
        assert!(at_z1.get_cell(Coord::new(1, 0)).is_none());
        assert_eq!(at_z1.get_cell(Coord::new(2, 0)).unwrap().value, CellValue::Blob { bytes: b"x</cell>\0\xff".to_vec() });

        let at_z2 = restored.sheet_at_z("main", 2).unwrap();
        assert_eq!(at_z2.get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(1200.0));
        assert!(restored.sheet_at_z("main", 3).is_none());
    }

    #[test]
    fn fresh_book_snapshot_materializes_state_without_mutating_source_history() {
        let mut sheet = Sheet::new("main", "Main");
        sheet.set_col_width(0, 140.0);
        sheet.set_cell(Cell::number(Coord::new(0, 0), 10.0));
        sheet.set_cell(Cell::formula(Coord::new(1, 0), "=A1*2"));
        let mut workbook = Workbook::new("fresh", "Fresh Test").with_sheet(sheet);
        workbook
            .record_history_layer(
                "main",
                vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 42.0)))],
            )
            .unwrap();
        workbook.create_checkpoint().unwrap();

        let fresh = workbook.fresh_book_snapshot().unwrap();

        assert_eq!(fresh.sheets[0].get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(42.0));
        match &fresh.sheets[0].get_cell(Coord::new(1, 0)).unwrap().value {
            CellValue::Formula { cached_num, .. } => assert_eq!(*cached_num, Some(84.0)),
            _ => panic!("Expected checkpoint formula"),
        }
        assert_eq!(fresh.sheets[0].col_width(0), 140.0);
        assert!(fresh.history.is_empty());
        assert!(fresh.manifest.layers.is_empty());
        assert!(fresh.checkpoints.is_empty());
        assert!(fresh.merkle_chain.nodes.is_empty());
        assert_eq!(workbook.manifest.active_sequence.len(), 1);
        assert_eq!(workbook.checkpoints.len(), 1);
        assert_eq!(workbook.sheet_at_z("main", 1).unwrap().get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(42.0));
    }

    #[test]
    fn checkpoint_and_fresh_book_are_blocked_by_pending_layers() {
        let mut workbook = Workbook::new("pending", "Pending")
            .with_sheet(Sheet::new("main", "Main"));
        workbook
            .stage_layer(ZLayer::new(
                LayerAddress::new(1, 0),
                "main",
                vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 1.0)))],
            ))
            .unwrap();

        assert!(workbook.create_checkpoint().is_err());
        assert!(workbook.fresh_book_snapshot().is_err());
    }

    #[test]
    fn fresh_book_refuses_to_drop_kept_notes() {
        let mut workbook = Workbook::new("notes", "Notes")
            .with_sheet(Sheet::new("main", "Main"));
        let address = LayerAddress::new(1, 0);
        workbook
            .stage_layer(ZLayer::new(
                address.clone(),
                "main",
                vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 1.0)))],
            ))
            .unwrap();
        assert!(workbook.keep_pending_as_note(&address));

        assert!(workbook.fresh_book_snapshot().is_err());
        assert_eq!(workbook.kept_notes.len(), 1);
        assert_eq!(workbook.manifest.layers.len(), 1);
    }

    #[test]
    fn test_invalid_z_layer_order_is_rejected() {
        let workbook = b"<workbook id=\"w\" title=\"w\"><sheet id=\"main\" name=\"Main\"></sheet><history><layer sheet=\"main\" z=\"2\"><cell ref=\"A1\" type=\"number\">1</cell></layer></history></workbook>";
        assert!(matches!(deserialize_workbook(workbook), Err(ParseError::InvalidHistory(_))));
    }

    #[test]
    fn malformed_layer_addresses_and_settings_are_rejected() {
        let base = serialize_workbook(
            &Workbook::new("w", "w").with_sheet(Sheet::new("main", "Main")),
        );
        let mut partial_address = base.clone();
        partial_address.extend_from_slice(
            b"\n<history><layer sheet=\"main\" turn=\"4\"><cell ref=\"A1\" type=\"number\">1</cell></layer></history>",
        );
        assert!(matches!(deserialize_workbook(&partial_address), Err(ParseError::InvalidHistory(_))));

        let invalid_owner = b"<workbook id=\"w\" title=\"w\"><sheet id=\"main\" name=\"Main\"></sheet><settings turnOwner=\"robot\" /></workbook>";
        assert!(matches!(deserialize_workbook(invalid_owner), Err(ParseError::InvalidSettings(_))));

        let unknown_sheet = b"<workbook id=\"w\" title=\"w\"><sheet id=\"main\" name=\"Main\"></sheet><settings><acceptAlways sheet=\"other\" /></settings></workbook>";
        assert!(matches!(deserialize_workbook(unknown_sheet), Err(ParseError::InvalidSettings(_))));
    }

    #[test]
    fn appended_history_trailer_stages_updates_until_review() {
        let sheet = Sheet::new("main", "Main");
        let base = Workbook::new("batch-wb", "Batch Updates").with_sheet(sheet);
        let mut bytes = serialize_workbook(&base);
        bytes.extend_from_slice(b"\n<history>\n");
        for z in 1..=12 {
            bytes.extend_from_slice(
                format!(
                    "  <layer sheet=\"main\" z=\"{}\"><cell ref=\"A1\" type=\"number\">{}</cell></layer>\n",
                    z, z
                )
                .as_bytes(),
            );
        }
        bytes.extend_from_slice(b"</history>\n<cursor sheet=\"main\" x=\"0\" y=\"0\" z=\"12\" />\n");

        let mut restored = deserialize_workbook(&bytes).expect("Appended update batch should parse");
        assert_eq!(restored.pending_layers.len(), 12);
        assert!(restored.history_for_sheet("main").is_none());
        assert!(restored.manifest.active_sequence.is_empty());
        assert_eq!(restored.get_sheet("main").unwrap().cells.len(), 0);
        assert_eq!(restored.sheet_at_z("main", 0).unwrap().get_cell(Coord::new(0, 0)), None);

        let addresses: Vec<_> = restored.pending_layers.iter().map(|layer| layer.address.clone()).collect();
        for address in addresses {
            restored.accept_pending(&address).unwrap();
        }
        assert_eq!(restored.history_for_sheet("main").unwrap().max_z, 12);
        assert_eq!(
            restored.sheet_at_z("main", 12).unwrap().get_cell(Coord::new(0, 0)).unwrap().value,
            CellValue::Number(12.0)
        );
    }

    #[test]
    fn incomplete_appended_history_batch_is_rejected() {
        let base = Workbook::new("batch-wb", "Batch Updates").with_sheet(Sheet::new("main", "Main"));
        let mut bytes = serialize_workbook(&base);
        bytes.extend_from_slice(b"\n<history><layer sheet=\"main\" z=\"1\"><cell ref=\"A1\" type=\"number\">42</cell></layer>");
        assert!(matches!(deserialize_workbook(&bytes), Err(ParseError::UnexpectedEof)));
    }

    #[test]
    fn formula_boolean_cache_and_basic_grants_roundtrip() {
        let mut sheet = Sheet::new("main", "Main");
        sheet.set_cell(Cell::number(Coord::new(0, 0), 3.0));
        sheet.set_cell(Cell::formula(Coord::new(1, 0), "=A1>5"));
        sheet.set_cell(Cell::formula(Coord::new(2, 0), "=IF(B1,\"big\",\"small\")"));
        sheet.set_cell(Cell::basic(Coord::new(0, 1), "script", "LET x = 1")
            .with_basic_grants(vec!["A1".into(), "tax_rate".into()], vec!["B2".into()]));
        crate::calc::CalcEngine::recalculate_sheet(&mut sheet, None).unwrap();
        let wb = Workbook::new("w", "w").with_sheet(sheet);
        let restored = deserialize_workbook(&serialize_workbook(&wb)).unwrap();
        let restored_sheet = restored.primary_sheet().unwrap();
        assert!(matches!(restored_sheet.get_cell(Coord::new(1, 0)).unwrap().value, CellValue::Formula { cached_bool: Some(false), .. }));
        assert!(matches!(&restored_sheet.get_cell(Coord::new(2, 0)).unwrap().value, CellValue::Formula { cached_text: Some(v), .. } if v == "small"));
        let basic = restored_sheet.get_cell(Coord::new(0, 1)).unwrap();
        assert_eq!(basic.basic_reads, vec!["A1", "tax_rate"]);
        assert_eq!(basic.basic_writes, vec!["B2"]);
    }

    #[test]
    fn appended_history_is_pending_and_not_hashed() {
        let base = Workbook::new("z-wb", "Z Layers").with_sheet(Sheet::new("main", "Main"));
        let mut bytes = serialize_workbook(&base);
        bytes.extend_from_slice(
            b"\n<history><layer sheet=\"main\" z=\"1\"><cell ref=\"A1\" type=\"number\">10</cell></layer><layer sheet=\"main\" z=\"2\"><cell ref=\"A1\" type=\"number\">20</cell></layer></history>\n",
        );

        let mut restored = deserialize_workbook(&bytes).expect("History layers should parse");
        assert_eq!(restored.manifest.layers.len(), 2);
        assert_eq!(restored.pending_layers.len(), 2);
        assert_eq!(restored.manifest.active_sequence.len(), 0);
        assert!(restored.merkle_chain.nodes.is_empty());
        assert_eq!(
            restored.manifest.get_status(&crate::zlayer::LayerAddress::new(0, 0)),
            Some(crate::zlayer::LayerStatus::Pending)
        );
        assert_eq!(
            restored.manifest.get_status(&crate::zlayer::LayerAddress::new(0, 1)),
            Some(crate::zlayer::LayerStatus::Pending)
        );

        // Calling process_pending_zlayers again must not duplicate entries
        reader::process_pending_zlayers(&mut restored);
        assert_eq!(restored.manifest.layers.len(), 2);
        assert_eq!(restored.pending_layers.len(), 2);
        assert!(restored.merkle_chain.nodes.is_empty());
    }

    #[test]
    fn settings_pending_layers_and_notes_roundtrip_separately() {
        use crate::zlayer::{LayerAddress, TurnOwner, ZLayer};

        let mut wb = Workbook::new("review-wb", "Review Workspace")
            .with_sheet(Sheet::new("main", "Main"))
            .with_sheet(Sheet::new("data", "Data"));
        wb.settings.turn_owner = TurnOwner::Assistant;
        wb.settings.turn_id = 8;
        wb.settings.accept_always_sheets.push(String::from("main"));

        let accepted = ZLayer::new(
            LayerAddress::new(8, 0),
            "main",
            vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 42.0)))],
        );
        assert!(wb.receive_layer(accepted).unwrap());

        let other_sheet_address = LayerAddress::new(8, 1);
        assert!(!wb.receive_layer(ZLayer::new(
            other_sheet_address.clone(),
            "data",
            vec![(Coord::new(0, 0), Some(Cell::number(Coord::new(0, 0), 7.0)))],
        )).unwrap());
        assert_eq!(wb.pending_layers.len(), 1);
        assert_eq!(wb.manifest.active_sequence.len(), 1);
        assert_eq!(wb.accept_pending(&other_sheet_address).unwrap(), 2);
        assert!(wb.sheet_at_z("data", 1).unwrap().get_cell(Coord::new(0, 0)).is_none());
        assert_eq!(
            wb.sheet_at_z("data", 2).unwrap().get_cell(Coord::new(0, 0)).unwrap().value,
            CellValue::Number(7.0)
        );

        let note_address = LayerAddress::new(8, 2);
        wb.stage_layer(ZLayer::new(
            note_address.clone(),
            "main",
            vec![(Coord::new(1, 0), Some(Cell::text(Coord::new(1, 0), "note")))],
        )).unwrap();
        assert!(wb.keep_pending_as_note(&note_address));

        let note2_address = LayerAddress::new(8, 3);
        wb.stage_layer(ZLayer::new(
            note2_address.clone(),
            "main",
            vec![(Coord::new(4, 0), Some(Cell::text(Coord::new(4, 0), "second note")))],
        )).unwrap();
        assert!(wb.keep_pending_as_note(&note2_address));

        let pending_address = LayerAddress::new(8, 4);
        wb.stage_layer(ZLayer::new(
            pending_address.clone(),
            "main",
            vec![(Coord::new(2, 0), Some(Cell::number(Coord::new(2, 0), 10.0)))],
        )).unwrap();
        let rejected_address = LayerAddress::new(8, 5);
        wb.stage_layer(ZLayer::new(
            rejected_address.clone(),
            "main",
            vec![(Coord::new(3, 0), Some(Cell::text(Coord::new(3, 0), "discard")))],
        )).unwrap();
        assert!(wb.can_merge_down().is_err());
        assert!(wb.reject_pending(&rejected_address));
        assert_eq!(wb.manifest.get_status(&rejected_address), None);
        assert!(wb.can_merge_down().is_err());

        let mut restored = deserialize_workbook(&serialize_workbook(&wb)).unwrap();
        assert_eq!(restored.settings, wb.settings);
        assert_eq!(restored.manifest.active_sequence, wb.manifest.active_sequence);
        assert_eq!(restored.pending_layers.len(), 1);
        assert_eq!(restored.pending_layers[0].address, pending_address);
        assert_eq!(restored.kept_notes.len(), 2);
        assert_eq!(restored.kept_notes[0].address, note_address);
        assert_eq!(restored.kept_notes[1].address, note2_address);
        assert_eq!(restored.manifest.get_status(&note_address), Some(crate::zlayer::LayerStatus::Kept));
        assert!(restored.merkle_chain.nodes.is_empty());
        assert_eq!(restored.sheet_at_z("main", 1).unwrap().get_cell(Coord::new(0, 0)).unwrap().value, CellValue::Number(42.0));
        assert!(restored.sheet_at_z("main", 1).unwrap().get_cell(Coord::new(1, 0)).is_none());
        assert!(restored.sheet_at_z("data", 1).unwrap().get_cell(Coord::new(0, 0)).is_none());
        assert_eq!(
            restored.sheet_at_z("data", 2).unwrap().get_cell(Coord::new(0, 0)).unwrap().value,
            CellValue::Number(7.0)
        );
        assert!(restored.can_merge_down().is_err());
        assert!(restored.reject_pending(&pending_address));
        assert!(restored.can_merge_down().is_ok());
    }

    #[test]
    fn ai_cursor_parses_from_xml_tag_and_final_line_tag() {
        use crate::model::CursorTarget;

        assert_eq!(
            CursorTarget::parse_tag("main:3,7,2"),
            Some(CursorTarget {
                sheet: "main".into(),
                coord: Coord::new(3, 7),
                z: 2,
            })
        );
        assert_eq!(CursorTarget::parse_tag("<cursor sheet=\"main\" />"), None);

        let base = Workbook::new("cur-wb", "Cursor").with_sheet(Sheet::new("main", "Main"));
        let mut xml_bytes = serialize_workbook(&base);
        xml_bytes.extend_from_slice(b"\n<cursor sheet=\"main\" x=\"4\" y=\"9\" z=\"5\" />\n");
        let wb_xml = deserialize_workbook(&xml_bytes).unwrap();
        assert_eq!(
            wb_xml.ai_cursor,
            Some(CursorTarget {
                sheet: "main".into(),
                coord: Coord::new(4, 9),
                z: 5,
            })
        );

        let mut line_bytes = serialize_workbook(&base);
        line_bytes.extend_from_slice(b"\nmain:2,6,3\n");
        let wb_line = deserialize_workbook(&line_bytes).unwrap();
        assert_eq!(
            wb_line.ai_cursor,
            Some(CursorTarget {
                sheet: "main".into(),
                coord: Coord::new(2, 6),
                z: 3,
            })
        );
    }

    #[test]
    fn ai_cursor_ignores_coordinates_outside_u32_range() {
        let base = Workbook::new("cur-wb", "Cursor").with_sheet(Sheet::new("main", "Main"));
        let mut bytes = serialize_workbook(&base);
        bytes.extend_from_slice(b"\n<cursor sheet=\"main\" x=\"4294967296\" y=\"9\" />\n");

        assert_eq!(deserialize_workbook(&bytes).unwrap().ai_cursor, None);
    }

    #[test]
    fn repeated_lock_in_roundtrips_archived_segments_without_reusing_addresses() {
        let mut workbook = Workbook::new("lock-in", "Lock-in")
            .with_sheet(Sheet::new("main", "Main"));
        let cell = Coord::new(0, 0);
        workbook
            .record_history_layer(
                "main",
                vec![(cell, Some(crate::model::Cell::number(cell, 42.0)))],
            )
            .unwrap();
        workbook.lock_in().unwrap();
        workbook
            .record_history_layer(
                "main",
                vec![(cell, Some(crate::model::Cell::number(cell, 55.0)))],
            )
            .unwrap();
        workbook.lock_in().unwrap();

        assert_eq!(workbook.locked_in_snapshots.len(), 2);
        assert!(workbook.locked_in_snapshots.iter().all(|snapshot| {
            snapshot.workbook.locked_in_snapshots.is_empty()
        }));
        assert_eq!(
            workbook
                .locked_in_snapshots[0]
                .workbook
                .sheet_at_z("main", 1)
                .unwrap()
                .get_cell(cell)
                .unwrap()
                .value,
            CellValue::Number(42.0)
        );
        assert_eq!(
            workbook
                .locked_in_snapshots[1]
                .workbook
                .sheet_at_z("main", 1)
                .unwrap()
                .get_cell(cell)
                .unwrap()
                .value,
            CellValue::Number(55.0)
        );
        assert_eq!(workbook.next_layer_address(), LayerAddress::new(0, 2));
        assert!(workbook.sheet_at_z("main", 1).is_none());
        assert_eq!(workbook.sheets[0].get_cell(cell).unwrap().value, CellValue::Number(55.0));

        let encoded = serialize_workbook(&workbook);
        let restored = deserialize_workbook(&encoded).expect("Lock-in snapshots should parse");
        assert_eq!(restored, workbook);
    }
}
