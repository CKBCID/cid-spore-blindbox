//! Native CKB-VM checks with the deployed testnet CID and Spore binaries.

use std::sync::Arc;

use ::ckb_types::prelude::Entity as HostEntity;

use cid_process_executor::{MockHost, ProcessExecutor};
use cid_protocol::{CidArgs, Payload, Script as CidScript};
use cid_spore_blindbox_policy::{
    occupied_shannons, pack_bytes, pack_table, treasury_lock, BlindboxPayload, BoxOutPoint,
    ProcessLockArgs, CID_V0_1_4_DATA_HASH, MAX_SPORE_DATA_LEN, MIN_DEPOSIT_CAPACITY,
    SPORE_TESTNET_DEP_TX_HASH, SPORE_TYPE_CODE_HASH_TESTNET,
};
use ckb_chain_spec::consensus::ConsensusBuilder;
use ckb_cinnabar_calculator::re_exports::ckb_hash::blake2b_256;
use ckb_cinnabar_calculator::re_exports::ckb_types::{
    self,
    core::{
        cell::{CellMeta, CellMetaBuilder, ResolvedTransaction},
        hardfork::{HardForks, CKB2021, CKB2023},
        HeaderBuilder, HeaderView, ScriptHashType,
    },
    packed::{
        self, Byte32, CellDep, CellInput, CellOutput, OutPoint, RawTransaction, Script, Transaction,
    },
    prelude::*,
};
use ckb_cinnabar_calculator::simulation::{always_success_script, FakeRpcClient, ALWAYS_SUCCESS};
use ckb_cinnabar_calculator::skeleton::{
    CellDepEx, CellInputEx, CellOutputEx, TransactionSkeleton, WitnessEx,
};
use ckb_cinnabar_calculator::TYPE_ID_CODE_HASH;
use ckb_script::{ScriptError, ScriptGroup, TransactionScriptsVerifier, TxVerifyEnv};
use ckb_traits::{CellDataProvider, ExtensionProvider, HeaderProvider};

use crate::load_process_binary;

const MAX_CYCLES: u64 = 1_000_000_000;
const DATA1: u8 = ScriptHashType::Data1 as u8;
const CAP: u64 = 100_000_000_000;

#[derive(Clone)]
struct Loader {
    resolved: Arc<ResolvedTransaction>,
}

impl CellDataProvider for Loader {
    fn get_cell_data(&self, out_point: &packed::OutPoint) -> Option<ckb_types::bytes::Bytes> {
        self.meta(out_point)
            .and_then(|meta| meta.mem_cell_data.clone())
    }

    fn get_cell_data_hash(&self, out_point: &packed::OutPoint) -> Option<Byte32> {
        self.meta(out_point)
            .and_then(|meta| meta.mem_cell_data_hash.clone())
    }
}

impl HeaderProvider for Loader {
    fn get_header(&self, _hash: &Byte32) -> Option<HeaderView> {
        None
    }
}

impl ExtensionProvider for Loader {
    fn get_block_extension(&self, _hash: &Byte32) -> Option<packed::Bytes> {
        None
    }
}

impl Loader {
    fn meta(&self, out_point: &packed::OutPoint) -> Option<&CellMeta> {
        self.resolved
            .resolved_inputs
            .iter()
            .chain(self.resolved.resolved_cell_deps.iter())
            .find(|meta| &meta.out_point == out_point)
    }
}

fn process_elf() -> Vec<u8> {
    load_process_binary().expect("process ELF; run make build")
}

fn spore_binary() -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("binaries/spore_testnet_0.2.2-beta.2");
    let raw = std::fs::read(&path).expect("checked-in testnet spore binary");
    assert_eq!(
        blake2b_256(&raw),
        SPORE_TYPE_CODE_HASH_TESTNET,
        "binary data hash drifted from the published testnet code hash"
    );
    raw
}

fn spore_payload(content_type: &str, content: &[u8]) -> Vec<u8> {
    // BytesOpt::None is four zero bytes. Omitting the field is a different encoding.
    let none = [0u8; 4];
    pack_table(&[
        &pack_bytes(content_type.as_bytes()),
        &pack_bytes(content),
        none.as_slice(),
    ])
}

fn out_point(tx_hash: [u8; 32], index: u32) -> OutPoint {
    OutPoint::new_builder()
        .tx_hash(tx_hash.pack())
        .index(index)
        .build()
}

