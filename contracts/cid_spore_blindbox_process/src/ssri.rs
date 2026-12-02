extern crate alloc;

use crate::classify::{
    classify_live_intention, classify_packed_intention, filter_reason_to_process_error,
    packed_to_script,
};
use crate::host::{self, HostCell};
use crate::ProcessError;
use alloc::vec;
use alloc::vec::Vec;
use cid_intention_filter::{
    decode_filter_request, encode_filter_response, read_capped_from, FILTER_ACCEPTED,
    FILTER_STDIN_MAX,
};
use cid_protocol::{is_type_id_script, CidArgs};
use cid_spore_blindbox_policy::{
    classify_box_cell, digest_tx_molecule_len, fee_from_tx_molecule_len, occupied_shannons,
    pack_digest_transaction, pack_transfer_spore_witness, spore_beneficiary_rejected,
    spore_code_dep, treasury_lock, BlindboxPayload, DigestTx, MolDep, MolInput, MolOutput,
    MolScript, PackFailure, ProcessLockArgs, MAX_CODE_DEP_DATA_LEN, MAX_SPORE_DATA_LEN,
};
use ckb_cinnabar_verifier::ssri::{SsriArgs, SsriSource};
use ckb_std::ckb_types::packed::{
    Byte32, Bytes, CellDep, CellInput, CellOutput, OutPoint, Script, Transaction,
};
use ckb_std::ckb_types::prelude::*;

const BATCH_MIN: u32 = 1;
const BATCH_MAX: u32 = 1;

pub fn batch_handler(
    _src: &SsriSource,
    _args: SsriArgs,
) -> core::result::Result<Vec<u8>, ProcessError> {
    let mut output = Vec::with_capacity(8);
    output.extend_from_slice(&BATCH_MIN.to_le_bytes());
    output.extend_from_slice(&BATCH_MAX.to_le_bytes());
    Ok(output)
}

/// Filter 只看 Intention 自身。不调用 HostQuery，不因盒子 spent 给出 4–7。
pub fn filter_handler(
    _src: &SsriSource,
    _args: SsriArgs,
) -> core::result::Result<Vec<u8>, ProcessError> {
    let raw = read_stdin_capped(FILTER_STDIN_MAX)?;
    if raw.is_empty() {
        return encode_filter_response(&[]).map_err(|_| ProcessError::ReadFailed);
    }
    let req = decode_filter_request(&raw).map_err(|_| ProcessError::ReadFailed)?;
    let mut reasons = Vec::with_capacity(req.cells.len());
    for cell in &req.cells {
        reasons.push(classify_packed_intention(&cell.output, &cell.data));
    }
    encode_filter_response(&reasons).map_err(|_| ProcessError::ReadFailed)
}

