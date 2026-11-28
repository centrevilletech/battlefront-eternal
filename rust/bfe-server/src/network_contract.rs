//! Network contract metadata and validation.

use bfe_transport::layout::network_contract as contract;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Validated multiplayer engine network contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkContract {
    pub manifest_version: u32,
    pub protocol: u32,
    pub profile: String,
    pub simulation: String,
    #[serde(rename = "serverAdapterABI")]
    pub server_adapter_abi: u32,
    pub own_correction_schema: u16,
}

/// Subset of the network contract advertised on `/info`, LAN discovery, master listings, and the
/// `BFE-UDP/1` handshake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCompatibility {
    pub protocol: u32,
    pub profile: String,
    pub simulation: String,
}

impl Default for NetworkContract {
    fn default() -> Self {
        Self::current()
    }
}

impl NetworkContract {
    /// Returns the active compiled network contract (`loadNetworkContract`).
    pub fn current() -> Self {
        Self {
            manifest_version: contract::MANIFEST_VERSION as u32,
            protocol: contract::PROTOCOL as u32,
            profile: contract::PROFILE.to_string(),
            simulation: contract::SIMULATION.to_string(),
            server_adapter_abi: contract::SERVER_ADAPTER_ABI as u32,
            own_correction_schema: contract::OWN_CORRECTION_SCHEMA as u16,
        }
    }

    /// Serializes the contract to JSON for `/healthz` (`networkContract` field).
    pub fn to_json(&self) -> Value {
        json!({
            "manifestVersion": self.manifest_version,
            "protocol": self.protocol,
            "profile": self.profile,
            "simulation": self.simulation,
            "serverAdapterABI": self.server_adapter_abi,
            "ownCorrectionSchema": self.own_correction_schema,
        })
    }
}

/// Validates the integer fields and simulation revision in a network contract.
pub fn validate_network_contract(value: &Value) -> Result<NetworkContract, String> {
    let Some(obj) = value.as_object() else {
        return Err("Missing engine network contract".to_string());
    };
    let integer = |name: &str| obj.get(name).and_then(|value| u32::deserialize(value).ok());
    if integer("manifestVersion") != Some(contract::MANIFEST_VERSION as u32) {
        return Err("Unsupported engine network manifest version".to_string());
    }
    if integer("serverAdapterABI") != Some(contract::SERVER_ADAPTER_ABI as u32) {
        return Err("Unsupported engine server adapter ABI".to_string());
    }
    if integer("protocol") != Some(contract::PROTOCOL as u32)
        || obj.get("profile").and_then(Value::as_str) != Some(contract::PROFILE)
    {
        return Err("Unsupported engine transport contract".to_string());
    }
    let sim = obj
        .get("simulation")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !valid_simulation_revision(sim) {
        return Err("Invalid engine simulation revision".to_string());
    }
    let schema = obj.get("ownCorrectionSchema")
        .and_then(|value| u16::deserialize(value).ok())
        .filter(|&version| version > 0)
        .ok_or("Invalid engine own correction schema")?;
    Ok(NetworkContract {
        manifest_version: contract::MANIFEST_VERSION as u32,
        protocol: contract::PROTOCOL as u32,
        profile: contract::PROFILE.to_string(),
        simulation: sim.to_string(),
        server_adapter_abi: contract::SERVER_ADAPTER_ABI as u32,
        own_correction_schema: schema,
    })
}

/// Extracts `{ protocol, profile, simulation }` for wire-version admission checks
/// (`export function wireCompatibility(contract)`).
pub fn wire_compatibility(contract: &NetworkContract) -> WireCompatibility {
    WireCompatibility {
        protocol: contract.protocol,
        profile: contract.profile.clone(),
        simulation: contract.simulation.clone(),
    }
}

/// Matches `/^bfe-sim-[1-9][0-9]{0,5}$/` from `validateNetworkContract`.
fn valid_simulation_revision(sim: &str) -> bool {
    let Some(digits) = sim.strip_prefix("bfe-sim-") else {
        return false;
    };
    if digits.is_empty() || digits.len() > 6 {
        return false;
    }
    let mut bytes = digits.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(b'1'..=b'9').contains(&first) {
        return false;
    }
    bytes.all(|b| b.is_ascii_digit())
}
