//! Manifest system for tracking Z-layer status and provenance.
extern crate alloc;

use alloc::{string::String, vec::Vec};
use crate::zlayer::{LayerAddress, LayerStatus};

/// Manifest tracking the status of all Z-layers in a workbook
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Ordered disposition records for layers that are pending, accepted, or kept as notes.
    pub layers: Vec<ManifestEntry>,
    /// Accepted state layers, in workbook-wide composition order.
    pub active_sequence: Vec<ActiveLayer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveLayer {
    pub address: LayerAddress,
    pub sheet_id: String,
    /// The layer's position in this sheet's HistoryEngine.
    pub local_z: u32,
}

/// Entry in the manifest tracking a single Z-layer's status
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestEntry {
    pub address: LayerAddress,
    pub sheet_id: String,
    pub status: LayerStatus,
    /// Timestamp or version information for ordering
    pub timestamp: u64,
}

impl Manifest {
    pub fn new() -> Self {
        Self { 
            layers: Vec::new(),
            active_sequence: Vec::new(),
        }
    }

    /// Add a new layer to the manifest  
    pub fn add_layer(&mut self, address: LayerAddress, sheet_id: impl Into<String>, timestamp: u64) {
        let entry = ManifestEntry {
            address,
            sheet_id: sheet_id.into(),
            status: LayerStatus::Pending,
            timestamp,
        };
        self.layers.push(entry);
    }

    pub fn add_accepted_layer(
        &mut self,
        address: LayerAddress,
        sheet_id: impl Into<String>,
        local_z: u32,
        timestamp: u64,
    ) {
        let sheet_id = sheet_id.into();
        self.layers.push(ManifestEntry {
            address: address.clone(),
            sheet_id: sheet_id.clone(),
            status: LayerStatus::Accepted,
            timestamp,
        });
        self.active_sequence.push(ActiveLayer {
            address,
            sheet_id,
            local_z,
        });
    }

    /// Update the status of a specific layer
    pub fn update_status(&mut self, address: &LayerAddress, new_status: LayerStatus) -> bool {
        for entry in &mut self.layers {
            if entry.address == *address {
                entry.status = new_status;
                return true;
            }
        }
        false
    }

    /// Get the status of a specific layer  
    pub fn get_status(&self, address: &LayerAddress) -> Option<LayerStatus> {
        self.layers.iter()
            .find(|entry| entry.address == *address)
            .map(|entry| entry.status)
    }

    pub fn remove_layer(&mut self, address: &LayerAddress) -> bool {
        let Some(index) = self.layers.iter().position(|entry| entry.address == *address) else {
            return false;
        };
        self.layers.remove(index);
        true
    }

    pub fn set_timestamp(&mut self, address: &LayerAddress, timestamp: u64) -> bool {
        let Some(entry) = self.layers.iter_mut().find(|entry| entry.address == *address) else {
            return false;
        };
        entry.timestamp = timestamp;
        true
    }

    pub fn sort_by_timestamp(&mut self) {
        self.layers.sort_by_key(|entry| entry.timestamp);
    }

    pub fn next_index_for_turn(&self, turn: u32) -> u32 {
        self.layers
            .iter()
            .filter(|entry| entry.address.turn == turn)
            .map(|entry| entry.address.index)
            .max()
            .map_or(0, |index| index.saturating_add(1))
    }

    /// Get all pending layers
    pub fn get_pending_layers(&self) -> Vec<&ManifestEntry> {
        self.layers.iter()
            .filter(|entry| entry.status == LayerStatus::Pending)
            .collect()
    }

    pub fn has_pending(&self) -> bool {
        self.layers.iter().any(|entry| entry.status == LayerStatus::Pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_manifest_creation() {
        let manifest = Manifest::new();
        assert_eq!(manifest.layers.len(), 0);
        assert!(manifest.active_sequence.is_empty());
    }

    #[test]
    fn test_add_layer() {
        let mut manifest = Manifest::new();
        let address = LayerAddress::new(1, 0);
        manifest.add_layer(address.clone(), "main", 100);
        
        assert_eq!(manifest.layers.len(), 1);
        assert_eq!(manifest.layers[0].address, address);
        assert_eq!(manifest.layers[0].status, LayerStatus::Pending);
    }

    #[test]
    fn test_update_status() {
        let mut manifest = Manifest::new();
        let address = LayerAddress::new(1, 0);
        manifest.add_layer(address.clone(), "main", 100);
        
        assert!(manifest.update_status(&address, LayerStatus::Accepted));
        assert_eq!(manifest.get_status(&address), Some(LayerStatus::Accepted));
    }

    #[test]
    fn accepted_layers_are_ordered_in_the_active_sequence() {
        let mut manifest = Manifest::new();
        manifest.add_accepted_layer(LayerAddress::new(1, 0), "main", 1, 100);
        manifest.add_accepted_layer(LayerAddress::new(1, 1), "data", 1, 101);

        assert_eq!(manifest.active_sequence.len(), 2);
        assert_eq!(manifest.active_sequence[0].address, LayerAddress::new(1, 0));
        assert_eq!(manifest.active_sequence[1].address, LayerAddress::new(1, 1));
        assert_eq!(manifest.get_status(&LayerAddress::new(1, 1)), Some(LayerStatus::Accepted));
    }
}