pub fn assemble_handler(
    _src: &SsriSource,
    _args: SsriArgs,
) -> core::result::Result<Vec<u8>, ProcessError> {
    let draft_bytes = read_stdin_capped(16384)?;
    let draft = Transaction::from_slice(&draft_bytes).map_err(|_| ProcessError::ReadFailed)?;
    let raw = draft.raw();

    let mut loaded = Vec::new();
    for input in raw.inputs().into_iter() {
        let cell = host::get_cell_by_out_point(&input.previous_output())?;
        loaded.push((input, cell));
    }
    let _ = host::block_hash(0);

    if loaded.len() != 2 {
        return Err(ProcessError::IncompatibleBatch);
    }

    let mut intention_idx = None;
    let mut process_idx = None;
    for (idx, (_input, cell)) in loaded.iter().enumerate() {
        let args = cell.output.lock().args().raw_data();
        if CidArgs::decode(&args).is_ok() {
            intention_idx = Some(idx);
        } else if cell.output.type_().is_some() {
            process_idx = Some(idx);
        }
    }
    let intention_idx = intention_idx.ok_or(ProcessError::IncompatibleBatch)?;
    let process_idx = process_idx.ok_or(ProcessError::ReadFailed)?;
    if intention_idx == process_idx {
        return Err(ProcessError::IncompatibleBatch);
    }

    let process = &loaded[process_idx].1;
    let typ = process.cell_type().ok_or(ProcessError::TypeIdInvalid)?;
    let typ_code: [u8; 32] = typ.code_hash().unpack();
    let typ_ht: u8 = typ.hash_type().into();
    if !is_type_id_script(&typ_code, typ_ht) {
        return Err(ProcessError::TypeIdInvalid);
    }
    let process_type_hash: [u8; 32] = typ.calc_script_hash().unpack();

    let expected_cid = ProcessLockArgs::decode(&process.output.lock().args().raw_data())
        .map_err(|_| ProcessError::ProcessLockArgsInvalid)?;
    if expected_cid.is_inventory() {
        return Err(ProcessError::ProcessLockArgsInvalid);
    }

    let intention_cell = &loaded[intention_idx].1;
    let lock = intention_cell.output.lock();
    let code_hash: [u8; 32] = lock.code_hash().unpack();
    let hash_type: u8 = lock.hash_type().into();
    if !expected_cid.matches_intention_lock(&code_hash, hash_type) {
        return Err(ProcessError::CidLockMismatch);
    }
    let cid =
        CidArgs::decode(&lock.args().raw_data()).map_err(|_| ProcessError::BeneficiaryMissing)?;
    if cid.process_type_hash != process_type_hash {
        return Err(ProcessError::IncompatibleBatch);
    }
    let capacity: u64 = intention_cell.output.capacity().unpack();
    let type_script = intention_cell.output.type_().to_opt();
    let reason =
        classify_live_intention(&lock, capacity, type_script.as_ref(), &intention_cell.data);
    if reason != FILTER_ACCEPTED {
        return Err(
            filter_reason_to_process_error(reason).unwrap_or(ProcessError::IncompatibleBatch)
        );
    }
    let payload = BlindboxPayload::decode(&cid.entry.payload.data)
        .map_err(|_| ProcessError::BeneficiaryMissing)?;

    let box_op = packed_out_point(&payload.box_out_point.tx_hash, payload.box_out_point.index);
    // Lock, type, and length before any full copy of the Spore payload.
    let box_output = host::get_live_output(&box_op)?;
    let process_lock = process.output.lock();
    let process_code: [u8; 32] = process_lock.code_hash().unpack();
    let process_ht: u8 = process_lock.hash_type().into();
    let box_lock = box_output.lock();
    let box_code: [u8; 32] = box_lock.code_hash().unpack();
    let box_ht: u8 = box_lock.hash_type().into();
    if box_code != process_code || box_ht != process_ht {
        return Err(ProcessError::InventoryLock);
    }
    let inventory = ProcessLockArgs::inventory(
        expected_cid.cid_code_hash,
        expected_cid.cid_hash_type,
        process_type_hash,
    );
    let box_type = box_output.type_().to_opt();
    let type_code: Option<[u8; 32]> = box_type.as_ref().map(|t| t.code_hash().unpack());
    let type_ht: Option<u8> = box_type.as_ref().map(|t| t.hash_type().into());
    let type_args = box_type.as_ref().map(|t| t.args().raw_data().to_vec());
    let typ_ref = match (type_code.as_ref(), type_ht, type_args.as_deref()) {
        (Some(code), Some(ht), Some(args)) => Some((code, ht, args)),
        _ => None,
    };
    let data_len = host::cell_data_len(&box_op)?;
    if data_len > MAX_SPORE_DATA_LEN {
        return Err(ProcessError::SporeTransferInvalid);
    }
    classify_box_cell(&packed_to_script(&box_lock), typ_ref, data_len, &inventory)
        .map_err(|_| ProcessError::InventoryLock)?;

    let beneficiary = packed_script(&payload.beneficiary)?;
    if spore_beneficiary_rejected(
        &payload.beneficiary,
        &process_code,
        &expected_cid.cid_code_hash,
        expected_cid.cid_hash_type,
    ) {
        return Err(ProcessError::BeneficiaryMissing);
    }
    let treasury = packed_script(&treasury_lock())?;

    let mut inputs: Vec<CellInput> = raw.inputs().into_iter().collect();
    // draft 里如果已经花了同一个 OutPoint，再追加一次会变成共识非法的重复输入。
    if inputs
        .iter()
        .any(|input| input.previous_output().as_slice() == box_op.as_slice())
    {
        return Err(ProcessError::SporeTransferInvalid);
    }
    inputs.push(
        CellInput::new_builder()
            .previous_output(box_op.clone())
            .build(),
    );
    let typ = box_output
        .type_()
        .to_opt()
        .ok_or(ProcessError::SporeTransferInvalid)?;
    let typ_args = typ.args().raw_data();
    if typ_args.len() != 32 {
        return Err(ProcessError::SporeTransferInvalid);
    }
    let mut spore_id = [0u8; 32];
    spore_id.copy_from_slice(&typ_args);
    let script_hash: [u8; 32] = typ.calc_script_hash().unpack();
    // A replacement dep is hashed and dropped before the transaction buffer exists.
    let cell_deps = ensure_spore_code_dep(raw.cell_deps(), typ.code_hash().as_slice())?;
    let cobuild = pack_transfer_spore_witness(
        &[0u8; 32],
        &script_hash,
        &spore_id,
        box_output.lock().as_slice(),
        beneficiary.as_slice(),
    );

    let intention_cap: u64 = capacity;
    let spore_out = box_output.clone().as_builder().lock(beneficiary).build();
    let box_cap: u64 = box_output.capacity().unpack();
    let spore_occupied = occupied_capacity_shannons(&spore_out, data_len);
    if box_cap < spore_occupied {
        return Err(ProcessError::CapacityInsufficient);
    }
    let payment_out = CellOutput::new_builder()
        .capacity(pack_u64(intention_cap))
        .lock(treasury)
        .build();

    let process_cap: u64 = process.output.capacity().unpack();
    let occupied = occupied_capacity_shannons(&process.output, process.data.len());
    let deps_mol = mol_deps(&cell_deps);
    let headers = header_hashes(&raw);
    let inputs_mol = mol_inputs(&inputs);
    let mut witness_refs: Vec<&[u8]> = vec![&[]; inputs.len()];
    let last = witness_refs.len().saturating_sub(1);
    witness_refs[last] = cobuild.as_slice();
    let version: u32 = raw.version().unpack();
    // Capacity is a fixed-width integer, so this length is the final molecule length.
    let provisional = [
        OwnedOutput::from_output(&process.output),
        OwnedOutput::from_output(&payment_out),
        OwnedOutput::from_output(&spore_out),
    ];
    let tx_len = {
        let provisional_mol = [
            provisional[0].mol(),
            provisional[1].mol(),
            provisional[2].mol(),
        ];
        digest_tx_molecule_len(&DigestTx {
            version,
            deps: &deps_mol,
            header_deps: &headers,
            inputs: &inputs_mol,
            outputs: &provisional_mol,
            process_data: &process.data,
            payment_data: &[],
            spore_len: data_len,
            witnesses: &witness_refs,
        })
        .map_err(|_| ProcessError::CapacityInsufficient)?
    };
    let fee = fee_from_tx_molecule_len(tx_len as u64);
    let recreate_cap = process_cap
        .checked_sub(fee)
        .ok_or(ProcessError::CapacityInsufficient)?;
    if recreate_cap < occupied {
        return Err(ProcessError::CapacityInsufficient);
    }
    let mut recreate = provisional[0].clone();
    recreate.capacity = recreate_cap;
    let finals = [recreate, provisional[1].clone(), provisional[2].clone()];
    let final_mol = [finals[0].mol(), finals[1].mol(), finals[2].mol()];
    let packed = pack_digest_transaction(
        &DigestTx {
            version,
            deps: &deps_mol,
            header_deps: &headers,
            inputs: &inputs_mol,
            outputs: &final_mol,
            process_data: &process.data,
            payment_data: &[],
            spore_len: data_len,
            witnesses: &witness_refs,
        },
        |hole| host::read_cell_data_into(&box_op, hole),
    )
    .map_err(|err| match err {
        PackFailure::Overflow => ProcessError::CapacityInsufficient,
        PackFailure::Write(err) => err,
    })?;
    Ok(packed)
}

