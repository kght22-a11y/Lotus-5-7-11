//! Z-layer management system for AI integration.
extern crate alloc;

pub mod manifest;
pub mod chaining;

pub use manifest::{ActiveLayer, Manifest};
pub use chaining::MerkleChain;

use alloc::{string::String, vec::Vec};
use crate::model::coord::Coord;

/// Z-layer identifier with turn and index for addressing
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LayerAddress {
    pub turn: u32,
    pub index: u32,
}

impl LayerAddress {
    pub fn new(turn: u32, index: u32) -> Self {
        Self { turn, index }
    }
}

/// Status of a Z-layer in the manifest
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LayerStatus {
    /// Layer is pending review (not yet accepted/rejected)
    Pending,
    /// Layer was accepted and applied to workbook  
    Accepted,
    /// Layer remains in provenance but was folded into a non-switchable base.
    LockedIn,
    /// Layer was kept as a note outside workbook state.
    Kept,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOwner {
    Human,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkbookSettings {
    pub turn_owner: TurnOwner,
    pub turn_id: u32,
    pub accept_always_sheets: Vec<String>,
}

impl Default for WorkbookSettings {
    fn default() -> Self {
        Self {
            turn_owner: TurnOwner::Human,
            turn_id: 0,
            accept_always_sheets: Vec::new(),
        }
    }
}

/// A state-changing layer awaiting review or kept separately as a note.
#[derive(Debug, Clone, PartialEq)]
pub struct ZLayer {
    pub address: LayerAddress,
    pub sheet_id: String,
    pub content: Vec<(Coord, Option<crate::model::cell::Cell>)>,
    pub status: LayerStatus,
}

impl ZLayer {
    pub fn new(
        address: LayerAddress,
        sheet_id: impl Into<String>,
        content: Vec<(Coord, Option<crate::model::cell::Cell>)>,
    ) -> Self {
        Self {
            address,
            sheet_id: sheet_id.into(),
            content,
            status: LayerStatus::Pending,
        }
    }
}