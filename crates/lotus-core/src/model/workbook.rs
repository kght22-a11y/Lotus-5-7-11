//! Workbook container and spatial extent calculator.

#[cfg(not(feature = "std"))]
use alloc::{
    boxed::Box,
    collections::BTreeMap,
    format,
    string::String,
    string::ToString,
    vec,
    vec::Vec,
};
#[cfg(feature = "std")]
use std::collections::BTreeMap;

use super::{
    cell::{Cell, CellValue},
    coord::Coord,
    sheet::Sheet,
    toc::{TableOfContents, TocEntry},
};
use crate::zlayer::{LayerAddress, LayerStatus, Manifest, MerkleChain, TurnOwner, WorkbookSettings, ZLayer};
use crate::{
    calc::ast::Expr,
    calc::CalcEngine,
    doc::{
        BrokenDocCellRef, BrokenDocRef, BrokenSectionRef, DanglingFormulaRef,
        Document, DocumentRefStatus, OrphanReport,
    },
    history::HistoryEngine,
};

/// Target sheet, grid coordinate, and Z-layer parsed from an AI `<cursor />` or `sheet:X,Y,Z` tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorTarget {
    pub sheet: String,
    pub coord: Coord,
    pub z: u32,
}

impl CursorTarget {
    /// Parse a `sheet:X,Y,Z` tag (e.g. `main:2,4,5`).
    pub fn parse_tag(line: &str) -> Option<Self> {
        let trimmed = line.trim();
        let (sheet, rest) = trimmed.split_once(':')?;
        let sheet = sheet.trim();
        if sheet.is_empty() || sheet.starts_with('<') {
            return None;
        }
        let mut parts = rest.split(',').map(str::trim);
        let x: u32 = parts.next()?.parse().ok()?;
        let y: u32 = parts.next()?.parse().ok()?;
        let z: u32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            sheet: sheet.to_string(),
            coord: Coord::new(x, y),
            z,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkbookCheckpoint {
    /// Number of accepted workbook-wide layers represented by this snapshot.
    pub active_z: u32,
    /// Fully composed sheets at `active_z`; source history remains intact.
    pub sheets: Vec<Sheet>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LockedInSnapshot {
    /// Active Z position immediately before this segment became a base.
    pub locked_at_z: u32,
    /// The prior base and its active layers, retained for browsing.
    pub workbook: Box<Workbook>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workbook {
    pub id: String,
    pub title: String,
    pub calc_mode: String,
    pub sheets: Vec<Sheet>,
    pub documents: Vec<Document>,
    /// Historical cell overlays, keyed by worksheet ID. The base sheets are Z=0.
    pub history: BTreeMap<String, HistoryEngine>,
    /// Derived snapshots. They are stored for explicit checkpoints but are not
    /// used as a load shortcut until their integrity can be validated.
    pub checkpoints: Vec<WorkbookCheckpoint>,
    /// Prior active segments retained after lock-in; not part of current composition.
    pub locked_in_snapshots: Vec<LockedInSnapshot>,
    /// Ordered layer dispositions and the active composition sequence.
    pub manifest: Manifest,
    /// Pending updates, kept separate from active worksheet state.
    pub pending_layers: Vec<ZLayer>,
    /// Rejected updates retained as ordered, non-referenceable notes.
    pub kept_notes: Vec<ZLayer>,
    /// Turn ownership and review preferences, outside the base sheets.
    pub settings: WorkbookSettings,
    /// Reserved for secure accepted-layer provenance. No hashes are generated until
    /// a secure implementation and entropy provider are available.
    pub merkle_chain: MerkleChain,
    /// Optional AI cursor focus target parsed from `<cursor />` or final-line `sheet:X,Y,Z`.
    pub ai_cursor: Option<CursorTarget>,
}

impl Workbook {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            calc_mode: "auto".into(),
            sheets: Vec::new(),
            documents: Vec::new(),
            history: BTreeMap::new(),
            checkpoints: Vec::new(),
            locked_in_snapshots: Vec::new(),
            manifest: Manifest::new(),
            pending_layers: Vec::new(),
            kept_notes: Vec::new(),
            settings: WorkbookSettings::default(),
            merkle_chain: MerkleChain::new(),
            ai_cursor: None,
        }
    }

    pub fn with_document(mut self, doc: Document) -> Self {
        self.documents.push(doc);
        self
    }

    pub fn get_document(&self, id: &str) -> Option<&Document> {
        self.documents.iter().find(|d| d.id == id)
    }

    /// Documents explicitly linked from a cell, resolving each target's document ID.
    pub fn documents_linked_from_cell(&self, sheet_id: &str, coord: Coord) -> Vec<&Document> {
        self.documents_linked_from_cell_at_z(sheet_id, coord, 0)
    }

    /// Resolves the first `document_refs` entry on `(sheet_id, coord)` into `(title, rendered_body)`.
    /// Returns `None` if the cell has no document links, or `Some(Err(target))` if the link is broken.
    pub fn resolve_document_preview(&self, sheet_id: &str, coord: Coord) -> Option<Result<(String, String), String>> {
        let sheet = self.get_sheet(sheet_id)?;
        let cell = sheet.get_cell(coord)?;
        let target = cell.document_refs.first()?;
        let (doc_id, fragment) = match target.split_once('#') {
            Some((id, frag)) => (id.trim(), Some(frag.trim())),
            None => (target.trim(), None),
        };
        let Some(doc) = self.get_document(doc_id) else {
            return Some(Err(target.clone()));
        };
        let rendered = match fragment {
            Some(frag) => match doc.render_section(frag, sheet, Some(self)) {
                Some(section) => section,
                None => return Some(Err(target.clone())),
            },
            None => doc.render_live(sheet, Some(self)),
        };
        Some(Ok((format!("{} ({})", doc.title, target), rendered)))
    }

    pub fn documents_linked_from_cell_at_z(&self, sheet_id: &str, coord: Coord, z: u32) -> Vec<&Document> {
        let Some(sheet) = self.sheet_at_z(sheet_id, z) else { return Vec::new() };
        let Some(cell) = sheet.get_cell(coord) else {
            return Vec::new();
        };
        self.documents.iter().filter(|document| {
            cell.document_refs.iter().any(|target| document_ref_id(target) == document.id)
        }).collect()
    }

    /// Documents whose explicit live-cell templates refer to this cell by A1 coordinate or name.
    pub fn documents_referencing_cell(&self, sheet_id: &str, coord: Coord) -> Vec<&Document> {
        self.documents_referencing_cell_at_z(sheet_id, coord, 0)
    }

    pub fn documents_referencing_cell_at_z(&self, sheet_id: &str, coord: Coord, z: u32) -> Vec<&Document> {
        let Some(sheet) = self.sheet_at_z(sheet_id, z) else { return Vec::new() };
        let Some(cell) = sheet.get_cell(coord) else {
            return Vec::new();
        };
        let default_sheet_id = self.primary_sheet().map(|sheet| sheet.id.as_str()).unwrap_or("");
        self.documents.iter()
            .filter(|document| document.references_cell(cell, sheet_id, default_sheet_id))
            .collect()
    }

    /// Validate an outgoing document reference (e.g. "briefing" or "briefing#inputs"):
    /// - Checks whether the document ID exists.
    /// - If a section fragment is present, verifies that the document contains a matching heading.
    pub fn validate_document_ref(&self, target: &str) -> DocumentRefStatus {
        let (doc_id, fragment) = match target.split_once('#') {
            Some((id, frag)) => (id.trim(), Some(frag.trim())),
            None => (target.trim(), None),
        };
        let Some(doc) = self.get_document(doc_id) else {
            return DocumentRefStatus::UnresolvedDocument;
        };
        if let Some(frag) = fragment {
            if frag.is_empty() {
                DocumentRefStatus::Valid
            } else if let Some(heading) = doc.find_section(frag) {
                DocumentRefStatus::ValidWithSection(heading.title)
            } else {
                DocumentRefStatus::UnresolvedSection(frag.to_string())
            }
        } else {
            DocumentRefStatus::Valid
        }
    }

    /// Audit the workbook for orphaned entities and broken references across:
    /// 1. Outgoing cell document references pointing to missing documents or missing section anchors.
    /// 2. Document-embedded live cell templates (`{{cell:...}}`) pointing to missing sheets or missing cells.
    /// 3. Embedded documents with zero incoming cell references.
    /// 4. Formula cells with dangling dependencies on non-existent or empty cells.
    pub fn check_orphans(&self) -> OrphanReport {
        let mut report = OrphanReport::default();

        // 1. Broken cell -> document references
        for sheet in &self.sheets {
            for cell in sheet.cells.values() {
                for target in &cell.document_refs {
                    match self.validate_document_ref(target) {
                        DocumentRefStatus::UnresolvedDocument => {
                            let doc_id = target.split_once('#').map_or(target.as_str(), |(id, _)| id);
                            report.broken_document_refs.push(BrokenDocRef {
                                sheet_id: sheet.id.clone(),
                                coord: cell.coord,
                                cell_name: cell.name.clone(),
                                target: target.clone(),
                                reason: format!("Document '{}' not found", doc_id),
                            });
                        }
                        DocumentRefStatus::UnresolvedSection(frag) => {
                            let doc_id = target.split_once('#').map_or(target.as_str(), |(id, _)| id);
                            report.broken_section_refs.push(BrokenSectionRef {
                                sheet_id: sheet.id.clone(),
                                coord: cell.coord,
                                cell_name: cell.name.clone(),
                                document_id: doc_id.to_string(),
                                section_anchor: frag,
                                target: target.clone(),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }

        // 2. Broken document -> cell references
        let default_sheet_id = self.primary_sheet().map(|s| s.id.as_str()).unwrap_or("");
        for doc in &self.documents {
            for target in doc.referenced_cells() {
                let (sheet_id, cell_ref) = target.split_once('!')
                    .unwrap_or((default_sheet_id, target.as_str()));
                let Some(sheet) = self.get_sheet(sheet_id) else {
                    report.broken_document_cell_refs.push(BrokenDocCellRef {
                        document_id: doc.id.clone(),
                        target: target.clone(),
                        reason: format!("Worksheet '{}' not found", sheet_id),
                    });
                    continue;
                };
                let found = if let Some(coord) = Coord::parse_a1(cell_ref) {
                    sheet.get_cell(coord).is_some()
                } else {
                    sheet.cells.values().any(|c| c.name.as_deref() == Some(cell_ref))
                };
                if !found {
                    report.broken_document_cell_refs.push(BrokenDocCellRef {
                        document_id: doc.id.clone(),
                        target: target.clone(),
                        reason: format!("Cell '{}' not found on sheet '{}'", cell_ref, sheet_id),
                    });
                }
            }
        }

        // 3. Unreferenced documents (documents not referenced by any cell's document_refs)
        for doc in &self.documents {
            let is_referenced = self.sheets.iter().any(|sheet| {
                sheet.cells.values().any(|cell| {
                    cell.document_refs.iter().any(|target| {
                        document_ref_id(target) == doc.id
                    })
                })
            });
            if !is_referenced {
                report.unreferenced_documents.push(doc.id.clone());
            }
        }

        // 4. Dangling formula dependencies
        for sheet in &self.sheets {
            for cell in sheet.cells.values() {
                if let CellValue::Formula { expr, .. } = &cell.value {
                    if let Ok(ast) = crate::calc::Parser::parse_str(expr) {
                        let mut raw_targets = Vec::new();
                        collect_raw_formula_targets(&ast, &mut raw_targets);
                        for raw_target in raw_targets {
                            match raw_target {
                                RawFormulaTarget::Coord(coord) => {
                                    if sheet.get_cell(coord).is_none() {
                                        report.dangling_formula_refs.push(DanglingFormulaRef {
                                            sheet_id: sheet.id.clone(),
                                            coord: cell.coord,
                                            formula_name: cell.name.clone(),
                                            target: format!("{}", coord),
                                        });
                                    }
                                }
                                RawFormulaTarget::Name(name) => {
                                    if !sheet.cells.values().any(|c| c.name.as_deref() == Some(&name)) {
                                        report.dangling_formula_refs.push(DanglingFormulaRef {
                                            sheet_id: sheet.id.clone(),
                                            coord: cell.coord,
                                            formula_name: cell.name.clone(),
                                            target: name,
                                        });
                                    }
                                }
                                RawFormulaTarget::Range(tl, br) => {
                                    let mut any_cell_found = false;
                                    for col in tl.col..=br.col {
                                        for row in tl.row..=br.row {
                                            if sheet.get_cell(Coord::new(col, row)).is_some() {
                                                any_cell_found = true;
                                                break;
                                            }
                                        }
                                        if any_cell_found {
                                            break;
                                        }
                                    }
                                    if !any_cell_found {
                                        report.dangling_formula_refs.push(DanglingFormulaRef {
                                            sheet_id: sheet.id.clone(),
                                            coord: cell.coord,
                                            formula_name: cell.name.clone(),
                                            target: format!("{}:{}", tl, br),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        report
    }

    pub fn with_sheet(mut self, sheet: Sheet) -> Self {
        self.sheets.push(sheet);
        self
    }

    pub fn primary_sheet(&self) -> Option<&Sheet> {
        self.sheets.first()
    }

    pub fn primary_sheet_mut(&mut self) -> Option<&mut Sheet> {
        self.sheets.first_mut()
    }

    pub fn get_sheet(&self, id: &str) -> Option<&Sheet> {
        self.sheets.iter().find(|s| s.id == id)
    }

    pub fn get_sheet_mut(&mut self, id: &str) -> Option<&mut Sheet> {
        self.sheets.iter_mut().find(|s| s.id == id)
    }

    pub fn history_for_sheet(&self, id: &str) -> Option<&HistoryEngine> {
        self.history.get(id)
    }

    /// Compose a worksheet at Z=0 (the base) or at a workbook-wide active Z position.
    pub fn sheet_at_z(&self, id: &str, z: u32) -> Option<Sheet> {
        let base = self.get_sheet(id)?;
        if z as usize > self.manifest.active_sequence.len() {
            return None;
        }
        let local_z = self
            .manifest
            .active_sequence
            .iter()
            .take(z as usize)
            .filter(|layer| layer.sheet_id == id)
            .map(|layer| layer.local_z)
            .last()
            .unwrap_or(0);
        let mut composed = match self.history.get(id) {
            Some(history) => history.composite_at_z(base, local_z),
            None => base.clone(),
        };
        composed.name = base.name.clone();
        composed.col_widths = base.col_widths.clone();
        composed.row_heights = base.row_heights.clone();
        composed.default_col_width = base.default_col_width;
        composed.default_row_height = base.default_row_height;
        Some(composed)
    }

    /// Capture the current composed state while retaining every accepted layer.
    pub fn create_checkpoint(&mut self) -> Result<u32, String> {
        self.can_merge_down().map_err(String::from)?;
        let active_z = u32::try_from(self.manifest.active_sequence.len())
            .map_err(|_| String::from("Active sequence is too long to checkpoint"))?;
        let sheets = self.current_composed_sheets(active_z)?;
        self.checkpoints.retain(|checkpoint| checkpoint.active_z != active_z);
        self.checkpoints.push(WorkbookCheckpoint { active_z, sheets });
        Ok(active_z)
    }

    /// Build an in-memory, history-free workbook at the current composed state.
    /// The source workbook is unchanged; persistence as a separate file is a UI concern.
    pub fn fresh_book_snapshot(&self) -> Result<Self, String> {
        self.can_merge_down().map_err(String::from)?;
        if !self.kept_notes.is_empty() {
            return Err(String::from(
                "Fresh book is blocked while kept notes need a disposition",
            ));
        }
        let active_z = u32::try_from(self.manifest.active_sequence.len())
            .map_err(|_| String::from("Active sequence is too long to create a fresh book"))?;
        let sheets = self.current_composed_sheets(active_z)?;

        let mut fresh = Self::new(self.id.clone(), self.title.clone());
        fresh.calc_mode = self.calc_mode.clone();
        fresh.sheets = sheets;
        fresh.documents = self.documents.clone();
        fresh.settings = self.settings.clone();
        fresh.ai_cursor = self.ai_cursor.clone();
        Ok(fresh)
    }

    /// Fold the active state into a new base while archiving, not deleting, prior layers.
    pub fn lock_in(&mut self) -> Result<u32, String> {
        self.can_merge_down().map_err(String::from)?;
        let locked_at_z = u32::try_from(self.manifest.active_sequence.len())
            .map_err(|_| String::from("Active sequence is too long to lock in"))?;
        if locked_at_z == 0 {
            return Err(String::from("There are no active layers to lock in"));
        }
        let new_base = self.current_composed_sheets(locked_at_z)?;

        let mut archived = self.clone();
        archived.locked_in_snapshots.clear();
        self.locked_in_snapshots.push(LockedInSnapshot {
            locked_at_z,
            workbook: Box::new(archived),
        });

        self.sheets = new_base;
        self.history.clear();
        self.checkpoints.clear();
        self.manifest.active_sequence.clear();
        for entry in &mut self.manifest.layers {
            if entry.status == LayerStatus::Accepted {
                entry.status = LayerStatus::LockedIn;
            }
        }
        if let Some(cursor) = &mut self.ai_cursor {
            cursor.z = 0;
        }
        Ok(locked_at_z)
    }

    /// Browse a retained pre-lock-in segment without making it part of current composition.
    pub fn sheet_at_locked_in_z(
        &self,
        snapshot_index: usize,
        sheet_id: &str,
        z: u32,
    ) -> Option<Sheet> {
        self.locked_in_snapshots
            .get(snapshot_index)?
            .workbook
            .sheet_at_z(sheet_id, z)
    }

    fn current_composed_sheets(&self, active_z: u32) -> Result<Vec<Sheet>, String> {
        let sheets = self
            .sheets
            .iter()
            .map(|sheet| {
                self.sheet_at_z(&sheet.id, active_z)
                    .ok_or_else(|| String::from("Could not compose sheets for merge-down"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut composed = self.clone();
        composed.sheets = sheets;
        CalcEngine::recalculate_workbook(&mut composed)
            .map_err(|error| format!("Could not recalculate formulas for merge-down: {}", error))?;
        Ok(composed.sheets)
    }

    /// Record an already-approved state change as the next active layer.
    pub fn record_history_layer(
        &mut self,
        sheet_id: &str,
        changes: Vec<(Coord, Option<Cell>)>,
    ) -> Result<u32, &'static str> {
        let address = self.next_layer_address();
        self.add_accepted_layer(sheet_id, address, changes)
    }

    fn add_accepted_layer(
        &mut self,
        sheet_id: &str,
        address: LayerAddress,
        changes: Vec<(Coord, Option<Cell>)>,
    ) -> Result<u32, &'static str> {
        if self.get_sheet(sheet_id).is_none() {
            return Err("Sheet not found");
        }
        if self.manifest.get_status(&address).is_some() {
            return Err("Layer address already exists");
        }
        let history = self.history.entry(sheet_id.into()).or_insert_with(HistoryEngine::new);
        let local_z = history.record_layer(changes)?;
        let sequence_timestamp = self.manifest.layers.len() as u64;
        self.manifest.add_accepted_layer(address, sheet_id, local_z, sequence_timestamp);
        Ok(self.manifest.active_sequence.len() as u32)
    }

    pub(crate) fn insert_accepted_layer(
        &mut self,
        sheet_id: &str,
        address: LayerAddress,
        local_z: u32,
        changes: Vec<(Coord, Option<Cell>)>,
    ) -> Result<(), &'static str> {
        if self.get_sheet(sheet_id).is_none() {
            return Err("Sheet not found");
        }
        if self.manifest.get_status(&address).is_some() {
            return Err("Layer address already exists");
        }
        let history = self.history.entry(sheet_id.into()).or_insert_with(HistoryEngine::new);
        history.insert_layer(local_z, changes)?;
        let sequence_timestamp = self.manifest.layers.len() as u64;
        self.manifest.add_accepted_layer(address, sheet_id, local_z, sequence_timestamp);
        Ok(())
    }

    pub fn next_layer_address(&self) -> LayerAddress {
        LayerAddress::new(
            self.settings.turn_id,
            self.manifest.next_index_for_turn(self.settings.turn_id),
        )
    }

    pub fn stage_layer(&mut self, layer: ZLayer) -> Result<(), &'static str> {
        if self.get_sheet(&layer.sheet_id).is_none() {
            return Err("Sheet not found");
        }
        let mut validator = HistoryEngine::new();
        validator.insert_layer(1, layer.content.clone())?;
        if self.manifest.get_status(&layer.address).is_some() {
            return Err("Layer address already exists");
        }
        if self.pending_layers.iter().any(|pending| pending.address == layer.address)
            || self.kept_notes.iter().any(|note| note.address == layer.address)
        {
            return Err("Layer address already exists");
        }
        let timestamp = self.manifest.layers.len() as u64;
        self.manifest.add_layer(layer.address.clone(), layer.sheet_id.clone(), timestamp);
        self.pending_layers.push(layer);
        Ok(())
    }

    /// Receive an external update, auto-accepting only when this sheet has a standing grant.
    pub fn receive_layer(&mut self, layer: ZLayer) -> Result<bool, &'static str> {
        let auto_accept = self.settings.accept_always_sheets.iter().any(|id| id == &layer.sheet_id);
        let address = layer.address.clone();
        self.stage_layer(layer)?;
        if auto_accept {
            self.accept_pending(&address)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn accept_pending(&mut self, address: &LayerAddress) -> Result<u32, &'static str> {
        if self.manifest.get_status(address) != Some(LayerStatus::Pending) {
            return Err("Pending layer not found");
        }
        let index = self.pending_layers.iter()
            .position(|layer| layer.address == *address)
            .ok_or("Pending layer not found")?;
        let layer = self.pending_layers[index].clone();
        let local_z = match self.history.get(&layer.sheet_id).map(|history| history.max_z) {
            Some(max_z) => max_z.checked_add(1).ok_or("History Z axis is exhausted")?,
            None => 1,
        };
        let history = self.history.entry(layer.sheet_id.clone()).or_insert_with(HistoryEngine::new);
        history.insert_layer(local_z, layer.content.clone())?;
        self.pending_layers.remove(index);
        if !self.manifest.update_status(address, LayerStatus::Accepted) {
            return Err("Pending layer manifest entry not found");
        }
        self.manifest.active_sequence.push(crate::zlayer::manifest::ActiveLayer {
            address: address.clone(),
            sheet_id: layer.sheet_id,
            local_z,
        });
        Ok(self.manifest.active_sequence.len() as u32)
    }

    pub fn accept_pending_for_sheet(&mut self, sheet_id: &str) -> Result<usize, &'static str> {
        let addresses: Vec<_> = self.pending_layers.iter()
            .filter(|layer| layer.sheet_id == sheet_id)
            .map(|layer| layer.address.clone())
            .collect();
        for address in &addresses {
            self.accept_pending(address)?;
        }
        Ok(addresses.len())
    }

    /// A plain rejection is deliberately unrecorded and leaves no manifest entry.
    pub fn reject_pending(&mut self, address: &LayerAddress) -> bool {
        if self.manifest.get_status(address) != Some(LayerStatus::Pending) {
            return false;
        }
        let Some(index) = self.pending_layers.iter()
            .position(|layer| layer.address == *address)
        else {
            return false;
        };
        self.pending_layers.remove(index);
        self.manifest.remove_layer(address);
        true
    }

    pub fn keep_pending_as_note(&mut self, address: &LayerAddress) -> bool {
        if self.manifest.get_status(address) != Some(LayerStatus::Pending) {
            return false;
        }
        let Some(index) = self.pending_layers.iter()
            .position(|layer| layer.address == *address)
        else {
            return false;
        };
        let mut layer = self.pending_layers[index].clone();
        layer.status = LayerStatus::Kept;
        if !self.manifest.update_status(address, LayerStatus::Kept) {
            return false;
        }
        self.pending_layers.remove(index);
        self.kept_notes.push(layer);
        true
    }

    pub(crate) fn restore_kept_note(&mut self, mut layer: ZLayer) -> Result<(), &'static str> {
        if self.get_sheet(&layer.sheet_id).is_none() {
            return Err("Sheet not found");
        }
        if self.manifest.get_status(&layer.address).is_some() {
            return Err("Layer address already exists");
        }
        layer.status = LayerStatus::Kept;
        let timestamp = self.manifest.layers.len() as u64;
        self.manifest.add_layer(layer.address.clone(), layer.sheet_id.clone(), timestamp);
        self.manifest.update_status(&layer.address, LayerStatus::Kept);
        self.kept_notes.push(layer);
        Ok(())
    }

    pub fn toggle_accept_always_for_sheet(&mut self, sheet_id: &str) -> bool {
        if let Some(index) = self.settings.accept_always_sheets.iter().position(|id| id == sheet_id) {
            self.settings.accept_always_sheets.remove(index);
            false
        } else {
            self.settings.accept_always_sheets.push(sheet_id.into());
            true
        }
    }

    pub fn handoff_turn(&mut self) -> Result<(), &'static str> {
        self.settings.turn_id = self.settings.turn_id.checked_add(1).ok_or("Turn counter is exhausted")?;
        self.settings.turn_owner = match self.settings.turn_owner {
            TurnOwner::Human => TurnOwner::Assistant,
            TurnOwner::Assistant => TurnOwner::Human,
        };
        Ok(())
    }

    pub fn has_pending_layers(&self) -> bool {
        !self.pending_layers.is_empty()
    }

    /// Shared guard for all merge-down operations.
    pub fn can_merge_down(&self) -> Result<(), &'static str> {
        if self.has_pending_layers() {
            Err("Review or discard pending layers before merging down")
        } else {
            Ok(())
        }
    }

    pub(crate) fn ensure_history_provenance(&mut self) {
        // Legacy histories are considered accepted state, but their existing
        // placeholder hashes are intentionally not regenerated or extended.
        let missing: Vec<_> = self.history.iter()
            .flat_map(|(sheet_id, history)| history.layers.keys().map(move |&local_z| (sheet_id.clone(), local_z)))
            .filter(|(sheet_id, local_z)| !self.manifest.active_sequence.iter().any(|active| {
                active.sheet_id == *sheet_id && active.local_z == *local_z
            }))
            .collect();
        for (sheet_id, local_z) in missing {
            let address = self.next_layer_address();
            let timestamp = self.manifest.layers.len() as u64;
            self.manifest.add_accepted_layer(address, sheet_id, local_z, timestamp);
        }
    }

    /// Dynamically computes the Table of Contents (TOC) anchored at (maxX + 1, maxY + 1).
    pub fn compute_toc(&self) -> TableOfContents {
        let mut max_col = 0;
        let mut max_row = 0;
        let mut has_cells = false;
        let mut entries = Vec::new();

        for sheet in &self.sheets {
            if let Some((scol, srow)) = sheet.active_grid_bounds() {
                has_cells = true;
                if scol > max_col {
                    max_col = scol;
                }
                if srow > max_row {
                    max_row = srow;
                }
            }

            for cell in sheet.cells.values() {
                if let Some(ref name) = cell.name {
                    let (type_name, byte_size) = match &cell.value {
                        CellValue::Blob { bytes } => ("blob", bytes.len()),
                        CellValue::Basic { source } => ("basic", source.len()),
                        CellValue::Formula { expr, .. } => ("formula", expr.len()),
                        CellValue::Text(t) => ("text", t.len()),
                        CellValue::Number(_) => ("number", 8),
                        CellValue::Boolean(_) => ("boolean", 1),
                        CellValue::Empty => ("empty", 0),
                        CellValue::Error(e) => ("error", e.len()),
                    };

                    entries.push(TocEntry {
                        sheet_id: sheet.id.clone(),
                        coord: cell.coord,
                        name: name.clone(),
                        type_name: String::from(type_name),
                        byte_size,
                    });
                }
            }
        }

        let (toc_col, toc_row) = if has_cells {
            (max_col + 1, max_row + 1)
        } else {
            (0, 0)
        };

        TableOfContents {
            pos: Coord::new(toc_col, toc_row),
            extent_col: max_col,
            extent_row: max_row,
            entries,
        }
    }

    /// Eject a named cell as an exact byte slice.
    pub fn eject_cell(&self, name: &str) -> Option<&[u8]> {
        for doc in &self.documents {
            if doc.id == name {
                return Some(doc.body.as_bytes());
            }
        }

        for sheet in &self.sheets {
            for cell in sheet.cells.values() {
                if cell.name.as_deref() == Some(name) {
                    return match &cell.value {
                        CellValue::Blob { bytes } => Some(bytes.as_slice()),
                        CellValue::Basic { source } => Some(source.as_bytes()),
                        CellValue::Text(t) => Some(t.as_bytes()),
                        _ => None,
                    };
                }
            }
        }
        None
    }

    /// Import a raw byte sequence into a named cell at the given coordinate.
    pub fn import_blob(
        &mut self,
        sheet_idx: usize,
        coord: Coord,
        name: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<(), &'static str> {
        let sheet = self.sheets.get_mut(sheet_idx).ok_or("Sheet not found")?;
        sheet.set_cell(Cell::blob(coord, name, bytes));
        Ok(())
    }
}

enum RawFormulaTarget {
    Coord(Coord),
    Name(String),
    Range(Coord, Coord),
}

fn collect_raw_formula_targets(expr: &Expr, targets: &mut Vec<RawFormulaTarget>) {
    match expr {
        Expr::CellRef(c) => targets.push(RawFormulaTarget::Coord(*c)),
        Expr::NamedRef(name) => targets.push(RawFormulaTarget::Name(name.clone())),
        Expr::RangeRef { top_left, bottom_right } => {
            targets.push(RawFormulaTarget::Range(*top_left, *bottom_right));
        }
        Expr::Unary { expr, .. } => collect_raw_formula_targets(expr, targets),
        Expr::Binary { left, right, .. } => {
            collect_raw_formula_targets(left, targets);
            collect_raw_formula_targets(right, targets);
        }
        Expr::FunctionCall { args, .. } => {
            for arg in args {
                collect_raw_formula_targets(arg, targets);
            }
        }
        _ => {}
    }
}

fn document_ref_id(target: &str) -> &str {
    target.split_once('#').map_or(target, |(document_id, _)| document_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_document_ref_validation() {
        let doc = Document::new(
            "spec",
            "Specifications",
            "# Overview\nIntro.\n\n## Section One\nDetails.",
        );
        let wb = Workbook::new("w1", "Test").with_document(doc);

        assert_eq!(wb.validate_document_ref("spec"), DocumentRefStatus::Valid);
        assert_eq!(
            wb.validate_document_ref("spec#section-one"),
            DocumentRefStatus::ValidWithSection("Section One".into())
        );
        assert_eq!(
            wb.validate_document_ref("spec#Section One"),
            DocumentRefStatus::ValidWithSection("Section One".into())
        );
        assert_eq!(
            wb.validate_document_ref("spec#missing"),
            DocumentRefStatus::UnresolvedSection("missing".into())
        );
        assert_eq!(
            wb.validate_document_ref("unknown_doc#overview"),
            DocumentRefStatus::UnresolvedDocument
        );
    }

    #[test]
    fn test_orphan_check_identifies_broken_refs() {
        let mut sheet = Sheet::new("main", "Main");
        // A1 links to a non-existent document
        sheet.set_cell(
            Cell::number(Coord::new(0, 0), 10.0)
                .with_name("rev")
                .with_document_refs(vec!["missing_doc".into(), "briefing#missing_section".into()]),
        );
        // A2 has formula referencing nonexistent cell Z99
        sheet.set_cell(Cell::formula(Coord::new(0, 1), "=Z99 + 5"));

        // Document referencing nonexistent cell A50
        let doc = Document::new("briefing", "Briefing", "# Title\n{{cell:A50}}");
        // Unreferenced document
        let unref_doc = Document::new("notes", "Notes", "# Notes\nSome notes");

        let wb = Workbook::new("w1", "Test")
            .with_sheet(sheet)
            .with_document(doc)
            .with_document(unref_doc);

        let report = wb.check_orphans();
        assert_eq!(report.broken_document_refs.len(), 1);
        assert_eq!(report.broken_document_refs[0].target, "missing_doc");

        assert_eq!(report.broken_section_refs.len(), 1);
        assert_eq!(report.broken_section_refs[0].section_anchor, "missing_section");

        assert_eq!(report.broken_document_cell_refs.len(), 1);
        assert_eq!(report.broken_document_cell_refs[0].target, "A50");

        assert_eq!(report.unreferenced_documents, vec!["notes"]);
        assert_eq!(report.dangling_formula_refs.len(), 1);
        assert_eq!(report.dangling_formula_refs[0].target, "Z99");
    }
}
