// Uniswap V4 selects callbacks from the 14 low bits of the deployed
// address. A source fragment changes the NEF checksum without changing
// the script, manifest, method tokens or constructor arguments.
use super::*;
use crate::neo::compute_contract_hash;

const MASK: u16 = 0x3fff;

pub(super) fn parse_flags(raw: &str) -> Result<u16, String> {
    let value = match raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        Some(hex) => u16::from_str_radix(hex, 16),
        None => raw.parse(),
    };
    let flags = value
        .ok()
        .filter(|v| *v <= MASK)
        .ok_or_else(|| "expected Uniswap V4 hook flags in 0..=0x3fff".to_string())?;
    // A return-delta permission requires the corresponding callback.
    for (delta, action) in [(3, 7), (2, 6), (1, 10), (0, 8)] {
        if flags & (1 << delta) != 0 && flags & (1 << action) == 0 {
            return Err(format!(
                "hook flag bit {delta} requires callback bit {action}"
            ));
        }
    }
    Ok(flags)
}

pub(super) fn match_source(
    artifact: &CompilationArtifacts,
    name: &str,
    sender: [u8; 20],
    source: &str,
    flags: u16,
) -> Result<String, String> {
    let matches = |label: &str| -> Result<bool, String> {
        let image =
            build_nef_with_tokens(&artifact.bytecode, COMPILER_ID, label, &artifact.tokens)?;
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&image[image.len() - 4..]);
        let hash = compute_contract_hash(sender, u32::from_le_bytes(bytes), name);
        Ok(u16::from_le_bytes([hash[0], hash[1]]) & MASK == flags)
    };
    if source.len() <= NEF_SOURCE_MAX_BYTES && matches(source)? {
        return Ok(source.to_owned());
    }
    let separator = if source.contains('#') { '&' } else { '#' };
    let prefix = format!("{source}{separator}neo-hook=");
    if prefix.len() + 6 > NEF_SOURCE_MAX_BYTES {
        return Err("hook address search needs a shorter --nef-source label".into());
    }
    // Deterministic first match. Bound work even for unusually large scripts.
    for nonce in 0..524_288 {
        let candidate = format!("{prefix}{nonce:06x}");
        if matches(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(format!(
        "no address matched hook flags {flags:#06x} in 524288 attempts, change --nef-source"
    ))
}
