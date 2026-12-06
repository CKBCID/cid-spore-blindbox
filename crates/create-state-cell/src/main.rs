//! Binary tool to construct the Spore Blindbox Process state cell and emit
//! registration parameters for the CID backend sequencer API.
//!
//! This tool shows how to build the Process state cell with:
//! - lock = Process code Type ID (hash_type=type)
//! - type = built-in TYPE_ID script
//! - lock args = cid_code_hash[32] || cid_hash_type[1] || instance_salt
//!
//! It outputs the state cell structure and the exact JSON for POST /v1/processes.
//!
//! **This tool does NOT broadcast transactions.** It constructs the transaction
//! structure and shows the values needed for registration. The operator must
//! broadcast the transaction themselves and wait for confirmation before
//! registering with the backend.

use cid_spore_blindbox_policy::ProcessLockArgs;
use ckb_types::{
    core::{Capacity, ScriptHashType, TransactionBuilder, TransactionView},
    packed::{CellInput, CellOutput, OutPoint, Script},
    prelude::*,
};
use clap::{Parser, Subcommand};

const SHANNONS_PER_CKB: u64 = 100_000_000;

/// Create Process state cell for Spore Blindbox and generate registration parameters
#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Construct the state cell transaction and emit registration JSON
    Create {
        /// Process code cell Type ID args (32 bytes hex, with or without 0x prefix)
        #[arg(long, value_name = "HEX")]
        process_code_type_id_args: String,

        /// CID lock code hash (32 bytes hex, with or without 0x prefix)
        #[arg(long, value_name = "HEX")]
        cid_code_hash: String,

        /// CID lock hash_type (0=data, 1=type, 2=data1, 4=data2)
        #[arg(long, default_value = "1")]
        cid_hash_type: u8,

        /// Instance salt (hex string, with or without 0x prefix). Leave empty for minimal args.
        #[arg(long, value_name = "HEX", default_value = "")]
        instance_salt: String,

        /// Initial capacity in CKB for the state cell (will be used for Process fees)
        #[arg(long, default_value = "200")]
        capacity_ckb: u64,

        /// Funding input OutPoint (tx_hash-index format: 0xABCD...-0)
        #[arg(long, value_name = "OUTPOINT")]
        funding_input: String,

        /// Change output capacity in CKB (optional, computed from funding if not specified)
        #[arg(long, value_name = "CKB")]
        change_capacity_ckb: Option<u64>,

        /// Change output lock script code_hash (32 bytes hex)
        #[arg(long, value_name = "HEX")]
        change_lock_code_hash: String,

        /// Change output lock script hash_type
        #[arg(long, default_value = "1")]
        change_lock_hash_type: u8,

        /// Change output lock script args (hex string)
        #[arg(long, value_name = "HEX", default_value = "")]
        change_lock_args: String,

        /// Total funding capacity in CKB (what the funding input provides)
        #[arg(long, value_name = "CKB")]
        funding_input_capacity_ckb: u64,
    },

    /// Generate registration JSON for an existing state cell
    Registration {
        /// State cell Type ID args (32 bytes hex, from the constructed state cell)
        #[arg(long, value_name = "HEX")]
        identity_type_id_args: String,

        /// Process code cell Type ID args (32 bytes hex)
        #[arg(long, value_name = "HEX")]
        code_type_id_args: String,
    },
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Create {
            process_code_type_id_args,
            cid_code_hash,
            cid_hash_type,
            instance_salt,
            capacity_ckb,
            funding_input,
            change_capacity_ckb,
            change_lock_code_hash,
            change_lock_hash_type,
            change_lock_args,
            funding_input_capacity_ckb,
        } => {
            let result = create_state_cell(
                &process_code_type_id_args,
                &cid_code_hash,
                cid_hash_type,
                &instance_salt,
                capacity_ckb,
                &funding_input,
                change_capacity_ckb,
                &change_lock_code_hash,
                change_lock_hash_type,
                &change_lock_args,
                funding_input_capacity_ckb,
            );

            match result {
                Ok(output) => {
                    println!("{}", output);
                }
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }

        Commands::Registration {
            identity_type_id_args,
            code_type_id_args,
        } => {
            let result = generate_registration_json(&identity_type_id_args, &code_type_id_args);
            match result {
                Ok(json) => {
                    println!("{}", json);
                }
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn create_state_cell(
    process_code_type_id_args: &str,
    cid_code_hash_hex: &str,
    cid_hash_type: u8,
    instance_salt_hex: &str,
    capacity_ckb: u64,
    funding_input_str: &str,
    change_capacity_ckb: Option<u64>,
    change_lock_code_hash_hex: &str,
    change_lock_hash_type: u8,
    change_lock_args_hex: &str,
    funding_input_capacity_ckb: u64,
) -> Result<String, String> {
    let process_code_type_id_args = parse_hex32(process_code_type_id_args)?;
    let cid_code_hash = parse_hex32(cid_code_hash_hex)?;
    let instance_salt = parse_hex_bytes(instance_salt_hex)?;

    let process_lock_args = ProcessLockArgs::new(cid_code_hash, cid_hash_type, instance_salt);
    let lock_args = process_lock_args
        .encode()
        .map_err(|e| format!("Failed to encode process lock args: {:?}", e))?;

    let type_id_script_hash = compute_type_id_script_hash(&process_code_type_id_args);

    let state_lock = Script::new_builder()
        .code_hash(type_id_script_hash.pack())
        .hash_type(ScriptHashType::Type.into())
        .args(lock_args.pack())
        .build();

    let capacity = Capacity::shannons(capacity_ckb * SHANNONS_PER_CKB);

    let funding_input = parse_outpoint(funding_input_str)?;
    let change_lock_code_hash = parse_hex32(change_lock_code_hash_hex)?;
    let change_lock_args = parse_hex_bytes(change_lock_args_hex)?;

    let change_lock = Script::new_builder()
        .code_hash(change_lock_code_hash.pack())
        .hash_type(script_hash_type_from_u8(change_lock_hash_type)?.into())
        .args(change_lock_args.pack())
        .build();

    let funding_capacity = Capacity::shannons(funding_input_capacity_ckb * SHANNONS_PER_CKB);

    let tx = build_transaction_skeleton(
        funding_input,
        funding_capacity,
        state_lock.clone(),
        capacity,
        change_lock,
        change_capacity_ckb.map(|c| Capacity::shannons(c * SHANNONS_PER_CKB)),
    )?;

    let type_id_args =
        compute_type_id_args_from_first_input(&tx).ok_or("Failed to compute TYPE_ID args")?;

    let registration_json = format_registration_json(&type_id_args, &process_code_type_id_args);

    let mut output = String::new();
    output.push_str("=== Spore Blindbox Process State Cell Construction ===\n\n");

    output.push_str(&format!(
        "Process code Type ID args: 0x{}\n",
        hex::encode(process_code_type_id_args)
    ));
    output.push_str(&format!(
        "Process code Type ID hash: 0x{}\n\n",
        hex::encode(type_id_script_hash)
    ));

    output.push_str(&format!(
        "CID code hash: 0x{}\n",
        hex::encode(cid_code_hash)
    ));
    output.push_str(&format!("CID hash_type: {}\n", cid_hash_type));
    output.push_str(&format!(
        "Instance salt: 0x{}\n\n",
        hex::encode(process_lock_args.instance_salt)
    ));

    output.push_str(&format!(
        "State cell lock args (complete): 0x{}\n",
        hex::encode(&lock_args)
    ));
    output.push_str(&format!("State cell capacity: {} CKB\n\n", capacity_ckb));

    output.push_str("=== Computed TYPE_ID (after transaction is broadcast) ===\n\n");
    output.push_str(&format!(
        "State cell Type ID args: 0x{}\n\n",
        hex::encode(type_id_args)
    ));

    output.push_str("=== Transaction Skeleton ===\n\n");
    output.push_str(&format!(
        "Transaction hash: 0x{}\n",
        hex::encode(tx.hash().raw_data())
    ));
    output.push_str(&format!("Inputs: {}\n", tx.inputs().len()));
    output.push_str(&format!("Outputs: {}\n\n", tx.outputs().len()));

    output.push_str("Output 0 (State cell):\n");
    output.push_str(&format!("  capacity: {} CKB\n", capacity_ckb));
    output.push_str(&format!(
        "  lock.code_hash: 0x{}\n",
        hex::encode(state_lock.code_hash().raw_data())
    ));
    output.push_str(&format!(
        "  lock.hash_type: {}\n",
        hash_type_to_string(state_lock.hash_type().into())
    ));
    output.push_str(&format!(
        "  lock.args: 0x{}\n",
        hex::encode(state_lock.args().raw_data())
    ));
    output.push_str("  type: (TYPE_ID script will be added when broadcasting)\n");
    output.push_str("  data: 0x (empty)\n\n");

    if tx.outputs().len() > 1 {
        let change_output = tx.output(1).unwrap();
        let change_cap: u64 = change_output.capacity().unpack();
        let change_cap_ckb = change_cap / SHANNONS_PER_CKB;
        output.push_str("Output 1 (Change):\n");
        output.push_str(&format!("  capacity: {} CKB\n", change_cap_ckb));
        output.push_str(&format!(
            "  lock.code_hash: 0x{}\n",
            hex::encode(change_output.lock().code_hash().raw_data())
        ));
        output.push_str(&format!(
            "  lock.hash_type: {}\n",
            hash_type_to_string(change_output.lock().hash_type().into())
        ));
        output.push_str(&format!(
            "  lock.args: 0x{}\n\n",
            hex::encode(change_output.lock().args().raw_data())
        ));
    }

    output.push_str("=== Registration JSON for POST /v1/processes ===\n\n");
    output.push_str(&registration_json);
    output.push_str("\n\n");

    output.push_str("=== Next Steps ===\n\n");
    output.push_str("1. Add the TYPE_ID script to output 0:\n");
    output.push_str(
        "   - code_hash: 0x00000000000000000000000000000000000000000000000000545950455f4944\n",
    );
    output.push_str("   - hash_type: type (1)\n");
    output.push_str(&format!("   - args: 0x{}\n\n", hex::encode(type_id_args)));

    output.push_str("2. Sign the transaction with the funding input's lock script\n\n");

    output.push_str("3. Broadcast the transaction to CKB network\n\n");

    output.push_str("4. Wait for confirmation (default: 24 blocks)\n\n");

    output.push_str("5. Register the Process with your backend daemon using the JSON above:\n");
    output.push_str("   curl -X POST http://127.0.0.1:9101/v1/processes \\\n");
    output.push_str("     -H 'Content-Type: application/json' \\\n");
    output.push_str("     -d '<JSON>'\n\n");

    Ok(output)
}

fn generate_registration_json(
    identity_type_id_args: &str,
    code_type_id_args: &str,
) -> Result<String, String> {
    let identity = parse_hex32(identity_type_id_args)?;
    let code = parse_hex32(code_type_id_args)?;

    Ok(format_registration_json(&identity, &code))
}

fn format_registration_json(
    identity_type_id_args: &[u8; 32],
    code_type_id_args: &[u8; 32],
) -> String {
    serde_json::json!({
        "identity_type_id_args": format!("0x{}", hex::encode(identity_type_id_args)),
        "code_type_id_args": format!("0x{}", hex::encode(code_type_id_args))
    })
    .to_string()
}

fn build_transaction_skeleton(
    funding_input: OutPoint,
    funding_capacity: Capacity,
    state_lock: Script,
    state_capacity: Capacity,
    change_lock: Script,
    change_capacity: Option<Capacity>,
) -> Result<TransactionView, String> {
    let state_output = CellOutput::new_builder()
        .capacity(state_capacity.pack())
        .lock(state_lock)
        .build();

    let mut builder = TransactionBuilder::default()
        .input(CellInput::new(funding_input, 0))
        .output(state_output)
        .output_data(Default::default());

    let change_cap = match change_capacity {
        Some(c) => c,
        None => {
            let state_shannons = state_capacity.as_u64();
            let change_shannons = funding_capacity
                .as_u64()
                .checked_sub(state_shannons)
                .ok_or("Insufficient funding capacity")?;
            Capacity::shannons(change_shannons)
        }
    };

    if change_cap.as_u64() > 0 {
        let change_output = CellOutput::new_builder()
            .capacity(change_cap.pack())
            .lock(change_lock)
            .build();
        builder = builder
            .output(change_output)
            .output_data(Default::default());
    }

    Ok(builder.build())
}

fn compute_type_id_args_from_first_input(tx: &TransactionView) -> Option<[u8; 32]> {
    let first_input = tx.inputs().get(0)?;
    let mut blake = blake2b_rs::Blake2bBuilder::new(32)
        .personal(b"ckb-default-hash")
        .build();
    blake.update(first_input.as_slice());
    blake.update(&0u64.to_le_bytes());
    let mut result = [0u8; 32];
    blake.finalize(&mut result);
    Some(result)
}

fn compute_type_id_script_hash(type_id_args: &[u8; 32]) -> [u8; 32] {
    let type_id_code_hash: [u8; 32] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x54, 0x59, 0x50, 0x45, 0x5f, 0x49,
        0x44, 0x00,
    ];

    let script = Script::new_builder()
        .code_hash(type_id_code_hash.pack())
        .hash_type(ScriptHashType::Type.into())
        .args(type_id_args.to_vec().pack())
        .build();

    let script_hash = script.calc_script_hash();
    let mut result = [0u8; 32];
    result.copy_from_slice(script_hash.as_slice());
    result
}

fn parse_hex32(s: &str) -> Result<[u8; 32], String> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    if s.len() != 64 {
        return Err(format!("Expected 32 bytes (64 hex chars), got {}", s.len()));
    }
    let mut result = [0u8; 32];
    for i in 0..32 {
        result[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
            .map_err(|e| format!("Invalid hex: {}", e))?;
    }
    Ok(result)
}

fn parse_hex_bytes(s: &str) -> Result<Vec<u8>, String> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    if !s.len().is_multiple_of(2) {
        return Err("Hex string must have even length".to_string());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("Invalid hex: {}", e)))
        .collect()
}

fn parse_outpoint(s: &str) -> Result<OutPoint, String> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 2 {
        return Err("OutPoint must be in format: tx_hash-index".to_string());
    }
    let tx_hash = parse_hex32(parts[0])?;
    let index: u32 = parts[1]
        .parse()
        .map_err(|e| format!("Invalid index: {}", e))?;

    Ok(OutPoint::new_builder()
        .tx_hash(tx_hash.pack())
        .index(index.pack())
        .build())
}

fn script_hash_type_from_u8(hash_type: u8) -> Result<ckb_types::core::ScriptHashType, String> {
    match hash_type {
        0 => Ok(ScriptHashType::Data),
        1 => Ok(ScriptHashType::Type),
        2 => Ok(ScriptHashType::Data1),
        4 => Ok(ScriptHashType::Data2),
        _ => Err(format!("Unsupported hash_type: {}", hash_type)),
    }
}

fn hash_type_to_string(hash_type: u8) -> &'static str {
    match hash_type {
        0 => "data",
        1 => "type",
        2 => "data1",
        4 => "data2",
        _ => "unknown",
    }
}