trait HostCellExt {
    fn cell_type(&self) -> Option<Script>;
}

impl HostCellExt for HostCell {
    fn cell_type(&self) -> Option<Script> {
        self.output.type_().to_opt()
    }
}

fn pack_u32(v: u32) -> ckb_std::ckb_types::packed::Uint32 {
    v.pack()
}

fn pack_u64(v: u64) -> ckb_std::ckb_types::packed::Uint64 {
    v.pack()
}

fn packed_out_point(tx_hash: &[u8; 32], index: u32) -> OutPoint {
    OutPoint::new_builder()
        .tx_hash(Byte32::from_slice(tx_hash).expect("tx hash"))
        .index(pack_u32(index))
        .build()
}

fn packed_script(script: &cid_protocol::Script) -> Result<Script, ProcessError> {
    if !cid_spore_blindbox_policy::is_supported_script_hash_type(script.hash_type) {
        return Err(ProcessError::BeneficiaryMissing);
    }
    Ok(Script::new_builder()
        .code_hash(
            Byte32::from_slice(&script.code_hash).map_err(|_| ProcessError::BeneficiaryMissing)?,
        )
        .hash_type(script.hash_type)
        .args(Bytes::from(script.args.clone()))
        .build())
}

/// 与 `CellOutput::occupied_capacity` 相同。分子表头不计入 occupied。
fn occupied_capacity_shannons(output: &CellOutput, data_len: usize) -> u64 {
    let lock = output.lock();
    let type_args_len = output
        .type_()
        .to_opt()
        .map(|type_script| type_script.args().raw_data().len());
    occupied_shannons(lock.args().raw_data().len(), type_args_len, data_len)
}

