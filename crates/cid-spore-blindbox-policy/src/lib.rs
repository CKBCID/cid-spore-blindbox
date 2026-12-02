//! Spore 盲盒 Process 的政策（Process 自有，不进入 CID lock）。
//!
//! 第一版：指定 OutPoint 的预铸造库存转移；纯 CKB Intention；
//! 货款打到写死的金库 lock；filter 不查询盒子是否 live，也不把
//! 「盒子已 spent」判成 reason 4–7。

#![no_std]

extern crate alloc;

mod cobuild;
mod txpack;
pub use cobuild::{
    pack_bytes, pack_table, pack_transfer_spore_witness, WITNESS_LAYOUT_SIGHASH_ALL,
};
pub use txpack::{
    digest_tx_molecule_len, pack_digest_transaction, DigestTx, MolDep, MolInput, MolOutput,
    MolScript, PackFailure,
};

use alloc::vec::Vec;
use cid_intention_filter::{
    FILTER_ACCEPTED, FILTER_DEPOSIT_BELOW_MINIMUM, FILTER_MALFORMED_DIGEST,
    FILTER_UNSUPPORTED_ASSET,
};
use cid_protocol::{CidArgs, CodecError, Script, XUDT_AMOUNT_LEN};

/// 本 Process 的 CKB Intention 最低容量：600 CKB。协议本身没有统一地板。
// Process-owned floor, not a CID protocol constant. Occupied capacity follows
// the consensus molecule size (`occupied_shannons`), which is larger than a
// raw args-length estimate. 600 CKB still covers an ordinary CKB Intention.
pub const MIN_DEPOSIT_CAPACITY: u64 = 600_0000_0000;

/// 与 testnet `min_fee_rate` 对齐的费率（shannons / kB）。
pub const FEE_RATE: u64 = 1000;

/// Suffix of an inventory lock salt. The salt is `state_type_hash[32] || INVENTORY_SALT`.
/// A state cell must not use this layout, or it joins the inventory lock group.
pub const INVENTORY_SALT: &[u8] = b"inv";

/// Inventory salt is one TYPE_ID script hash plus [`INVENTORY_SALT`].
pub const INVENTORY_SALT_LEN: usize = 32 + 3;

/// v1 content cap. Assemble writes the payload into the one transaction buffer,
/// so a full 128 KiB Spore fits the guest's 516 KiB heap. Larger content is rejected
/// before that buffer is allocated.
pub const MAX_SPORE_DATA_LEN: usize = 128 * 1024;

/// Largest code-dep cell whose data hash assemble will compare to the Spore type.
/// Anything larger is not treated as a match, and the pinned outpoint is used instead.
pub const MAX_CODE_DEP_DATA_LEN: usize = 256 * 1024;

/// filter 在分子解码前拒绝过长的 CID lock args，避免单个 Intention 把整桶 filter 撑爆。
pub const MAX_INTENTION_LOCK_ARGS_LEN: usize = 2048;

/// Testnet Spore type 脚本 data hash（`hash_type = data1`）。
/// 部署前请再对一次 <https://docs.nervos.org/docs/ecosystem-scripts/spore-protocol>。
pub const SPORE_TYPE_CODE_HASH_TESTNET: [u8; 32] = [
    0x68, 0x5a, 0x60, 0x21, 0x93, 0x09, 0x02, 0x9d, 0x01, 0x31, 0x03, 0x11, 0xdb, 0xa9, 0x53, 0xd6,
    0x70, 0x29, 0x17, 0x0c, 0xa4, 0x84, 0x8a, 0x4f, 0xf6, 0x38, 0xe5, 0x70, 0x02, 0x13, 0x0a, 0x0d,
];

