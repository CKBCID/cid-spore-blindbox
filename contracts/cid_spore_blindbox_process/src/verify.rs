extern crate alloc;

use crate::classify::{classify_live_intention, packed_to_script};
use crate::ProcessError;
use alloc::vec::Vec;
use cid_intention_filter::FILTER_ACCEPTED;
use cid_protocol::{is_type_id_script, CidArgs, PROCESS_TYPE_HASH_LEN};
use cid_spore_blindbox_policy::{
    classify_box_cell, fee_from_tx_molecule_len, occupied_shannons, payment_matches_treasury,
    spore_beneficiary_rejected, spore_transfer_matches, BlindboxPayload, ProcessLockArgs,
    MAX_SPORE_DATA_LEN,
};
use ckb_cinnabar_verifier::{
    this_script_indices, this_script_pattern, Result, ScriptPattern, ScriptPlace, Verification,
};
use ckb_std::{
    ckb_constants::Source,
    ckb_types::{
        packed::Script,
        prelude::{Entity, Unpack},
    },
    error::SysError,
    high_level::{
        load_cell, load_cell_capacity, load_cell_data, load_cell_lock, load_cell_type,
        load_input_out_point, load_script, load_transaction,
    },
    syscalls,
};

use crate::Context;

pub struct Root;

impl Default for Root {
    fn default() -> Self {
        Self
    }
}

impl Verification<Context> for Root {
    fn verify(&mut self, _name: &str, _ctx: &mut Context) -> Result<Option<&str>> {
        verify_process()?;
        Ok(None)
    }
}

fn verify_process() -> Result<Option<&'static str>> {
    let args = our_process_lock_args()?;
    if args.is_inventory() {
        match this_script_pattern(ScriptPlace::Lock)? {
            // CKB 只在输入上跑 lock。纯 Create（没有本 lock 的输入）链上不会执行到这里，
            // 所以运营方可以把新 Spore 锁进库存。若这一组只有输出、脚本仍被调用，也允许。
            ScriptPattern::Create => Ok(None),
            ScriptPattern::Burn => verify_inventory_burn(),
            // 库存 lock 不能原样转给另一个同 lock 输出；离开库存只能走 Burn（digest）。
            ScriptPattern::Transfer => Err(ProcessError::InventoryLock.into()),
        }
    } else {
        match this_script_pattern(ScriptPlace::Lock)? {
            ScriptPattern::Create => verify_create(),
            ScriptPattern::Transfer => {
                verify_lock_pair()?;
                verify_state_fee_budget()?;
                verify_digest_outputs()?;
                Ok(None)
            }
            ScriptPattern::Burn => Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
}

fn our_process_lock_args() -> core::result::Result<ProcessLockArgs, ProcessError> {
    let script = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    ProcessLockArgs::decode(&script.args().raw_data())
        .map_err(|_| ProcessError::ProcessLockArgsInvalid)
}

fn verify_create() -> Result<Option<&'static str>> {
    let output_indices = this_script_indices(Source::Output, ScriptPlace::Lock)?;
    if output_indices.len() != 1 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    let _ = our_process_lock_args()?;
    require_type_id_type(output_indices[0], Source::Output)?;
    Ok(None)
}

