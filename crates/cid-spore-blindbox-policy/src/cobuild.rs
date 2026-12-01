//! Minimal CKB Transaction CoBuild packing for a Spore `TransferSpore` action.
//!
//! The official Spore type script (0.2.2-beta.1 / 0.2.2-beta.2) requires exactly
//! one `WitnessLayout::SighashAll` among input witnesses, whose message contains
//! a single action for that Spore type script hash. See
//! `spore_utils::extract_spore_action`.

extern crate alloc;

use alloc::vec::Vec;

/// `WitnessLayout` union id for `SighashAll` (`4278190081`).
pub const WITNESS_LAYOUT_SIGHASH_ALL: u32 = 0xFF00_0001;

/// `SporeAction` union id for `TransferSpore`.
pub const SPORE_ACTION_TRANSFER: u32 = 1;

pub fn pack_bytes(data: &[u8]) -> Vec<u8> {
    // Molecule `vector Bytes <byte>`: the uint32 is the item count, not a
    // full-size header. Empty bytes are four zero bytes.
    let mut out = Vec::with_capacity(4 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

pub fn pack_table(fields: &[&[u8]]) -> Vec<u8> {
    let header = 4 + 4 * fields.len();
    let mut total = header as u32;
    let mut offsets = Vec::with_capacity(fields.len());
    for field in fields {
        offsets.push(total);
        total = total
            .checked_add(field.len() as u32)
            .expect("molecule table overflow");
    }
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_le_bytes());
    for offset in offsets {
        out.extend_from_slice(&offset.to_le_bytes());
    }
    for field in fields {
        out.extend_from_slice(field);
    }
    out
}

pub fn pack_union(item_id: u32, inner: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + inner.len());
    out.extend_from_slice(&item_id.to_le_bytes());
    out.extend_from_slice(inner);
    out
}

pub fn pack_dynvec(items: &[Vec<u8>]) -> Vec<u8> {
    // Molecule `vector` has no item-count field. The header is the full size
    // plus one offset per item, same as a table. An empty vector is `04 00 00 00`.
    let fields: Vec<&[u8]> = items.iter().map(Vec::as_slice).collect();
    pack_table(&fields)
}

fn pack_address(script: &[u8]) -> Vec<u8> {
    pack_union(0, script)
}

/// Pack `SporeAction::TransferSpore { spore_id, from, to }`.
pub fn pack_transfer_spore_action(
    spore_id: &[u8; 32],
    from_script: &[u8],
    to_script: &[u8],
) -> Vec<u8> {
    let from = pack_address(from_script);
    let to = pack_address(to_script);
    let table = pack_table(&[spore_id.as_slice(), &from, &to]);
    pack_union(SPORE_ACTION_TRANSFER, &table)
}

/// Pack a `WitnessLayout::SighashAll` with empty seal and one TransferSpore action.
///
/// `script_hash` is the Spore *type script* hash (code + hash_type + args/ID).
/// `script_info_hash` is not checked by the official Spore type and may be zero.
pub fn pack_transfer_spore_witness(
    script_info_hash: &[u8; 32],
    script_hash: &[u8; 32],
    spore_id: &[u8; 32],
    from_script: &[u8],
    to_script: &[u8],
) -> Vec<u8> {
    let action_data = pack_transfer_spore_action(spore_id, from_script, to_script);
    let action = pack_table(&[
        script_info_hash.as_slice(),
        script_hash.as_slice(),
        &pack_bytes(&action_data),
    ]);
    let message = pack_table(&[&pack_dynvec(&[action])]);
    let sighash_all = pack_table(&[&pack_bytes(&[]), &message]);
    pack_union(WITNESS_LAYOUT_SIGHASH_ALL, &sighash_all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_count_does_not_include_header() {
        assert_eq!(pack_bytes(&[]), [0, 0, 0, 0]);
        assert_eq!(pack_bytes(&[0xAB]), [1, 0, 0, 0, 0xAB]);
    }

    #[test]
    fn dynvec_has_no_count_field() {
        assert_eq!(pack_dynvec(&[]), [4, 0, 0, 0]);
        let one = pack_dynvec(&[alloc::vec![0xAA, 0xBB]]);
        assert_eq!(
            u32::from_le_bytes(one[0..4].try_into().unwrap()) as usize,
            one.len()
        );
        // one offset, so the first (only) offset is 8, not a count of 1.
        assert_eq!(u32::from_le_bytes(one[4..8].try_into().unwrap()), 8);
        assert_eq!(&one[8..], &[0xAA, 0xBB]);
    }

    #[test]
    fn sighash_all_witness_starts_with_layout_id() {
        let script = [0u8; 8]; // not a real script; packing test only
        let wit = pack_transfer_spore_witness(&[0; 32], &[1; 32], &[2; 32], &script, &script);
        assert_eq!(&wit[..4], &WITNESS_LAYOUT_SIGHASH_ALL.to_le_bytes());
        assert!(wit.len() > 8);
    }

    #[test]
    fn table_total_size_matches_bytes() {
        let table = pack_table(&[&[1, 2, 3], &[4, 5]]);
        let total = u32::from_le_bytes(table[0..4].try_into().unwrap());
        assert_eq!(total as usize, table.len());
        // header: 4 + 4*2 = 12; fields of 3 and 2 bytes start at 12 and 15.
        assert_eq!(u32::from_le_bytes(table[4..8].try_into().unwrap()), 12);
        assert_eq!(u32::from_le_bytes(table[8..12].try_into().unwrap()), 15);
        assert_eq!(table.len(), 17);
    }

    #[test]
    fn transfer_action_union_id_is_one() {
        let action = pack_transfer_spore_action(&[9; 32], &[1, 2], &[3, 4]);
        assert_eq!(&action[..4], &1u32.to_le_bytes());
    }
}