/// Keep a draft code dep whose cell data matches the Spore type hash.
/// The pinned outpoint is only the fallback. A dep_group at that outpoint does
/// not count. Missing or oversized cells are not matches and do not abort.
fn ensure_spore_code_dep(
    deps: ckb_std::ckb_types::packed::CellDepVec,
    type_code_hash: &[u8],
) -> Result<Vec<CellDep>, ProcessError> {
    let wanted = spore_code_dep(type_code_hash).ok_or(ProcessError::SporeTransferInvalid)?;
    let mut all: Vec<CellDep> = deps.into_iter().collect();
    let pinned = all.iter().any(|dep| {
        let op = dep.out_point();
        let hash: [u8; 32] = op.tx_hash().unpack();
        let index: u32 = op.index().unpack();
        let dep_type: u8 = dep.dep_type().into();
        hash == wanted.tx_hash && index == wanted.index && dep_type == 0
    });
    if pinned {
        return Ok(all);
    }
    let replacement = all.iter().any(|dep| {
        let dep_type: u8 = dep.dep_type().into();
        dep_type == 0 && code_dep_data_matches(dep, type_code_hash)
    });
    if !replacement {
        all.push(
            CellDep::new_builder()
                .out_point(packed_out_point(&wanted.tx_hash, wanted.index))
                .dep_type(0u8)
                .build(),
        );
    }
    Ok(all)
}

fn code_dep_data_matches(dep: &CellDep, code_hash: &[u8]) -> bool {
    let op = dep.out_point();
    let len = match host::cell_data_len(&op) {
        Ok(len) => len,
        Err(_) => return false,
    };
    if len == 0 || len > MAX_CODE_DEP_DATA_LEN {
        return false;
    }
    let mut data = alloc::vec![0u8; len];
    if host::read_cell_data_into(&op, &mut data).is_err() {
        return false;
    }
    ckb_hash::blake2b_256(&data).as_slice() == code_hash
}

#[derive(Clone)]
struct OwnedScript {
    code_hash: [u8; 32],
    hash_type: u8,
    args: Vec<u8>,
}

impl OwnedScript {
    fn from_script(script: &Script) -> Self {
        Self {
            code_hash: script.code_hash().unpack(),
            hash_type: script.hash_type().into(),
            args: script.args().raw_data().to_vec(),
        }
    }

    fn mol(&self) -> MolScript<'_> {
        MolScript {
            code_hash: self.code_hash,
            hash_type: self.hash_type,
            args: &self.args,
        }
    }
}

#[derive(Clone)]
struct OwnedOutput {
    capacity: u64,
    lock: OwnedScript,
    type_script: Option<OwnedScript>,
}

impl OwnedOutput {
    fn from_output(output: &CellOutput) -> Self {
        Self {
            capacity: output.capacity().unpack(),
            lock: OwnedScript::from_script(&output.lock()),
            type_script: output
                .type_()
                .to_opt()
                .map(|t| OwnedScript::from_script(&t)),
        }
    }

    fn mol(&self) -> MolOutput<'_> {
        MolOutput {
            capacity: self.capacity,
            lock: self.lock.mol(),
            type_script: self.type_script.as_ref().map(OwnedScript::mol),
        }
    }
}

fn mol_deps(deps: &[CellDep]) -> Vec<MolDep> {
    deps.iter()
        .map(|dep| {
            let op = dep.out_point();
            MolDep {
                tx_hash: op.tx_hash().unpack(),
                index: op.index().unpack(),
                dep_type: dep.dep_type().into(),
            }
        })
        .collect()
}

fn mol_inputs(inputs: &[CellInput]) -> Vec<MolInput> {
    inputs
        .iter()
        .map(|input| {
            let op = input.previous_output();
            MolInput {
                since: input.since().unpack(),
                tx_hash: op.tx_hash().unpack(),
                index: op.index().unpack(),
            }
        })
        .collect()
}

fn header_hashes(raw: &ckb_std::ckb_types::packed::RawTransaction) -> Vec<[u8; 32]> {
    raw.header_deps()
        .into_iter()
        .map(|hash| hash.unpack())
        .collect()
}

fn read_stdin_capped(max: usize) -> Result<Vec<u8>, ProcessError> {
    read_capped_from(max, |dst| {
        ckb_std::syscalls::read(0, dst).map_err(|_| cid_intention_filter::CappedReadError::Read)
    })
    .map_err(|_| ProcessError::ReadFailed)
}