fn verify_lock_pair() -> Result<Option<&'static str>> {
    let input_indices = this_script_indices(Source::Input, ScriptPlace::Lock)?;
    let output_indices = this_script_indices(Source::Output, ScriptPlace::Lock)?;
    if input_indices.len() != 1 || output_indices.len() != 1 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    let in_lock = load_cell_lock(input_indices[0], Source::Input)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let out_lock = load_cell_lock(output_indices[0], Source::Output)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    if in_lock.as_slice() != out_lock.as_slice() {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    let in_hash = require_type_id_type(input_indices[0], Source::Input)?;
    let out_hash = require_type_id_type(output_indices[0], Source::Output)?;
    if in_hash != out_hash {
        return Err(ProcessError::TypeIdInvalid.into());
    }
    let in_data = load_cell_data(input_indices[0], Source::Input)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let out_data = load_cell_data(output_indices[0], Source::Output)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    if in_data != out_data {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    require_output_covers_occupied(output_indices[0])?;
    forbid_type_id_on_non_process_outputs(&in_hash)?;
    Ok(None)
}

/// 共识 occupied（与 assemble 相同）。容量等于 occupied 合法，低于则拒绝。
fn require_output_covers_occupied(index: usize) -> Result<()> {
    let cell = load_cell(index, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let data =
        load_cell_data(index, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let cap =
        load_cell_capacity(index, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let lock = cell.lock();
    let type_args_len = cell
        .type_()
        .to_opt()
        .map(|type_script| type_script.args().raw_data().len());
    let occupied = occupied_shannons(lock.args().raw_data().len(), type_args_len, data.len());
    if cap < occupied {
        return Err(ProcessError::CapacityInsufficient.into());
    }
    Ok(())
}

/// 手续费只统计状态 lock 组（非库存 salt）。库存组把 Spore 容量转给受益人，不能算进 tx fee。
fn verify_state_fee_budget() -> Result<Option<&'static str>> {
    let input_indices = this_script_indices(Source::Input, ScriptPlace::Lock)?;
    let output_indices = this_script_indices(Source::Output, ScriptPlace::Lock)?;
    if input_indices.len() != 1 || output_indices.len() != 1 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    let in_cap = load_cell_capacity(input_indices[0], Source::Input)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let out_cap = load_cell_capacity(output_indices[0], Source::Output)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let this_debit = in_cap.saturating_sub(out_cap);
    let tx = load_transaction().map_err(|_| ProcessError::ProcessPairInvalid)?;
    let max_fee = fee_from_tx_molecule_len(tx.as_slice().len() as u64);
    if this_debit > max_fee {
        return Err(ProcessError::CapacityInsufficient.into());
    }

    let ours = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    let our_code = ours.code_hash();
    let our_ht = ours.hash_type();
    let aggregate = sum_positive_state_debits(&our_code, our_ht)?;
    let all_in = sum_capacity_all(Source::Input)?;
    let all_out = sum_capacity_all(Source::Output)?;
    let tx_fee = all_in
        .checked_sub(all_out)
        .ok_or(ProcessError::CapacityInsufficient)?;
    if tx_fee < aggregate {
        return Err(ProcessError::CapacityInsufficient.into());
    }
    Ok(None)
}

fn sum_positive_state_debits(
    code_hash: &ckb_std::ckb_types::packed::Byte32,
    hash_type: ckb_std::ckb_types::packed::Byte,
) -> core::result::Result<u64, ProcessError> {
    let mut groups: Vec<([u8; 32], u64, u64)> = Vec::new();
    for i in 0.. {
        match load_cell_lock(i, Source::Input) {
            Ok(lock) => {
                if &lock.code_hash() == code_hash && lock.hash_type() == hash_type {
                    let Ok(args) = ProcessLockArgs::decode(&lock.args().raw_data()) else {
                        continue;
                    };
                    if args.is_inventory() {
                        continue;
                    }
                    let hash: [u8; 32] = lock.calc_script_hash().unpack();
                    let c = load_cell_capacity(i, Source::Input)
                        .map_err(|_| ProcessError::ProcessPairInvalid)?;
                    match groups.iter_mut().find(|(h, _, _)| h == &hash) {
                        Some((_, in_sum, _)) => {
                            *in_sum = in_sum
                                .checked_add(c)
                                .ok_or(ProcessError::CapacityInsufficient)?;
                        }
                        None => groups.push((hash, c, 0)),
                    }
                }
            }
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    for i in 0.. {
        match load_cell_lock(i, Source::Output) {
            Ok(lock) => {
                if &lock.code_hash() == code_hash && lock.hash_type() == hash_type {
                    let hash: [u8; 32] = lock.calc_script_hash().unpack();
                    if let Some((_, _, out_sum)) = groups.iter_mut().find(|(h, _, _)| h == &hash) {
                        let c = load_cell_capacity(i, Source::Output)
                            .map_err(|_| ProcessError::ProcessPairInvalid)?;
                        *out_sum = out_sum
                            .checked_add(c)
                            .ok_or(ProcessError::CapacityInsufficient)?;
                    }
                }
            }
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    let mut aggregate = 0u64;
    for (_, in_sum, out_sum) in groups {
        aggregate = aggregate
            .checked_add(in_sum.saturating_sub(out_sum))
            .ok_or(ProcessError::CapacityInsufficient)?;
    }
    Ok(aggregate)
}

fn sum_capacity_all(source: Source) -> core::result::Result<u64, ProcessError> {
    let mut sum = 0u64;
    for i in 0.. {
        match load_cell_capacity(i, source) {
            Ok(c) => {
                sum = sum
                    .checked_add(c)
                    .ok_or(ProcessError::CapacityInsufficient)?;
            }
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    Ok(sum)
}

fn require_type_id_type(index: usize, source: Source) -> Result<[u8; 32]> {
    let typ = load_cell_type(index, source).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let Some(typ) = typ else {
        return Err(ProcessError::TypeIdInvalid.into());
    };
    let code_hash: [u8; 32] = typ.code_hash().unpack();
    let hash_type: u8 = typ.hash_type().into();
    if !is_type_id_script(&code_hash, hash_type) {
        return Err(ProcessError::TypeIdInvalid.into());
    }
    Ok(typ.calc_script_hash().unpack())
}

fn forbid_type_id_on_non_process_outputs(our_type_hash: &[u8; 32]) -> Result<()> {
    let process_script = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    for i in 0.. {
        match load_cell_type(i, Source::Output) {
            Ok(Some(typ)) => {
                let hash: [u8; 32] = typ.calc_script_hash().unpack();
                if &hash == our_type_hash {
                    let lock = load_cell_lock(i, Source::Output)
                        .map_err(|_| ProcessError::ProcessPairInvalid)?;
                    // 同一个 TYPE_ID 只能留在状态 lock 上，不能挂到库存或其它输出。
                    if lock.as_slice() != process_script.as_slice() {
                        return Err(ProcessError::TypeIdInvalid.into());
                    }
                }
            }
            Ok(None) => {}
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    Ok(())
}

fn our_process_type_id() -> core::result::Result<[u8; 32], ProcessError> {
    let typ = load_cell_type(0, Source::GroupInput)
        .or_else(|_| load_cell_type(0, Source::GroupOutput))
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let Some(typ) = typ else {
        return Err(ProcessError::TypeIdInvalid);
    };
    Ok(typ.calc_script_hash().unpack())
}

fn load_digest_intention(
) -> core::result::Result<(usize, CidArgs, BlindboxPayload, u64), ProcessError> {
    let our_type_hash = our_process_type_id()?;
    let expected_cid = our_process_lock_args()?;
    let mut found = None;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Input) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        let args = lock.args().raw_data();
        if args.len() <= PROCESS_TYPE_HASH_LEN {
            continue;
        }
        let Ok(cid) = CidArgs::decode(&args) else {
            continue;
        };
        if cid.process_type_hash != our_type_hash {
            continue;
        }
        let code_hash: [u8; 32] = lock.code_hash().unpack();
        let hash_type: u8 = lock.hash_type().into();
        if !expected_cid.matches_intention_lock(&code_hash, hash_type) {
            return Err(ProcessError::CidLockMismatch);
        }
        let capacity =
            load_cell_capacity(i, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let data =
            load_cell_data(i, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let type_script =
            load_cell_type(i, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let reason = classify_live_intention(&lock, capacity, type_script.as_ref(), &data);
        if reason != FILTER_ACCEPTED {
            return Err(ProcessError::UnsupportedAsset);
        }
        let payload = BlindboxPayload::decode(&cid.entry.payload.data)
            .map_err(|_| ProcessError::BeneficiaryMissing)?;
        if found.is_some() {
            return Err(ProcessError::BatchCountInvalid);
        }
        found = Some((i, cid, payload, capacity));
    }
    found.ok_or(ProcessError::BatchCountInvalid)
}

struct TypeKey {
    code: [u8; 32],
    hash_type: u8,
    args: Vec<u8>,
}

fn type_key(typ: &Option<Script>) -> Option<TypeKey> {
    typ.as_ref().map(|t| {
        let code: [u8; 32] = t.code_hash().unpack();
        let hash_type: u8 = t.hash_type().into();
        TypeKey {
            code,
            hash_type,
            args: t.args().raw_data().to_vec(),
        }
    })
}

fn type_ref(key: &TypeKey) -> cid_spore_blindbox_policy::TypeRef<'_> {
    (&key.code, key.hash_type, key.args.as_slice())
}

/// Non-inventory Process states of this binary, including other CID identities.
fn count_peer_states() -> Result<usize> {
    let ours = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    let mut n = 0usize;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Input) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        if lock.code_hash() != ours.code_hash() || lock.hash_type() != ours.hash_type() {
            continue;
        }
        let Ok(args) = ProcessLockArgs::decode(&lock.args().raw_data()) else {
            continue;
        };
        if args.is_inventory() {
            continue;
        }
        n = n.checked_add(1).ok_or(ProcessError::ProcessPairInvalid)?;
    }
    Ok(n)
}

fn count_inventory_inputs(expected: &ProcessLockArgs, process_script: &Script) -> Result<usize> {
    let mut n = 0usize;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Input) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        if lock.code_hash() != process_script.code_hash()
            || lock.hash_type() != process_script.hash_type()
        {
            continue;
        }
        let Ok(args) = ProcessLockArgs::decode(&lock.args().raw_data()) else {
            continue;
        };
        if args.is_inventory()
            && args.instance_salt == expected.instance_salt
            && args.cid_code_hash == expected.cid_code_hash
            && args.cid_hash_type == expected.cid_hash_type
        {
            n = n.checked_add(1).ok_or(ProcessError::InventoryLock)?;
        }
    }
    Ok(n)
}

fn count_tx_inputs() -> Result<usize> {
    let mut n = 0usize;
    for i in 0.. {
        match load_cell_capacity(i, Source::Input) {
            Ok(_) => {
                n = n.checked_add(1).ok_or(ProcessError::ProcessPairInvalid)?;
            }
            Err(SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    Ok(n)
}

/// Length of one cell's data without allocating it.
fn cell_data_len_at(index: usize, source: Source) -> Result<usize> {
    let mut probe = [0u8; 1];
    match syscalls::load_cell_data(&mut probe, 0, index, source) {
        Ok(len) => Ok(len),
        Err(SysError::LengthNotEnough(actual)) => Ok(actual),
        Err(_) => Err(ProcessError::ProcessPairInvalid.into()),
    }
}

fn load_data_exact(index: usize, source: Source, len: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    buf.resize(len, 0);
    if len == 0 {
        return Ok(buf);
    }
    match syscalls::load_cell_data(&mut buf, 0, index, source) {
        Ok(got) if got == len => Ok(buf),
        _ => Err(ProcessError::ProcessPairInvalid.into()),
    }
}

fn input_state_type_hash() -> Result<[u8; 32]> {
    let indices = this_script_indices(Source::Input, ScriptPlace::Lock)?;
    if indices.len() != 1 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    let typ =
        load_cell_type(indices[0], Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let typ = typ.ok_or(ProcessError::TypeIdInvalid)?;
    let code: [u8; 32] = typ.code_hash().unpack();
    let hash_type: u8 = typ.hash_type().into();
    if !is_type_id_script(&code, hash_type) {
        return Err(ProcessError::TypeIdInvalid.into());
    }
    Ok(typ.calc_script_hash().unpack())
}

fn verify_digest_outputs() -> Result<Option<&'static str>> {
    // Assembled shape is intention + state + the named box. An extra CID input
    // can otherwise satisfy the treasury output and turn its capacity into fee.
    if count_tx_inputs()? != 3 {
        return Err(ProcessError::UnexpectedInput.into());
    }
    let expected_cid = our_process_lock_args()?;
    let (_intent_idx, _cid, payload, intention_cap) = load_digest_intention()?;
    let state_type_hash = input_state_type_hash()?;
    let inventory = ProcessLockArgs::inventory(
        expected_cid.cid_code_hash,
        expected_cid.cid_hash_type,
        state_type_hash,
    );
    let process_script = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    let process_code: [u8; 32] = process_script.code_hash().unpack();
    if spore_beneficiary_rejected(
        &payload.beneficiary,
        &process_code,
        &expected_cid.cid_code_hash,
        expected_cid.cid_hash_type,
    ) {
        return Err(ProcessError::BeneficiaryMissing.into());
    }
    let mut output_count = 0usize;
    for i in 0.. {
        match load_cell_capacity(i, Source::Output) {
            Ok(_) => {
                output_count = output_count
                    .checked_add(1)
                    .ok_or(ProcessError::ProcessPairInvalid)?;
            }
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        }
    }
    // assemble 只产出：状态、货款、Spore。禁止其它输出被用来分摊货款。
    if output_count != 3 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }

    let mut box_input = None;
    for i in 0.. {
        let op = match load_input_out_point(i, Source::Input) {
            Ok(op) => op,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        let tx_hash: [u8; 32] = op.tx_hash().unpack();
        let index: u32 = op.index().unpack();
        if tx_hash == payload.box_out_point.tx_hash && index == payload.box_out_point.index {
            box_input = Some(i);
            break;
        }
    }
    let box_idx = box_input.ok_or(ProcessError::SporeTransferInvalid)?;
    let box_lock =
        load_cell_lock(box_idx, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
    if box_lock.code_hash() != process_script.code_hash()
        || box_lock.hash_type() != process_script.hash_type()
    {
        return Err(ProcessError::InventoryLock.into());
    }
    let box_type =
        load_cell_type(box_idx, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
    let box_len = cell_data_len_at(box_idx, Source::Input)?;
    if box_len > MAX_SPORE_DATA_LEN {
        return Err(ProcessError::SporeTransferInvalid.into());
    }
    let box_data = load_data_exact(box_idx, Source::Input, box_len)?;
    let box_cap =
        load_cell_capacity(box_idx, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
    if count_peer_states()? != 1 {
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    if count_inventory_inputs(&inventory, &process_script)? != 1 {
        return Err(ProcessError::InventoryLock.into());
    }
    let box_type_key = type_key(&box_type);
    classify_box_cell(
        &packed_to_script(&box_lock),
        box_type_key.as_ref().map(type_ref),
        box_data.len(),
        &inventory,
    )
    .map_err(|_| ProcessError::InventoryLock)?;

    let mut payment_ok = false;
    let mut spore_ok = false;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Output) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        // 只跳过重建后的那一个状态 cell。同 code hash 的库存输出不能混进来。
        if lock.as_slice() == process_script.as_slice() {
            continue;
        }
        let cap =
            load_cell_capacity(i, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let data_len = cell_data_len_at(i, Source::Output)?;
        if data_len > MAX_SPORE_DATA_LEN {
            return Err(ProcessError::SporeTransferInvalid.into());
        }
        let data = load_data_exact(i, Source::Output, data_len)?;
        let typ =
            load_cell_type(i, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let typ_key = type_key(&typ);
        if payment_matches_treasury(
            &packed_to_script(&lock),
            cap,
            typ.is_some(),
            &data,
            intention_cap,
        ) {
            if payment_ok {
                return Err(ProcessError::PaymentMismatch.into());
            }
            require_output_covers_occupied(i)?;
            payment_ok = true;
            continue;
        }
        if spore_transfer_matches(
            &packed_to_script(&lock),
            cap,
            typ_key.as_ref().map(type_ref),
            &data,
            &payload.beneficiary,
            box_cap,
            box_type_key.as_ref().map(type_ref),
            &box_data,
        ) {
            if spore_ok {
                return Err(ProcessError::SporeTransferInvalid.into());
            }
            require_output_covers_occupied(i)?;
            spore_ok = true;
            continue;
        }
        return Err(ProcessError::ProcessPairInvalid.into());
    }
    if !payment_ok {
        return Err(ProcessError::PaymentMismatch.into());
    }
    if !spore_ok {
        return Err(ProcessError::SporeTransferInvalid.into());
    }
    Ok(None)
}

/// 库存 lock 组：只允许烧掉 payload 指定的那一个盒子，且同一笔交易里必须有唯一的状态 Transfer。
fn verify_inventory_burn() -> Result<Option<&'static str>> {
    let input_count = count_tx_inputs()?;
    // A fourth input is the treasury-sharing refund. Fewer than three inputs
    // and no peer state is still a plain inventory failure (exit 43).
    if input_count > 3 || (input_count != 3 && count_peer_states()? > 0) {
        return Err(ProcessError::UnexpectedInput.into());
    }
    let input_indices = this_script_indices(Source::Input, ScriptPlace::Lock)?;
    let output_indices = this_script_indices(Source::Output, ScriptPlace::Lock)?;
    // All inventory cells share the same lock (salt = inv). More than one input
    // would let a single digest release or melt extra boxes.
    if input_indices.len() != 1 || !output_indices.is_empty() {
        return Err(ProcessError::InventoryLock.into());
    }

    let ours = load_script().map_err(|_| ProcessError::ProcessPairInvalid)?;
    let inv_args = our_process_lock_args()?;
    let this_op = load_input_out_point(input_indices[0], Source::Input)
        .map_err(|_| ProcessError::ProcessPairInvalid)?;
    let this_hash: [u8; 32] = this_op.tx_hash().unpack();
    let this_index: u32 = this_op.index().unpack();

    let bound_type_hash = inv_args
        .inventory_state_type_hash()
        .ok_or(ProcessError::InventoryLock)?;
    let mut peer_type_hash: Option<[u8; 32]> = None;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Input) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        if lock.code_hash() != ours.code_hash() || lock.hash_type() != ours.hash_type() {
            continue;
        }
        let Ok(args) = ProcessLockArgs::decode(&lock.args().raw_data()) else {
            continue;
        };
        if args.is_inventory() {
            continue;
        }
        if args.cid_code_hash != inv_args.cid_code_hash
            || args.cid_hash_type != inv_args.cid_hash_type
        {
            continue;
        }
        let typ = load_cell_type(i, Source::Input).map_err(|_| ProcessError::ProcessPairInvalid)?;
        let Some(typ) = typ else {
            continue;
        };
        let typ_code: [u8; 32] = typ.code_hash().unpack();
        let typ_ht: u8 = typ.hash_type().into();
        if !is_type_id_script(&typ_code, typ_ht) {
            continue;
        }
        let hash: [u8; 32] = typ.calc_script_hash().unpack();
        if hash != bound_type_hash {
            continue;
        }
        let mut state_out = false;
        for j in 0.. {
            let out_lock = match load_cell_lock(j, Source::Output) {
                Ok(l) => l,
                Err(ckb_std::error::SysError::IndexOutOfBound) => break,
                Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
            };
            if out_lock.as_slice() != lock.as_slice() {
                continue;
            }
            let out_typ =
                load_cell_type(j, Source::Output).map_err(|_| ProcessError::ProcessPairInvalid)?;
            let Some(out_typ) = out_typ else {
                continue;
            };
            let out_hash: [u8; 32] = out_typ.calc_script_hash().unpack();
            if out_hash == hash {
                state_out = true;
                break;
            }
        }
        if !state_out {
            return Err(ProcessError::InventoryLock.into());
        }
        if peer_type_hash.is_some() {
            return Err(ProcessError::InventoryLock.into());
        }
        peer_type_hash = Some(hash);
    }
    let type_hash = peer_type_hash.ok_or(ProcessError::InventoryLock)?;

    // Bind this burned cell to the unique Intention that names it.
    let expected_cid = inv_args;
    let mut found_box = false;
    for i in 0.. {
        let lock = match load_cell_lock(i, Source::Input) {
            Ok(lock) => lock,
            Err(ckb_std::error::SysError::IndexOutOfBound) => break,
            Err(_) => return Err(ProcessError::ProcessPairInvalid.into()),
        };
        let raw = lock.args().raw_data();
        if raw.len() <= PROCESS_TYPE_HASH_LEN {
            continue;
        }
        let Ok(cid) = CidArgs::decode(&raw) else {
            continue;
        };
        if cid.process_type_hash != type_hash {
            continue;
        }
        let code_hash: [u8; 32] = lock.code_hash().unpack();
        let hash_type: u8 = lock.hash_type().into();
        if !expected_cid.matches_intention_lock(&code_hash, hash_type) {
            return Err(ProcessError::CidLockMismatch.into());
        }
        let payload = BlindboxPayload::decode(&cid.entry.payload.data)
            .map_err(|_| ProcessError::BeneficiaryMissing)?;
        if payload.box_out_point.tx_hash != this_hash || payload.box_out_point.index != this_index {
            return Err(ProcessError::InventoryLock.into());
        }
        if found_box {
            return Err(ProcessError::BatchCountInvalid.into());
        }
        found_box = true;
    }
    if !found_box {
        return Err(ProcessError::InventoryLock.into());
    }
    Ok(None)
}
