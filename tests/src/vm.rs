//! FakeRpc + native CKB-VM checks against the testnet Spore type binary.
//!
//! The binary under `tests/binaries/` is the live cell data of the 2026-11-25
//! testnet deployment. These tests do not broadcast or spend.

use std::sync::Arc;

use cid_protocol::{CidArgs, Payload, Script as CidScript};
use cid_spore_blindbox_policy::{
    pack_bytes, pack_table, pack_transfer_spore_witness, treasury_lock, BlindboxPayload,
    BoxOutPoint, ProcessLockArgs, SPORE_TYPE_CODE_HASH_TESTNET,
};
use ckb_chain_spec::consensus::ConsensusBuilder;
use ckb_cinnabar_calculator::re_exports::ckb_hash::blake2b_256;
use ckb_cinnabar_calculator::re_exports::ckb_types::{
    self,
    core::{
        cell::{CellMeta, ResolvedTransaction},
        hardfork::{HardForks, CKB2021, CKB2023},
        HeaderBuilder, HeaderView, ScriptHashType,
    },
    packed::{self, Byte32, CellInput, CellOutput, OutPoint, Script},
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
const CAP: u64 = 1_000_0000_0000;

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

fn run_vm(
    skeleton: TransactionSkeleton,
    rpc: &FakeRpcClient,
    expect: impl Fn(&[u8; 32]) -> Option<i8>,
) {
    let resolved = Arc::new(
        skeleton
            .into_resolved_transaction(rpc)
            .expect("resolve skeleton"),
    );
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
    let verifier = TransactionScriptsVerifier::new_with_debug_printer(
        Arc::clone(&resolved),
        Loader {
            resolved: Arc::clone(&resolved),
        },
        consensus,
        env,
        Arc::new(|_id, msg| eprintln!("[contract debug] {msg}")),
    );
    let mut seen = Vec::new();
    for (_hash, group) in verifier.groups() {
        let code: [u8; 32] = group.script.code_hash().unpack();
        seen.push(code);
        let Some(want) = expect(&code) else {
            continue;
        };
        let got = group_exit(&verifier, &group)
            .unwrap_or_else(|err| panic!("script {:02x?} failed to run: {err}", &code[..4]));
        assert_eq!(got, want, "exit code for code hash {:02x?}", &code[..4]);
    }
    assert!(!seen.is_empty(), "transaction had no script groups");
}

fn digest_fixture(
    bound_state: Option<[u8; 32]>,
    extra_refund: bool,
) -> (TransactionSkeleton, FakeRpcClient, [u8; 32]) {
    let elf = process_elf();
    let spore_bin = spore_binary();
    let process_hash = blake2b_256(&elf);
    let always_hash = blake2b_256(ALWAYS_SUCCESS);
    let mut rpc = FakeRpcClient::default();
    let process_dep = install_code(&mut rpc, "process", [0x10; 32], elf);
    let spore_dep = install_code(&mut rpc, "spore", [0x20; 32], spore_bin);
    let always_dep = install_code(&mut rpc, "always", [0x30; 32], ALWAYS_SUCCESS.to_vec());

    let state_lock = packed_cid_script(&CidScript {
        code_hash: process_hash,
        hash_type: DATA1,
        args: ProcessLockArgs::new(always_hash, DATA1, vec![0x01])
            .encode()
            .unwrap(),
    });
    let intention_lock_script = always_success_script(vec![0xA1]);
    // Same code hash as the CID lock, but data2 is not that lock. Spore may
    // still use it; the configured CID hash type stays data1.
    let beneficiary = packed_cid_script(&CidScript {
        code_hash: always_hash,
        hash_type: 4,
        args: vec![0xB1],
    });
    let state_type = Script::new_builder()
        .code_hash(TYPE_ID_CODE_HASH.pack())
        .hash_type(ScriptHashType::Type)
        .args([0x99u8; 32].as_slice().pack())
        .build();
    let state_type_hash: [u8; 32] = state_type.calc_script_hash().unpack();
    let inventory = packed_cid_script(&CidScript {
        code_hash: process_hash,
        hash_type: DATA1,
        args: ProcessLockArgs::inventory(
            always_hash,
            DATA1,
            bound_state.unwrap_or(state_type_hash),
        )
        .encode()
        .unwrap(),
    });
    let spore_id = [0x51u8; 32];
    let spore_type = Script::new_builder()
        .code_hash(SPORE_TYPE_CODE_HASH_TESTNET.pack())
        .hash_type(ScriptHashType::Data1)
        .args(spore_id.as_slice().pack())
        .build();
    let spore_script_hash: [u8; 32] = spore_type.calc_script_hash().unpack();
    let box_op = out_point([0x44; 32], 0);
    let payload = BlindboxPayload {
        beneficiary: CidScript {
            code_hash: always_hash,
            hash_type: 4,
            args: vec![0xB1],
        },
        box_out_point: BoxOutPoint {
            tx_hash: [0x44; 32],
            index: 0,
        },
    };
    let intention_args = CidArgs::new(
        state_type_hash,
        CidScript::default(),
        Payload {
            data: payload.encode().unwrap(),
        },
    )
    .encode()
    .unwrap();
    // Intention lock must be the CID identity embedded in the Process lock args.
    let intention_lock = intention_lock_script
        .as_builder()
        .args(intention_args.pack())
        .build();
    assert_eq!(
        intention_lock.code_hash().as_slice(),
        always_hash.as_slice()
    );

    let spore_data = spore_payload("text/plain", b"hi");
    let state_in = cell_output(CAP, state_lock.clone(), Some(state_type.clone()));
    let intent_in = cell_output(CAP, intention_lock, None);
    let box_in = cell_output(CAP, inventory.clone(), Some(spore_type.clone()));
    let payment = cell_output(CAP, packed_cid_script(&treasury_lock()), None);
    let spore_out = cell_output(CAP, beneficiary.clone(), Some(spore_type));
    let witness = pack_transfer_spore_witness(
        &[0u8; 32],
        &spore_script_hash,
        &spore_id,
        inventory.as_slice(),
        beneficiary.as_slice(),
    );

    let mut inputs = vec![
        input_cell(out_point([0x02; 32], 0), intent_in, vec![]),
        input_cell(out_point([0x01; 32], 0), state_in.clone(), vec![]),
        input_cell(box_op, box_in, spore_data.clone()),
    ];
    if extra_refund {
        // Unrelated CID cell whose user lock is the treasury and whose capacity
        // equals the payment output. Without an input-count check it becomes fee.
        let refund_args = CidArgs::new(
            [0xEE; 32],
            treasury_lock(),
            Payload {
                data: payload.encode().unwrap(),
            },
        )
        .encode()
        .unwrap();
        let refund_lock = always_success_script(vec![])
            .as_builder()
            .args(refund_args.pack())
            .build();
        inputs.push(input_cell(
            out_point([0x08; 32], 0),
            cell_output(CAP, refund_lock, None),
            vec![],
        ));
    }
    let mut witnesses = vec![
        WitnessEx::default(),
        WitnessEx::default(),
        WitnessEx::new_plain(witness),
    ];
    if extra_refund {
        witnesses.push(WitnessEx::default());
    }
    let skeleton = TransactionSkeleton {
        inputs,
        outputs: vec![
            CellOutputEx::new(state_in, vec![]),
            CellOutputEx::new(payment, vec![]),
            CellOutputEx::new(spore_out, spore_data),
        ],
        celldeps: vec![process_dep, spore_dep, always_dep],
        witnesses,
        headerdeps: vec![],
    };
    (skeleton, rpc, process_hash)
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_digest_satisfies_process_lock_and_live_spore_type() {
    let (skeleton, rpc, _) = digest_fixture(None, false);
    let treasury = treasury_lock().code_hash;
    run_vm(skeleton, &rpc, |code| {
        if code == &treasury {
            // Placeholder treasury is hash_type=type with no preimage. The
            // Process already checks the output lock bytes; the VM cannot
            // resolve that code cell.
            None
        } else {
            Some(0)
        }
    });
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_inventory_bound_to_another_state_exits_43() {
    let (skeleton, rpc, process_hash) = digest_fixture(Some([0xEE; 32]), false);
    let treasury = treasury_lock().code_hash;
    run_vm(skeleton, &rpc, |code| {
        if code == &process_hash {
            Some(43)
        } else if code == &treasury {
            None
        } else {
            Some(0)
        }
    });
}

#[ignore = "requires RISC-V guest and the vm feature; run make test"]
#[test]
fn vm_extra_cid_input_sharing_treasury_exits_38() {
    let (skeleton, rpc, process_hash) = digest_fixture(None, true);
    let treasury = treasury_lock().code_hash;
    run_vm(skeleton, &rpc, |code| {
        if code == &process_hash {
            Some(38)
        } else if code == &treasury {
            None
        } else {
            Some(0)
        }
    });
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
        args: ProcessLockArgs::inventory([0xC1; 32], 1, [0x99; 32])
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
        Some(43)
    });
}
