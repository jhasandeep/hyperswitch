//! The facts a velocity rule can count, in pseudonymised form.
//!
//! Raw IP addresses and device attributes are hashed on construction so they can never reach a
//! Redis key or a log line. The card signal is expected to already be Hyperswitch's per-merchant
//! fingerprint of the PAN (never the PAN itself).

use sha2::{Digest, Sha256};

use crate::Dimension;

/// Separator that cannot occur in the hashed/hex values, so joined tuples are unambiguous.
const UNIT_SEPARATOR: char = '\u{1f}';

/// Hex SHA-256 of `input`.
pub(crate) fn sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Trimmed value, or `None` if absent or blank.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Browser/device attributes available on a payment request.
#[derive(Debug, Default, Clone, Copy)]
pub struct DeviceParts<'a> {
    pub user_agent: Option<&'a str>,
    pub device_model: Option<&'a str>,
    pub os_type: Option<&'a str>,
    pub os_version: Option<&'a str>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Signals {
    card: Option<String>,
    ip: Option<String>,
    device: Option<String>,
}

impl Signals {
    /// - `card_fingerprint`: an already-pseudonymous id (Hyperswitch `fingerprint_id`).
    /// - `ip`: raw client IP; hashed here.
    /// - `device`: raw browser/device attributes; hashed here. All-empty means "unknown device".
    pub fn new(card_fingerprint: Option<&str>, ip: Option<&str>, device: DeviceParts<'_>) -> Self {
        let parts = [
            device.user_agent,
            device.device_model,
            device.os_type,
            device.os_version,
        ]
        .map(non_empty);
        let device_hash = parts.iter().any(Option::is_some).then(|| {
            let joined = parts
                .iter()
                .map(|part| part.unwrap_or(""))
                .collect::<Vec<_>>()
                .join(&UNIT_SEPARATOR.to_string());
            sha256_hex(&joined)
        });

        Self {
            card: non_empty(card_fingerprint).map(str::to_owned),
            ip: non_empty(ip).map(sha256_hex),
            device: device_hash,
        }
    }

    pub(crate) fn value(&self, dimension: Dimension) -> Option<&str> {
        match dimension {
            Dimension::Card => self.card.as_deref(),
            Dimension::Ip => self.ip.as_deref(),
            Dimension::Device => self.device.as_deref(),
        }
    }

    /// The tuple of values for `dimensions` joined into one string, or `None` if any is missing.
    pub(crate) fn tuple(&self, dimensions: &[Dimension]) -> Option<String> {
        let values: Option<Vec<&str>> = dimensions.iter().map(|d| self.value(*d)).collect();
        values.map(|values| values.join(&UNIT_SEPARATOR.to_string()))
    }
}