/// Mainnet Spore type 脚本 data hash（`hash_type = data1`）。
pub const SPORE_TYPE_CODE_HASH_MAINNET: [u8; 32] = [
    0x4a, 0x4d, 0xce, 0x1d, 0xf3, 0xdf, 0xff, 0xf7, 0xf8, 0xb2, 0xcd, 0x7d, 0xff, 0x73, 0x03, 0xdf,
    0x3b, 0x61, 0x50, 0xc9, 0x78, 0x8c, 0xb7, 0x5d, 0xcf, 0x67, 0x47, 0x24, 0x71, 0x32, 0xb9, 0xf5,
];

/// Testnet Spore 代码 cell（0.2.2-beta.2，2026-11-25 重部署，data hash 不变）。
/// `dep_type = code`。来源：spore-contract `docs/VERSIONS.md` 的 Current deployment。
pub const SPORE_TESTNET_DEP_TX_HASH: [u8; 32] = [
    0xe7, 0x1e, 0x3d, 0x37, 0x8a, 0xb5, 0x89, 0x68, 0x5c, 0xaf, 0xb9, 0xea, 0x7d, 0xa6, 0xbd, 0x42,
    0xc9, 0xb0, 0xb7, 0x70, 0x01, 0x6d, 0x32, 0xb7, 0x27, 0xa1, 0xe4, 0x11, 0x8a, 0xc8, 0xd6, 0x80,
];
pub const SPORE_TESTNET_DEP_INDEX: u32 = 0;

/// Mainnet Spore 代码 cell（0.2.2-beta.1）。`dep_type = code`。
pub const SPORE_MAINNET_DEP_TX_HASH: [u8; 32] = [
    0x96, 0xb1, 0x98, 0xfb, 0x5d, 0xdb, 0xd1, 0xee, 0xd5, 0x7e, 0xd6, 0x67, 0x06, 0x8f, 0x1f, 0x1e,
    0x55, 0xd0, 0x79, 0x07, 0xb4, 0xc0, 0xdb, 0xd3, 0x86, 0x75, 0xa6, 0x9e, 0xa1, 0xb6, 0x98, 0x24,
];
pub const SPORE_MAINNET_DEP_INDEX: u32 = 0;

/// Spore type 代码 cell 的 outpoint。assemble 在 draft 没带时补上这一格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SporeCodeDep {
    pub tx_hash: [u8; 32],
    pub index: u32,
}

/// 按盒子 type 的 code hash 选择 testnet 或 mainnet 代码 cell。未知 hash 返回 `None`。
pub fn spore_code_dep(type_code_hash: &[u8]) -> Option<SporeCodeDep> {
    if type_code_hash == SPORE_TYPE_CODE_HASH_TESTNET {
        Some(SporeCodeDep {
            tx_hash: SPORE_TESTNET_DEP_TX_HASH,
            index: SPORE_TESTNET_DEP_INDEX,
        })
    } else if type_code_hash == SPORE_TYPE_CODE_HASH_MAINNET {
        Some(SporeCodeDep {
            tx_hash: SPORE_MAINNET_DEP_TX_HASH,
            index: SPORE_MAINNET_DEP_INDEX,
        })
    } else {
        None
    }
}

/// 共识 occupied，与 `CellOutput::occupied_capacity` 相同。
///
/// 容量字段 8 字节 + data 长度 + lock（32 + 1 + args）+ 可选 type（32 + 1 + args）。
/// 不把 molecule 表头算进去；CKB 的 occupied 检查用的就是这个数。
/// `type_args_len = None` 表示没有 type script。
pub fn occupied_shannons(
    lock_args_len: usize,
    type_args_len: Option<usize>,
    data_len: usize,
) -> u64 {
    let mut bytes = 8usize
        .saturating_add(data_len)
        .saturating_add(32)
        .saturating_add(1)
        .saturating_add(lock_args_len);
    if let Some(n) = type_args_len {
        bytes = bytes.saturating_add(32).saturating_add(1).saturating_add(n);
    }
    (bytes as u64).saturating_mul(100_000_000)
}