fn packed_cid_script(script: &CidScript) -> Script {
    Script::new_builder()
        .code_hash(script.code_hash.pack())
        .hash_type(script.hash_type)
        .args(script.args.pack())
        .build()
}

fn cell_output(capacity: u64, lock: Script, type_script: Option<Script>) -> CellOutput {
    CellOutput::new_builder()
        .capacity(capacity)
        .lock(lock)
        .type_(type_script.pack())
        .build()
}

fn install_code(
    rpc: &mut FakeRpcClient,
    name: &str,
    tx_hash: [u8; 32],
    data: Vec<u8>,
) -> CellDepEx {
    let lock = always_success_script(vec![]);
    let output = cell_output(CAP, lock, None);
    let cell = CellOutputEx::new(output, data);
    rpc.insert_fake_cell(out_point(tx_hash, 0), cell, None);
    CellDepEx::new_from_outpoint(
        rpc,
        name.into(),
        tx_hash,
        0,
        ckb_cinnabar_calculator::types::DepType::Code,
        true,
    )
    .expect("code dep from FakeRpc")
}

fn input_cell(op: OutPoint, output: CellOutput, data: Vec<u8>) -> CellInputEx {
    let input = CellInput::new_builder().previous_output(op).build();
    CellInputEx::new(input, output, Some(data))
}

fn is_type_id(script: &Script) -> bool {
    script.code_hash().as_slice() == TYPE_ID_CODE_HASH.as_slice()
        && u8::from(script.hash_type()) == ScriptHashType::Type as u8
}

fn group_exit(
    verifier: &TransactionScriptsVerifier<Loader>,
    group: &ScriptGroup,
) -> Result<i8, String> {
    if is_type_id(&group.script) {
        return match verifier.verify_single(
            group.group_type,
            &group.script.calc_script_hash(),
            MAX_CYCLES,
        ) {
            Ok(_) => Ok(0),
            Err(error) => Err(format!("type id: {error}")),
        };
    }
    match verifier.detailed_run(group, MAX_CYCLES) {
        Ok(result) => Ok(result.exit_code),
        Err(ScriptError::ValidationFailure(_, code)) => Ok(code),
        Err(error) => Err(format!("{error}")),
    }
}

fn run_vm(skeleton: TransactionSkeleton, rpc: &FakeRpcClient, expect: impl Fn(&[u8; 32]) -> i8) {
    let resolved = skeleton
        .into_resolved_transaction(rpc)
        .expect("resolve skeleton");
    let verifier = vm_verifier(resolved);
    assert!(
        verifier.groups().next().is_some(),
        "transaction had no script groups"
    );
    for (_hash, group) in verifier.groups() {
        let code: [u8; 32] = group.script.code_hash().unpack();
        let got = group_exit(&verifier, group)
            .unwrap_or_else(|err| panic!("script {:02x?} failed to run: {err}", &code[..4]));
        assert_eq!(
            got,
            expect(&code),
            "exit code for code hash {:02x?}",
            &code[..4]
        );
    }
}

fn vm_verifier(resolved: ResolvedTransaction) -> TransactionScriptsVerifier<Loader> {
    let resolved = Arc::new(resolved);
    let consensus = Arc::new(
        ConsensusBuilder::default()
            .hardfork_switch(HardForks {
                ckb2021: CKB2021::new_dev_default(),
                ckb2023: CKB2023::new_dev_default(),
            })
            .build(),
    );
    let tip = HeaderBuilder::default().number(0).build();
    let env = Arc::new(TxVerifyEnv::new_submit(&tip));
    TransactionScriptsVerifier::new_with_debug_printer(
        Arc::clone(&resolved),
        Loader {
            resolved: Arc::clone(&resolved),
        },
        consensus,
        env,
        Arc::new(|_id, msg| eprintln!("[contract debug] {msg}")),
    )
}

fn type_id(tag: [u8; 32]) -> Script {
    Script::new_builder()
        .code_hash(TYPE_ID_CODE_HASH.pack())
        .hash_type(ScriptHashType::Type)
        .args(tag.as_slice().pack())
        .build()
}

