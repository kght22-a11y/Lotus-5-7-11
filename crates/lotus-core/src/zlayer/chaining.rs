//! Merkle chaining implementation for Z-layer provenance tracking.
extern crate alloc;

use alloc::vec::Vec;

/// 256-bit hash expected from the future secure chain implementation.
pub type Hash = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainError {
    SecureImplementationUnavailable,
}

/// Merkle-chain storage. Adding and verifying nodes remain disabled until a
/// secure hash implementation and host-provided entropy source are available.
#[derive(Debug, Clone, PartialEq)]
pub struct MerkleChain {
    /// Root of the chain 
    pub root_hash: Hash,
    /// List of all nodes in the chain (layers with their hashes)  
    pub nodes: Vec<ChainNode>,
}

/// Individual node in the merkle chain
#[derive(Debug, Clone, PartialEq)]
pub struct ChainNode {
    pub address: crate::zlayer::LayerAddress,
    pub hash: Hash,
    pub salt: [u8; 16],
    /// Parent node's hash (for building chain)
    pub parent_hash: Option<Hash>,
}

impl MerkleChain {
    pub fn new() -> Self {
        Self {
            root_hash: [0; 32],
            nodes: Vec::new(),
        }
    }

    pub fn add_layer(
        &mut self,
        _address: &crate::zlayer::LayerAddress,
    ) -> Result<Hash, ChainError> {
        Err(ChainError::SecureImplementationUnavailable)
    }

    /// Verification is unavailable until accepted layers can be securely hashed.
    pub fn verify_node(&self, address: &crate::zlayer::LayerAddress) -> Option<bool> {
        self.nodes.iter()
            .find(|node| &node.address == address)
            .map(|_| false)
    }

    /// Get the current chain head (latest node)  
    pub fn get_chain_head(&self) -> Option<&ChainNode> {
        self.nodes.last()
    }

    /// An empty chain is the only valid state while secure hashing is disabled.
    pub fn is_valid(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// Tombstone types for Z-layer deletion
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TombstoneType {
    /// Soft tombstone - data still exists but is marked as unused 
    Soft,
    /// Hard tombstone - data overwritten in place  
    Hard,
}

impl TombstoneType {
    pub fn is_hard(&self) -> bool {
        matches!(self, TombstoneType::Hard)
    }
}

/// No fallback salt is generated; callers must wait for a secure host entropy source.
pub fn generate_salt() -> Result<[u8; 16], ChainError> {
    Err(ChainError::SecureImplementationUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_merkle_chain_creation() {
        let chain = MerkleChain::new();
        assert_eq!(chain.nodes.len(), 0);
    }

    #[test]
    fn add_layer_is_explicitly_disabled_without_secure_support() {
        let mut chain = MerkleChain::new();
        let address = crate::zlayer::LayerAddress::new(1, 0);
        
        assert_eq!(chain.add_layer(&address), Err(ChainError::SecureImplementationUnavailable));
        assert!(chain.nodes.is_empty());
    }

    #[test]
    fn verify_node_does_not_claim_placeholder_integrity() {
        let chain = MerkleChain::new();
        let address = crate::zlayer::LayerAddress::new(1, 0);
        
        assert_eq!(chain.verify_node(&address), None);
        assert!(chain.is_valid());
    }

    #[test]
    fn salt_generation_is_disabled_without_host_entropy() {
        assert_eq!(generate_salt(), Err(ChainError::SecureImplementationUnavailable));
    }
}