/// 写死的演示金库 lock。真实使用前必须改成运营方自己的 Script 并重新编译。
pub fn treasury_lock() -> Script {
    Script {
        code_hash: [0x71; 32],
        hash_type: 1,
        args: alloc::vec![b't', b'r', b'e', b'a', b's', b'u', b'r', b'y'],
    }
}

/// CKB `FeeRate(FEE_RATE).fee(serialized_size_in_block)`，
/// 其中 `serialized_size_in_block = molecule_len + 4`。
#[inline]
pub fn fee_from_tx_molecule_len(molecule_len: u64) -> u64 {
    let weight = molecule_len.saturating_add(4);
    weight.saturating_mul(FEE_RATE) / 1000
}

#[inline]
pub fn is_supported_script_hash_type(hash_type: u8) -> bool {
    matches!(hash_type, 0 | 1 | 2 | 4)
}

/// Hash types the pinned CID lock will pack into `user_lock`.
/// `data2` (4) is valid on a Spore beneficiary and invalid on the CID user lock:
/// the CID lock rejects it before either digest or TimeoutBurn can spend the cell.
#[inline]
pub fn is_cid_user_lock_hash_type(hash_type: u8) -> bool {
    matches!(hash_type, 0..=2)
}

/// Reject a Spore beneficiary that is this Process binary, or the configured CID lock.
///
/// The CID comparison is the configured `(code_hash, hash_type)` pair. The same code
/// hash under another hash type is not that lock. `data2` stays a valid beneficiary.
pub fn spore_beneficiary_rejected(
    beneficiary: &Script,
    process_code_hash: &[u8; 32],
    cid_code_hash: &[u8; 32],
    cid_hash_type: u8,
) -> bool {
    &beneficiary.code_hash == process_code_hash
        || (&beneficiary.code_hash == cid_code_hash && beneficiary.hash_type == cid_hash_type)
}

/// 官方 Spore type（testnet 或 mainnet data1）。
#[inline]
pub fn is_spore_type(code_hash: &[u8], hash_type: u8) -> bool {
    hash_type == cid_protocol::SCRIPT_HASH_TYPE_DATA1
        && (code_hash == SPORE_TYPE_CODE_HASH_TESTNET.as_slice()
            || code_hash == SPORE_TYPE_CODE_HASH_MAINNET.as_slice())
}

pub const PROCESS_LOCK_CID_CODE_HASH_LEN: usize = 32;
pub const PROCESS_LOCK_ARGS_MIN_LEN: usize = PROCESS_LOCK_CID_CODE_HASH_LEN + 1;

/// 与官方后端登记约定一致的 Process lock args：
/// `cid_code_hash[32] || cid_hash_type[1] || instance_salt[0..]`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessLockArgs {
    pub cid_code_hash: [u8; 32],
    pub cid_hash_type: u8,
    pub instance_salt: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessLockArgsError {
    TooShort,
    UnsupportedHashType,
    LooksLikeCidIntention,
}

impl ProcessLockArgs {
    pub fn new(cid_code_hash: [u8; 32], cid_hash_type: u8, instance_salt: Vec<u8>) -> Self {
        Self {
            cid_code_hash,
            cid_hash_type,
            instance_salt,
        }
    }

    /// Inventory args bind this deployment to one state TYPE_ID script hash.
    ///
    /// `instance_salt` is `state_type_hash[32] || b"inv"`. Two states that share a
    /// Process binary and a CID identity no longer share an inventory lock.
    /// Cells created with the old 3-byte `inv` salt are not inventory.
    pub fn inventory(
        cid_code_hash: [u8; 32],
        cid_hash_type: u8,
        state_type_hash: [u8; 32],
    ) -> Self {
        let mut salt = Vec::with_capacity(INVENTORY_SALT_LEN);
        salt.extend_from_slice(&state_type_hash);
        salt.extend_from_slice(INVENTORY_SALT);
        Self::new(cid_code_hash, cid_hash_type, salt)
    }