fn assembled_digest(
    data_len: usize,
    listing_price: impl FnOnce(u64) -> u64,
) -> ResolvedTransaction {
    let elf = process_elf();
    let cid = include_bytes!("../binaries/cid_testnet_v0.1.4");
    assert_eq!(blake2b_256(cid), CID_V0_1_4_DATA_HASH);
    let cid_code_type = type_id([0x11; 32]);
    let cid_hash: [u8; 32] = cid_code_type.calc_script_hash().unpack();
    let process_code_type = type_id([0x12; 32]);
    let process_hash: [u8; 32] = process_code_type.calc_script_hash().unpack();
    let state_type = type_id([0x99; 32]);
    let state_type_hash: [u8; 32] = state_type.calc_script_hash().unpack();
    let type_hash_type = ScriptHashType::Type as u8;
    let beneficiary = always_success_script(vec![0xB1]);
    let lock = |args: ProcessLockArgs| {
        packed_cid_script(&CidScript {
            code_hash: process_hash,
            hash_type: type_hash_type,
            args: args.encode().unwrap(),
        })
    };
    let state_lock = lock(ProcessLockArgs::new(cid_hash, type_hash_type, vec![0x01]));
    let payload_overhead = spore_payload("text/plain", b"").len();
    let spore_data = spore_payload("text/plain", &vec![b'a'; data_len - payload_overhead]);
    let inventory_args =
        |price| ProcessLockArgs::inventory(cid_hash, type_hash_type, state_type_hash, price);
    let args_len = inventory_args(0).encode().unwrap().len();
    let box_capacity = occupied_shannons(args_len, Some(32), spore_data.len()).max(CAP);
    let minimum_price = listing_price(box_capacity);
    let payment = minimum_price.max(box_capacity);
    let inventory = lock(inventory_args(minimum_price));
    let spore_type = Script::new_builder()
        .code_hash(SPORE_TYPE_CODE_HASH_TESTNET.pack())
        .hash_type(ScriptHashType::Data1)
        .args([0x51u8; 32].as_slice().pack())
        .build();
    let box_hash = [0x44; 32];
    let box_op = out_point(box_hash, 0);
    let payload = BlindboxPayload {
        beneficiary: CidScript {
            code_hash: beneficiary.code_hash().unpack(),
            hash_type: beneficiary.hash_type().into(),
            args: beneficiary.args().raw_data().to_vec(),
        },
        box_out_point: BoxOutPoint {
            tx_hash: box_hash,
            index: 0,
        },
    };
    let intention_lock = packed_cid_script(&CidScript {
        code_hash: cid_hash,
        hash_type: type_hash_type,
        args: CidArgs::new(
            state_type_hash,
            payload.beneficiary.clone(),
            Payload {
                data: payload.encode().unwrap(),
            },
        )
        .encode()
        .unwrap(),
    });
    let cells = [
        (
            out_point([0x02; 32], 0),
            cell_output(payment, intention_lock, None),
            vec![],
        ),
        (
            out_point([0x01; 32], 0),
            cell_output(CAP, state_lock, Some(state_type)),
            vec![],
        ),
        (
            box_op,
            cell_output(box_capacity, inventory, Some(spore_type)),
            spore_data,
        ),
    ];
    let deps = [
        (out_point([0x11; 32], 0), Some(cid_code_type), cid.to_vec()),
        (
            out_point([0x12; 32], 0),
            Some(process_code_type),
            elf.clone(),
        ),
        (
            out_point(SPORE_TESTNET_DEP_TX_HASH, 0),
            None,
            spore_binary(),
        ),
    ];

    let host = MockHost::new();
    for (op, output, data) in &cells {
        host.insert_cell(
            ::ckb_types::packed::OutPoint::from_slice(op.as_slice()).unwrap(),
            ::ckb_types::packed::CellOutput::from_slice(output.as_slice()).unwrap(),
            data.clone(),
        );
    }
    let draft = Transaction::new_builder()
        .raw(
            RawTransaction::new_builder()
                .inputs(
                    cells[..2]
                        .iter()
                        .map(|(op, _, _)| {
                            CellInput::new_builder().previous_output(op.clone()).build()
                        })
                        .collect::<Vec<_>>(),
                )
                .cell_deps(
                    deps[..2]
                        .iter()
                        .map(|(op, _, _)| CellDep::new_builder().out_point(op.clone()).build())
                        .collect::<Vec<_>>(),
                )
                .build(),
        )
        .build();
    let assembled = ProcessExecutor::new(elf)
        .assemble(draft.as_slice(), host)
        .unwrap();
    let tx = Transaction::from_slice(assembled.as_molecule_bytes()).unwrap();
    let raw = tx.raw();

    assert_eq!(raw.inputs().len(), cells.len());
    assert_eq!(raw.cell_deps().len(), deps.len());
    assert_eq!(
        raw.outputs_data().get(2).unwrap().raw_data().len(),
        data_len
    );
    assert_eq!(
        raw.outputs().get(1).unwrap().lock(),
        packed_cid_script(&treasury_lock())
    );
    let payment_capacity: u64 = raw.outputs().get(1).unwrap().capacity().unpack();
    assert_eq!(payment_capacity, payment);
    let state_out_capacity: u64 = raw.outputs().get(0).unwrap().capacity().unpack();
    assert_eq!(CAP - state_out_capacity, (tx.as_slice().len() + 4) as u64);

    let resolved_inputs = raw
        .inputs()
        .into_iter()
        .zip(cells)
        .map(|(input, (op, output, data))| {
            assert_eq!(input.previous_output(), op);
            CellMetaBuilder::from_cell_output(output, data.into())
                .out_point(op)
                .build()
        })
        .collect();
    let resolved_cell_deps = raw
        .cell_deps()
        .into_iter()
        .zip(deps)
        .map(|(dep, (op, typ, code))| {
            assert_eq!(dep.out_point(), op);
            let output = cell_output(CAP, always_success_script(vec![]), typ);
            CellMetaBuilder::from_cell_output(output, code.into())
                .out_point(op)
                .build()
        })
        .collect();

    ResolvedTransaction {
        transaction: tx.into_view(),
        resolved_inputs,
        resolved_cell_deps,
        resolved_dep_groups: vec![],
    }
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_runs_assembled_digest_with_real_cid_and_spore_at_the_size_limit() {
    let verifier = vm_verifier(assembled_digest(MAX_SPORE_DATA_LEN, |capacity| {
        capacity + CAP
    }));
    assert_eq!(verifier.groups().count(), 5);
    verifier
        .verify(MAX_CYCLES)
        .expect("all digest scripts pass");
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_state_lock_rejects_cid_beneficiaries_in_the_intention() {
    let resolved = assembled_digest(256, |capacity| capacity + CAP);
    let intention_lock = resolved.resolved_inputs[0].cell_output.lock();
    let mut cid = CidArgs::decode(&intention_lock.args().raw_data()).unwrap();
    let mut payload = BlindboxPayload::decode(&cid.entry.payload.data).unwrap();
    for (code_hash, hash_type) in [
        (
            intention_lock.code_hash().unpack(),
            intention_lock.hash_type().into(),
        ),
        (CID_V0_1_4_DATA_HASH, ScriptHashType::Data2 as u8),
    ] {
        payload.beneficiary.code_hash = code_hash;
        payload.beneficiary.hash_type = hash_type;
        cid.entry.payload.data = payload.encode().unwrap();
        let lock = intention_lock
            .clone()
            .as_builder()
            .args(cid.encode().unwrap().pack())
            .build();
        let mut case = resolved.clone();
        let input = &mut case.resolved_inputs[0].cell_output;
        *input = input.clone().as_builder().lock(lock).build();
        assert_input_lock_exit(case, 1, 34);
    }
}

fn check_digest_rejects_underpayment(listing_price: impl FnOnce(u64) -> u64) {
    let mut resolved = assembled_digest(256, listing_price);
    let payment_input = &mut resolved.resolved_inputs[0].cell_output;
    let payment: u64 = payment_input.capacity().unpack();
    assert!(payment > MIN_DEPOSIT_CAPACITY);
    let below_floor = payment - 1;
    *payment_input = payment_input
        .clone()
        .as_builder()
        .capacity(below_floor)
        .build();
    let tx = resolved.transaction.data();
    let raw = tx.raw();
    let mut outputs: Vec<_> = raw.outputs().into_iter().collect();
    outputs[1] = outputs[1]
        .clone()
        .as_builder()
        .capacity(below_floor)
        .build();
    let raw = raw.as_builder().outputs(outputs).build();
    resolved.transaction = tx.as_builder().raw(raw).build().into_view();
    assert_input_lock_exit(resolved, 1, 33);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_rejects_payment_below_the_box_capacity() {
    check_digest_rejects_underpayment(|_| MIN_DEPOSIT_CAPACITY);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_rejects_payment_below_the_listing_price() {
    check_digest_rejects_underpayment(|capacity| capacity + CAP);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_rejects_inventory_bound_to_a_different_state() {
    let mut resolved = assembled_digest(256, |capacity| capacity + CAP);
    let inventory = &mut resolved.resolved_inputs[2].cell_output;
    let lock = inventory.lock();
    let args = ProcessLockArgs::decode(&lock.args().raw_data()).unwrap();
    let terms = args.inventory_terms().unwrap();
    let other_state = type_id([0x98; 32]).calc_script_hash().unpack();
    let other_args = ProcessLockArgs::inventory(
        args.cid_code_hash,
        args.cid_hash_type,
        other_state,
        terms.minimum_price,
    );
    let other_lock = lock
        .as_builder()
        .args(other_args.encode().unwrap().pack())
        .build();
    *inventory = inventory.clone().as_builder().lock(other_lock).build();

    assert_input_lock_exit(resolved.clone(), 1, 43);
    assert_input_lock_exit(resolved, 2, 43);
}

fn assert_input_lock_exit(resolved: ResolvedTransaction, input_index: usize, expected: i8) {
    let lock_hash = resolved.resolved_inputs[input_index]
        .cell_output
        .calc_lock_hash();
    let verifier = vm_verifier(resolved);
    let (_, group) = verifier
        .groups()
        .find(|(_, group)| group.script.calc_script_hash() == lock_hash)
        .expect("input lock script group");
    assert_eq!(group_exit(&verifier, group).unwrap(), expected);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_inventory_burn_without_state_exits_43() {
    let elf = process_elf();
    let process_hash = blake2b_256(&elf);
    let mut rpc = FakeRpcClient::default();
    let process_dep = install_code(&mut rpc, "process", [0x10; 32], elf);
    let inventory = packed_cid_script(&CidScript {
        code_hash: process_hash,
        hash_type: DATA1,
        args: ProcessLockArgs::inventory([0xC1; 32], 1, [0x32; 32], CAP)
            .encode()
            .unwrap(),
    });
    let skeleton = TransactionSkeleton {
        inputs: vec![input_cell(
            out_point([0x44; 32], 0),
            cell_output(CAP, inventory, None),
            vec![1],
        )],
        outputs: vec![],
        celldeps: vec![process_dep],
        witnesses: vec![WitnessEx::default()],
        headerdeps: vec![],
    };
    run_vm(skeleton, &rpc, |code| {
        assert_eq!(code, &process_hash);
        43
    });
}

fn check_state_top_up(authorized: bool, change_capacity: u64) {
    let elf = process_elf();
    let process_hash = blake2b_256(&elf);
    let funder = always_success_script(vec![0x32]);
    let authorized_hash = if authorized {
        funder.calc_script_hash()
    } else {
        always_success_script(vec![0x33]).calc_script_hash()
    };
    let mut salt = cid_spore_blindbox_policy::TOP_UP_SALT.to_vec();
    salt.extend_from_slice(authorized_hash.as_slice());
    let state_lock = packed_cid_script(&CidScript {
        code_hash: process_hash,
        hash_type: DATA1,
        args: ProcessLockArgs::new([0xC1; 32], 1, salt).encode().unwrap(),
    });
    let state_type = type_id([0x99; 32]);
    let mut rpc = FakeRpcClient::default();
    let process_dep = install_code(&mut rpc, "process", [0x10; 32], elf);
    let funder_dep = install_code(&mut rpc, "funder", [0x30; 32], ALWAYS_SUCCESS.to_vec());
    let state_capacity = occupied_shannons(state_lock.args().raw_data().len(), Some(32), 0);
    let mut outputs = vec![CellOutputEx::new(
        cell_output(
            state_capacity + CAP - change_capacity - 1_000,
            state_lock.clone(),
            Some(state_type.clone()),
        ),
        vec![],
    )];
    if change_capacity != 0 {
        outputs.insert(
            0,
            CellOutputEx::new(cell_output(change_capacity, funder.clone(), None), vec![]),
        );
    }
    let skeleton = TransactionSkeleton {
        inputs: vec![
            input_cell(
                out_point([0x01; 32], 0),
                cell_output(state_capacity, state_lock, Some(state_type)),
                vec![],
            ),
            input_cell(
                out_point([0x02; 32], 0),
                cell_output(CAP, funder, None),
                vec![],
            ),
        ],
        outputs,
        celldeps: vec![process_dep, funder_dep],
        witnesses: vec![WitnessEx::default(), WitnessEx::default()],
        headerdeps: vec![],
    };
    run_vm(skeleton, &rpc, |code| {
        if !authorized && code == &process_hash {
            45
        } else {
            0
        }
    });
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_accepts_an_authorized_state_top_up() {
    check_state_top_up(true, 0);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_rejects_top_up_from_a_different_lock_with_the_same_code() {
    check_state_top_up(false, 0);
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_accepts_top_up_with_change_to_the_funder() {
    check_state_top_up(true, CAP / 2);
}