    pub fn is_inventory(&self) -> bool {
        self.instance_salt.len() == INVENTORY_SALT_LEN
            && self.instance_salt[32..] == *INVENTORY_SALT
    }

    /// TYPE_ID script hash bound into an inventory salt.
    pub fn inventory_state_type_hash(&self) -> Option<[u8; 32]> {
        if !self.is_inventory() {
            return None;
        }
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&self.instance_salt[..32]);
        Some(hash)
    }

    pub fn encode(&self) -> Result<Vec<u8>, ProcessLockArgsError> {
        if !is_supported_script_hash_type(self.cid_hash_type) {
            return Err(ProcessLockArgsError::UnsupportedHashType);
        }
        let mut out = Vec::with_capacity(PROCESS_LOCK_ARGS_MIN_LEN + self.instance_salt.len());
        out.extend_from_slice(&self.cid_code_hash);
        out.push(self.cid_hash_type);
        out.extend_from_slice(&self.instance_salt);
        if CidArgs::decode(&out).is_ok() {
            return Err(ProcessLockArgsError::LooksLikeCidIntention);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProcessLockArgsError> {
        if bytes.len() < PROCESS_LOCK_ARGS_MIN_LEN {
            return Err(ProcessLockArgsError::TooShort);
        }
        if CidArgs::decode(bytes).is_ok() {
            return Err(ProcessLockArgsError::LooksLikeCidIntention);
        }
        let mut cid_code_hash = [0u8; 32];
        cid_code_hash.copy_from_slice(&bytes[..PROCESS_LOCK_CID_CODE_HASH_LEN]);
        let cid_hash_type = bytes[PROCESS_LOCK_CID_CODE_HASH_LEN];
        if !is_supported_script_hash_type(cid_hash_type) {
            return Err(ProcessLockArgsError::UnsupportedHashType);
        }
        Ok(Self {
            cid_code_hash,
            cid_hash_type,
            instance_salt: bytes[PROCESS_LOCK_ARGS_MIN_LEN..].to_vec(),
        })
    }

    #[inline]
    pub fn matches_intention_lock(&self, lock_code_hash: &[u8; 32], lock_hash_type: u8) -> bool {
        lock_code_hash == &self.cid_code_hash && lock_hash_type == self.cid_hash_type
    }
}

/// Intention payload：受益人 Script + 目标盲盒 OutPoint。
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct BoxOutPoint {
    pub tx_hash: [u8; 32],
    pub index: u32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct BlindboxPayload {
    pub beneficiary: Script,
    pub box_out_point: BoxOutPoint,
}

impl BlindboxPayload {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        serde_molecule::to_vec(self, false).map_err(|_| CodecError::Encode)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        serde_molecule::from_slice(bytes, false).map_err(|_| CodecError::Decode)
    }
}

/// 库存盒子是否满足转移前提（不检查是否 live，那是 assemble 的 HostQuery）。
pub fn classify_box_cell(
    lock: &Script,
    type_script: Option<TypeRef>,
    data_len: usize,
    expected_inventory: &ProcessLockArgs,
) -> Result<(), BoxCellError> {
    let got = ProcessLockArgs::decode(&lock.args).map_err(|_| BoxCellError::LockArgs)?;
    // CID identity lives in args. The cell's lock.hash_type is the Process
    // code hash_type (normally `type` / 1) and is checked by assemble/verify
    // against the Process binary. The salt must be this state's inventory salt,
    // not merely "some inventory" for the same CID deployment.
    if !got.is_inventory()
        || got.instance_salt != expected_inventory.instance_salt
        || got.cid_code_hash != expected_inventory.cid_code_hash
        || got.cid_hash_type != expected_inventory.cid_hash_type
    {
        return Err(BoxCellError::NotInventory);
    }
    let Some((code_hash, hash_type, type_args)) = type_script else {
        return Err(BoxCellError::NotSpore);
    };
    // Spore ID is the type args. The live script reads the first 32 bytes.
    if !is_spore_type(code_hash, hash_type) || type_args.len() != 32 {
        return Err(BoxCellError::NotSpore);
    }
    if data_len == 0 {
        return Err(BoxCellError::EmptyData);
    }
    if data_len > MAX_SPORE_DATA_LEN {
        return Err(BoxCellError::DataTooLarge);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxCellError {
    LockArgs,
    NotInventory,
    NotSpore,
    EmptyData,
    DataTooLarge,
}

/// 只根据 Intention 自身做业务分类。不查询目标 OutPoint 是否 live。
pub fn classify_intention(
    lock: &Script,
    capacity: u64,
    type_script: Option<(&[u8; 32], u8)>,
    data: &[u8],
) -> i8 {
    if lock.args.len() > MAX_INTENTION_LOCK_ARGS_LEN {
        return FILTER_MALFORMED_DIGEST;
    }
    let Ok(cid) = CidArgs::decode(&lock.args) else {
        return FILTER_MALFORMED_DIGEST;
    };
    let Ok(payload) = BlindboxPayload::decode(&cid.entry.payload.data) else {
        return FILTER_MALFORMED_DIGEST;
    };
    // CID itself only spends user locks whose hash type is data, type, or data1.
    // A data2 user lock can pass a beneficiary-only check and then be unspendable
    // on every CID path, including TimeoutBurn. Reject it before anyone funds it.
    if !is_cid_user_lock_hash_type(cid.entry.user_lock.hash_type) {
        return FILTER_MALFORMED_DIGEST;
    }
    if !is_supported_script_hash_type(payload.beneficiary.hash_type) {
        return FILTER_MALFORMED_DIGEST;
    }

    match type_script {
        None => {
            if !data.is_empty() {
                return FILTER_UNSUPPORTED_ASSET;
            }
            if capacity < MIN_DEPOSIT_CAPACITY {
                return FILTER_DEPOSIT_BELOW_MINIMUM;
            }
            let occupied = occupied_shannons(lock.args.len(), None, 0);
            if capacity <= occupied {
                return FILTER_UNSUPPORTED_ASSET;
            }
        }
        Some(_) => {
            // 第一版只收纯 CKB。xUDT / Spore 都算不支持的 Intention 资产。
            let _ = XUDT_AMOUNT_LEN;
            return FILTER_UNSUPPORTED_ASSET;
        }
    }

    FILTER_ACCEPTED
}

/// 货款必须原样到达写死金库（无 type、空 data、容量等于 Intention）。
pub fn payment_matches_treasury(
    lock: &Script,
    capacity: u64,
    type_is_some: bool,
    data: &[u8],
    expected: u64,
) -> bool {
    *lock == treasury_lock() && !type_is_some && data.is_empty() && capacity == expected
}

/// Type script identity used when comparing a Spore transfer.
/// The third field is type args (Spore ID). Code hash + hash_type alone is not enough.
pub type TypeRef<'a> = (&'a [u8; 32], u8, &'a [u8]);

/// Spore 转移：除 lock 改为受益人外，type（含 args / Spore ID）、data、capacity 必须不变。
#[allow(clippy::too_many_arguments)]
pub fn spore_transfer_matches(
    out_lock: &Script,
    out_capacity: u64,
    out_type: Option<TypeRef>,
    out_data: &[u8],
    beneficiary: &Script,
    in_capacity: u64,
    in_type: Option<TypeRef>,
    in_data: &[u8],
) -> bool {
    out_lock == beneficiary
        && out_capacity == in_capacity
        && out_type == in_type
        && out_data == in_data
}

#[cfg(test)]
mod tests {
    use super::*;
    use cid_protocol::{Payload, SCRIPT_HASH_TYPE_TYPE, XUDT_CODE_HASH};

    fn beneficiary() -> Script {
        Script {
            code_hash: [0xBE; 32],
            hash_type: 1,
            args: alloc::vec![1],
        }
    }

    fn payload() -> BlindboxPayload {
        BlindboxPayload {
            beneficiary: beneficiary(),
            box_out_point: BoxOutPoint {
                tx_hash: [0x44; 32],
                index: 2,
            },
        }
    }

    fn lock_for(pth: [u8; 32], payload: BlindboxPayload) -> Script {
        let data = payload.encode().unwrap();
        let args = CidArgs::new(pth, Script::default(), Payload { data })
            .encode()
            .unwrap();
        Script {
            code_hash: [0xC1; 32],
            hash_type: SCRIPT_HASH_TYPE_TYPE,
            args,
        }
    }

    #[test]
    fn payload_roundtrip() {
        let p = payload();
        assert_eq!(BlindboxPayload::decode(&p.encode().unwrap()).unwrap(), p);
    }

    #[test]
    fn spore_type_args_are_part_of_transfer_identity() {
        let bene = beneficiary();
        let code = SPORE_TYPE_CODE_HASH_TESTNET;
        let data = b"spore-demo".as_slice();
        let id_a: &[u8] = &[0x51; 32];
        let id_b: &[u8] = &[0x52; 32];
        assert!(spore_transfer_matches(
            &bene,
            200_0000_0000,
            Some((&code, 2, id_a)),
            data,
            &bene,
            200_0000_0000,
            Some((&code, 2, id_a)),
            data,
        ));
        assert!(!spore_transfer_matches(
            &bene,
            200_0000_0000,
            Some((&code, 2, id_b)),
            data,
            &bene,
            200_0000_0000,
            Some((&code, 2, id_a)),
            data,
        ));
    }

    #[test]
    fn accepts_ckb_at_minimum() {
        let lock = lock_for([0xA1; 32], payload());
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_ACCEPTED
        );
    }

    #[test]
    fn filter_accepts_even_if_box_outpoint_looks_spent() {
        // filter 不看 live。任意 OutPoint 只要能解码就可能被接受。
        let mut p = payload();
        p.box_out_point.tx_hash = [0xFF; 32];
        let lock = lock_for([0xA1; 32], p);
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_ACCEPTED
        );
    }

    #[test]
    fn rejects_below_min_deposit() {
        let lock = lock_for([0xA1; 32], payload());
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY - 1, None, &[]),
            FILTER_DEPOSIT_BELOW_MINIMUM
        );
    }

    #[test]
    fn rejects_malformed_payload() {
        let args = CidArgs::new(
            [0xA1; 32],
            Script::default(),
            Payload {
                data: alloc::vec![0x01, 0x02],
            },
        )
        .encode()
        .unwrap();
        let lock = Script {
            code_hash: [0xC1; 32],
            hash_type: SCRIPT_HASH_TYPE_TYPE,
            args,
        };
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_MALFORMED_DIGEST
        );
    }

    #[test]
    fn rejects_xudt_and_typed_assets() {
        let lock = lock_for([0xA1; 32], payload());
        let data = 1u128.to_le_bytes();
        assert_eq!(
            classify_intention(
                &lock,
                MIN_DEPOSIT_CAPACITY,
                Some((&XUDT_CODE_HASH, 2)),
                &data
            ),
            FILTER_UNSUPPORTED_ASSET
        );
        assert_eq!(
            classify_intention(
                &lock,
                MIN_DEPOSIT_CAPACITY,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2)),
                &[1, 2, 3]
            ),
            FILTER_UNSUPPORTED_ASSET
        );
    }

    #[test]
    fn rejects_ckb_with_data() {
        let lock = lock_for([0xA1; 32], payload());
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[1]),
            FILTER_UNSUPPORTED_ASSET
        );
    }

    #[test]
    fn process_lock_args_inventory_and_roundtrip() {
        let state = ProcessLockArgs::new([0xC1; 32], 1, alloc::vec![0x01]);
        let state_a = [0xABu8; 32];
        let state_b = [0xCDu8; 32];
        let inv = ProcessLockArgs::inventory([0xC1; 32], 1, state_a);
        let other = ProcessLockArgs::inventory([0xC1; 32], 1, state_b);
        assert!(!state.is_inventory());
        assert!(inv.is_inventory());
        assert_eq!(inv.inventory_state_type_hash(), Some(state_a));
        assert_ne!(inv.instance_salt, other.instance_salt);
        assert_ne!(state.encode().unwrap(), inv.encode().unwrap());
        let encoded = inv.encode().unwrap();
        assert_eq!(ProcessLockArgs::decode(&encoded).unwrap(), inv);
        // The old 3-byte salt is no longer an inventory lock.
        let legacy = ProcessLockArgs::new([0xC1; 32], 1, b"inv".to_vec());
        assert!(!legacy.is_inventory());
        assert!(legacy.encode().is_ok());
    }

    #[test]
    fn classify_box_requires_inventory_and_spore() {
        let inv = ProcessLockArgs::inventory([0xC1; 32], 1, [0xAB; 32]);
        let lock = Script {
            code_hash: [0xAA; 32],
            hash_type: 1,
            args: inv.encode().unwrap(),
        };
        let spore_id = &[0x51u8; 32];
        assert_eq!(
            classify_box_cell(
                &lock,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
                1,
                &inv
            ),
            Ok(())
        );
        assert_eq!(
            classify_box_cell(
                &lock,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, &[1])),
                1,
                &inv
            ),
            Err(BoxCellError::NotSpore)
        );
        assert_eq!(
            classify_box_cell(&lock, None, 1, &inv),
            Err(BoxCellError::NotSpore)
        );
        let state_lock = Script {
            code_hash: [0xAA; 32],
            hash_type: 1,
            args: ProcessLockArgs::new([0xC1; 32], 1, alloc::vec![0x01])
                .encode()
                .unwrap(),
        };
        assert_eq!(
            classify_box_cell(
                &state_lock,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, &[0x51u8; 32])),
                1,
                &inv
            ),
            Err(BoxCellError::NotInventory)
        );
        let other = ProcessLockArgs::inventory([0xC1; 32], 1, [0xCD; 32]);
        assert_eq!(
            classify_box_cell(
                &lock,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
                1,
                &other
            ),
            Err(BoxCellError::NotInventory)
        );
    }

    #[test]
    fn treasury_and_spore_match_helpers() {
        let tre = treasury_lock();
        assert!(payment_matches_treasury(&tre, 100, false, &[], 100));
        assert!(!payment_matches_treasury(&tre, 99, false, &[], 100));
        let b = beneficiary();
        let spore_id: &[u8] = &[0x51; 32];
        assert!(spore_transfer_matches(
            &b,
            7,
            Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
            &[9],
            &b,
            7,
            Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
            &[9],
        ));
        assert!(!spore_transfer_matches(
            &b,
            7,
            Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
            &[9],
            &b,
            7,
            Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, spore_id)),
            &[8],
        ));
    }

    #[test]
    fn oversized_lock_args_are_malformed() {
        let lock = Script {
            code_hash: [0xC1; 32],
            hash_type: SCRIPT_HASH_TYPE_TYPE,
            args: alloc::vec![0; MAX_INTENTION_LOCK_ARGS_LEN + 1],
        };
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_MALFORMED_DIGEST
        );
    }

    #[test]
    fn oversized_box_data_is_rejected() {
        let inv = ProcessLockArgs::inventory([0xC1; 32], 1, [0xAB; 32]);
        let lock = Script {
            code_hash: [0xAA; 32],
            hash_type: 1,
            args: inv.encode().unwrap(),
        };
        assert_eq!(
            classify_box_cell(
                &lock,
                Some((&SPORE_TYPE_CODE_HASH_TESTNET, 2, &[0x51u8; 32])),
                MAX_SPORE_DATA_LEN + 1,
                &inv
            ),
            Err(BoxCellError::DataTooLarge)
        );
    }

    #[test]
    fn data2_user_lock_is_malformed_and_data2_beneficiary_is_not() {
        let mut accepted = payload();
        accepted.beneficiary.hash_type = 4;
        let user = Script {
            hash_type: 1,
            ..Script::default()
        };
        let args = CidArgs::new(
            [0xA1; 32],
            user,
            Payload {
                data: accepted.encode().unwrap(),
            },
        )
        .encode()
        .unwrap();
        let lock = Script {
            code_hash: [0xC1; 32],
            hash_type: SCRIPT_HASH_TYPE_TYPE,
            args,
        };
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_ACCEPTED
        );

        let bad_user = Script {
            hash_type: 4,
            ..Script::default()
        };
        let plain = payload();
        let args = CidArgs::new(
            [0xA1; 32],
            bad_user,
            Payload {
                data: plain.encode().unwrap(),
            },
        )
        .encode()
        .unwrap();
        let lock = Script {
            code_hash: [0xC1; 32],
            hash_type: SCRIPT_HASH_TYPE_TYPE,
            args,
        };
        assert_eq!(
            classify_intention(&lock, MIN_DEPOSIT_CAPACITY, None, &[]),
            FILTER_MALFORMED_DIGEST
        );
    }

    #[test]
    fn spore_beneficiary_rejects_process_and_configured_cid_lock() {
        let process = [0xAAu8; 32];
        let cid = [0xC1u8; 32];
        let beneficiary = Script {
            code_hash: [0xBE; 32],
            hash_type: 4,
            args: alloc::vec![1],
        };
        assert!(!spore_beneficiary_rejected(&beneficiary, &process, &cid, 1));
        let same_code_other_type = Script {
            code_hash: cid,
            hash_type: 4,
            args: alloc::vec![],
        };
        assert!(!spore_beneficiary_rejected(
            &same_code_other_type,
            &process,
            &cid,
            1
        ));
        let configured = Script {
            code_hash: cid,
            hash_type: 1,
            args: alloc::vec![9],
        };
        assert!(spore_beneficiary_rejected(&configured, &process, &cid, 1));
        let process_lock = Script {
            code_hash: process,
            hash_type: 2,
            args: alloc::vec![],
        };
        assert!(spore_beneficiary_rejected(&process_lock, &process, &cid, 1));
    }

    #[test]
    fn fee_formula() {
        assert_eq!(fee_from_tx_molecule_len(1000), (1000 + 4) * FEE_RATE / 1000);
    }

    #[test]
    fn spore_dep_follows_type_code_hash() {
        let testnet = spore_code_dep(&SPORE_TYPE_CODE_HASH_TESTNET).unwrap();
        assert_eq!(testnet.tx_hash, SPORE_TESTNET_DEP_TX_HASH);
        assert_eq!(testnet.index, 0);
        let mainnet = spore_code_dep(&SPORE_TYPE_CODE_HASH_MAINNET).unwrap();
        assert_eq!(mainnet.tx_hash, SPORE_MAINNET_DEP_TX_HASH);
        assert!(spore_code_dep(&[0u8; 32]).is_none());
    }

    #[test]
    fn occupied_matches_consensus_formula() {
        // lock args 1, no type, no data: 8 + 32 + 1 + 1.
        assert_eq!(occupied_shannons(1, None, 0), 42 * 100_000_000);
        // lock args 1, type args 32, data 10: 8 + 10 + 34 + 65.
        assert_eq!(occupied_shannons(1, Some(32), 10), 117 * 100_000_000);
    }
}
