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

use cid_protocol::TYPE_ID_CODE_HASH;
use cid_spore_blindbox_policy::ProcessLockArgs;
use ckb_types::{
    core::{Capacity, ScriptHashType, TransactionBuilder, TransactionView},
    packed::{CellInput, CellOutput, OutPoint, Script},
    prelude::*,
};
use clap::{Parser, Subcommand};

/// TYPE_ID args are always 32 bytes; only the length matters for occupied capacity.
const TYPE_ID_ARGS_LEN: usize = 32;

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
        /// For top-up encoding, prefer --top-up-salt instead of manual concatenation.
        #[arg(
            long,
            value_name = "HEX",
            default_value = "",
            conflicts_with = "top_up_salt"
        )]
        instance_salt: String,

        /// Funder lock script hash (32 bytes hex) for top-up salt encoding.
        /// Encodes as "topup" || funder_lock_hash[32] || optional_suffix.
        #[arg(long, value_name = "HEX", conflicts_with = "instance_salt")]
        top_up_salt: Option<String>,

        /// Optional suffix bytes (hex) to append after funder lock hash in top-up salt.
        #[arg(long, value_name = "HEX", requires = "top_up_salt")]
        top_up_suffix: Option<String>,

        /// Initial capacity in CKB for the state cell (will be used for Process fees)
        #[arg(long, default_value = "200")]
        capacity_ckb: u64,

        /// Funding input OutPoint (tx_hash-index format: 0xABCD...-0)
        #[arg(long, value_name = "OUTPOINT")]
        funding_input: String,

        /// Change output capacity in CKB (required to reserve transaction fee capacity)
        #[arg(long, value_name = "CKB", required = true)]
        change_capacity_ckb: u64,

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
            top_up_salt,
            top_up_suffix,
            capacity_ckb,
            funding_input,
            change_capacity_ckb,
            change_lock_code_hash,
            change_lock_hash_type,
            change_lock_args,
            funding_input_capacity_ckb,
        } => {
            let salt_bytes = if let Some(funder_hash_hex) = top_up_salt {
                match encode_top_up_salt(&funder_hash_hex, top_up_suffix.as_deref()) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("Error encoding top-up salt: {}", e);
                        std::process::exit(1);
                    }
                }
            } else {
                match parse_hex_bytes(&instance_salt) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("Error parsing instance salt: {}", e);
                        std::process::exit(1);
                    }
                }
            };

            let result = create_state_cell(
                &process_code_type_id_args,
                &cid_code_hash,
                cid_hash_type,
                &salt_bytes,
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
    instance_salt: &[u8],
    capacity_ckb: u64,
    funding_input_str: &str,
    change_capacity_ckb: u64,
    change_lock_code_hash_hex: &str,
    change_lock_hash_type: u8,
    change_lock_args_hex: &str,
    funding_input_capacity_ckb: u64,
) -> Result<String, String> {
    let process_code_type_id_args = parse_hex32(process_code_type_id_args)?;
    let cid_code_hash = parse_hex32(cid_code_hash_hex)?;

    let process_lock_args =
        ProcessLockArgs::new(cid_code_hash, cid_hash_type, instance_salt.to_vec());
    // Inventory salts are reserved for box cells. SSRI rejects is_inventory() locks as
    // process state, so refuse them here before emitting a fundable skeleton.
    if process_lock_args.is_inventory() {
        return Err(
            "Instance salt must not use the inventory prefix (\"inv\"); inventory salts are reserved for box cells and cannot be used as process state"
                .to_string(),
        );
    }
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

    // Consensus allows capacity == occupied, but digests subtract a positive settlement fee
    // from state capacity. Zero headroom without a top-up funder cannot process the first order.
    require_settlement_fee_headroom(capacity, &state_lock, &process_lock_args)?;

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
        Capacity::shannons(change_capacity_ckb * SHANNONS_PER_CKB),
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

    output.push_str("=== Precomputed TYPE_ID (from transaction skeleton) ===\n\n");
    output.push_str(&format!(
        "State cell Type ID args: 0x{}\n",
        hex::encode(type_id_args)
    ));
    output.push_str(&format!(
        "State cell identity_type_id: 0x{}\n\n",
        hex::encode(compute_type_id_script_hash(&type_id_args))
    ));

    output.push_str("=== Transaction Skeleton ===\n\n");
    output.push_str(&format!(
        "Skeleton hash (before TYPE_ID script added): 0x{}\n",
        hex::encode(tx.hash().raw_data())
    ));
    output.push_str(
        "Note: The final transaction hash will differ after adding the TYPE_ID type script.\n\n",
    );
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
        let change_cap_remainder = change_cap % SHANNONS_PER_CKB;
        output.push_str("Output 1 (Change):\n");
        if change_cap_remainder > 0 {
            output.push_str(&format!(
                "  capacity: {}.{:08} CKB\n",
                change_cap_ckb, change_cap_remainder
            ));
        } else {
            output.push_str(&format!("  capacity: {} CKB\n", change_cap_ckb));
        }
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
    output.push_str(&format!(
        "   - code_hash: 0x{}\n",
        hex::encode(TYPE_ID_CODE_HASH)
    ));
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
    let identity_type_id = compute_type_id_script_hash(identity_type_id_args);
    let code_type_id = compute_type_id_script_hash(code_type_id_args);

    serde_json::json!({
        "identity_type_id_args": format!("0x{}", hex::encode(identity_type_id_args)),
        "identity_type_id": format!("0x{}", hex::encode(identity_type_id)),
        "code_type_id_args": format!("0x{}", hex::encode(code_type_id_args)),
        "code_type_id": format!("0x{}", hex::encode(code_type_id))
    })
    .to_string()
}

fn build_transaction_skeleton(
    funding_input: OutPoint,
    funding_capacity: Capacity,
    state_lock: Script,
    state_capacity: Capacity,
    change_lock: Script,
    change_capacity: Capacity,
) -> Result<TransactionView, String> {
    // Skeleton omits the TYPE_ID type script (operator attaches it later), but occupied
    // capacity must assume the final on-chain shape with TYPE_ID already attached.
    // Consensus allows capacity == occupied; operational settlement headroom is enforced
    // separately in create_state_cell.
    let state_output = CellOutput::new_builder()
        .capacity(state_capacity.pack())
        .lock(state_lock.clone())
        .build();

    let state_occupied = state_occupied_with_type_id(&state_lock)?;
    if state_capacity.as_u64() < state_occupied {
        return Err(format!(
            "State cell capacity {} shannons is below occupied capacity {} shannons (including TYPE_ID)",
            state_capacity.as_u64(),
            state_occupied
        ));
    }

    // Fee is funding minus output capacities; keep it independent of occupied checks.
    let total_outputs = state_capacity
        .as_u64()
        .saturating_add(change_capacity.as_u64());
    if total_outputs > funding_capacity.as_u64() {
        return Err(
            "Change capacity too large: state + change exceeds funding capacity".to_string(),
        );
    }

    let mut builder = TransactionBuilder::default()
        .input(CellInput::new(funding_input, 0))
        .output(state_output)
        .output_data(Default::default());

    if change_capacity.as_u64() > 0 {
        let change_output = CellOutput::new_builder()
            .capacity(change_capacity.pack())
            .lock(change_lock)
            .build();
        let change_occupied = occupied_capacity_shannons(&change_output, 0)?;
        if change_capacity.as_u64() < change_occupied {
            return Err(format!(
                "Change capacity {} shannons is below occupied capacity {} shannons",
                change_capacity.as_u64(),
                change_occupied
            ));
        }
        builder = builder
            .output(change_output)
            .output_data(Default::default());
    }

    Ok(builder.build())
}

/// Reject capacity == occupied when no top-up funder is configured.
///
/// Digests subtract a positive settlement fee from state capacity. Exact occupied is
/// consensus-valid, but without headroom or a top-up path the state cannot settle.
fn require_settlement_fee_headroom(
    state_capacity: Capacity,
    state_lock: &Script,
    process_lock_args: &ProcessLockArgs,
) -> Result<(), String> {
    let occupied = state_occupied_with_type_id(state_lock)?;
    if state_capacity.as_u64() == occupied && process_lock_args.top_up_funder().is_none() {
        return Err(format!(
            "State cell capacity equals occupied capacity ({} shannons) with no top-up funder configured; \
             digests subtract a positive settlement fee from state capacity, so leave headroom above occupied \
             (the reserve depends on expected digest size) or encode a top-up funder via --top-up-salt / topup instance salt",
            occupied
        ));
    }
    Ok(())
}

fn type_id_script_placeholder() -> Script {
    Script::new_builder()
        .code_hash(TYPE_ID_CODE_HASH.pack())
        .hash_type(ScriptHashType::Type.into())
        .args([0u8; TYPE_ID_ARGS_LEN].to_vec().pack())
        .build()
}

fn state_occupied_with_type_id(state_lock: &Script) -> Result<u64, String> {
    let state_final = CellOutput::new_builder()
        .capacity(0u64.pack())
        .lock(state_lock.clone())
        .type_(Some(type_id_script_placeholder()).pack())
        .build();
    occupied_capacity_shannons(&state_final, 0)
}

fn occupied_capacity_shannons(output: &CellOutput, data_len: usize) -> Result<u64, String> {
    let data_capacity = Capacity::bytes(data_len)
        .map_err(|e| format!("Invalid data length for occupied capacity: {:?}", e))?;
    output
        .occupied_capacity(data_capacity)
        .map(|c| c.as_u64())
        .map_err(|e| format!("Failed to compute occupied capacity: {:?}", e))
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
    let script = Script::new_builder()
        .code_hash(TYPE_ID_CODE_HASH.pack())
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

fn encode_top_up_salt(
    funder_lock_hash_hex: &str,
    suffix_hex: Option<&str>,
) -> Result<Vec<u8>, String> {
    const TOP_UP_PREFIX: &[u8] = b"topup";

    let funder_lock_hash = parse_hex32(funder_lock_hash_hex)?;
    let suffix = if let Some(s) = suffix_hex {
        parse_hex_bytes(s)?
    } else {
        Vec::new()
    };

    let mut result = Vec::with_capacity(TOP_UP_PREFIX.len() + 32 + suffix.len());
    result.extend_from_slice(TOP_UP_PREFIX);
    result.extend_from_slice(&funder_lock_hash);
    result.extend_from_slice(&suffix);

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_id_code_hash_matches_protocol_constant() {
        // Canonical TYPE_ID code_hash: 25 zeros + "TYPE_ID" (no trailing null)
        let expected: [u8; 32] = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x54, 0x59, 0x50,
            0x45, 0x5f, 0x49, 0x44,
        ];
        assert_eq!(
            TYPE_ID_CODE_HASH, expected,
            "TYPE_ID_CODE_HASH constant must match canonical value"
        );
    }

    #[test]
    fn process_lock_args_encoding_roundtrip() {
        let cid_code_hash = [0xC1; 32];
        let cid_hash_type = 1u8;
        let instance_salt = vec![0x01, 0x02, 0x03];

        let args = ProcessLockArgs::new(cid_code_hash, cid_hash_type, instance_salt.clone());
        let encoded = args.encode().expect("encode should succeed");

        // Should be: 32 bytes code_hash + 1 byte hash_type + salt
        assert_eq!(encoded.len(), 32 + 1 + instance_salt.len());
        assert_eq!(&encoded[..32], &cid_code_hash);
        assert_eq!(encoded[32], cid_hash_type);
        assert_eq!(&encoded[33..], &instance_salt);

        let decoded = ProcessLockArgs::decode(&encoded).expect("decode should succeed");
        assert_eq!(decoded, args);
    }

    #[test]
    fn type_id_script_hash_computation() {
        let type_id_args = [0x11; 32];
        let script_hash = compute_type_id_script_hash(&type_id_args);

        // Should produce a 32-byte hash
        assert_eq!(script_hash.len(), 32);

        // Verify it matches manual computation
        let script = Script::new_builder()
            .code_hash(TYPE_ID_CODE_HASH.pack())
            .hash_type(ScriptHashType::Type.into())
            .args(type_id_args.to_vec().pack())
            .build();
        let expected = script.calc_script_hash();
        assert_eq!(&script_hash, expected.as_slice());
    }

    #[test]
    fn registration_json_contains_all_required_fields() {
        let identity_args = [0x11; 32];
        let code_args = [0x22; 32];

        let json_str = format_registration_json(&identity_args, &code_args);
        let json: serde_json::Value =
            serde_json::from_str(&json_str).expect("should be valid JSON");

        // Required fields
        assert!(json["identity_type_id_args"].is_string());
        assert!(json["code_type_id_args"].is_string());

        // Optional fields (now included)
        assert!(json["identity_type_id"].is_string());
        assert!(json["code_type_id"].is_string());

        // Verify field format (0x + 64 hex chars = 32 bytes)
        let identity_args_str = json["identity_type_id_args"].as_str().unwrap();
        assert!(identity_args_str.starts_with("0x"));
        assert_eq!(identity_args_str.len(), 66); // 0x + 64 hex chars

        let code_args_str = json["code_type_id_args"].as_str().unwrap();
        assert!(code_args_str.starts_with("0x"));
        assert_eq!(code_args_str.len(), 66);

        let identity_type_id_str = json["identity_type_id"].as_str().unwrap();
        assert!(identity_type_id_str.starts_with("0x"));
        assert_eq!(identity_type_id_str.len(), 66);

        let code_type_id_str = json["code_type_id"].as_str().unwrap();
        assert!(code_type_id_str.starts_with("0x"));
        assert_eq!(code_type_id_str.len(), 66);
    }

    #[test]
    fn type_id_args_from_first_input_is_deterministic() {
        let tx_hash = [0xAB; 32];
        let index = 0u32;
        let outpoint = OutPoint::new_builder()
            .tx_hash(tx_hash.pack())
            .index(index.pack())
            .build();

        let tx = TransactionBuilder::default()
            .input(CellInput::new(outpoint, 0))
            .build();

        let type_id_args = compute_type_id_args_from_first_input(&tx).expect("should compute");

        // Manual computation to verify
        let mut blake = blake2b_rs::Blake2bBuilder::new(32)
            .personal(b"ckb-default-hash")
            .build();
        blake.update(tx.inputs().get(0).unwrap().as_slice());
        blake.update(&0u64.to_le_bytes());
        let mut expected = [0u8; 32];
        blake.finalize(&mut expected);

        assert_eq!(type_id_args, expected);
    }

    #[test]
    fn hex_parsing_accepts_with_and_without_prefix() {
        let hex_no_prefix = "1111111111111111111111111111111111111111111111111111111111111111";
        let hex_with_prefix = "0x1111111111111111111111111111111111111111111111111111111111111111";
        let hex_upper_prefix = "0X1111111111111111111111111111111111111111111111111111111111111111";

        let result1 = parse_hex32(hex_no_prefix).unwrap();
        let result2 = parse_hex32(hex_with_prefix).unwrap();
        let result3 = parse_hex32(hex_upper_prefix).unwrap();

        assert_eq!(result1, result2);
        assert_eq!(result2, result3);
        assert_eq!(result1, [0x11; 32]);
    }

    #[test]
    fn change_capacity_validation_rejects_oversized() {
        let funding = Capacity::shannons(1000 * SHANNONS_PER_CKB);
        let state = Capacity::shannons(200 * SHANNONS_PER_CKB);
        let change_too_large = Capacity::shannons(801 * SHANNONS_PER_CKB);

        let result = build_transaction_skeleton(
            OutPoint::default(),
            funding,
            Script::default(),
            state,
            Script::default(),
            change_too_large,
        );

        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Change capacity too large"));
    }

    fn process_state_lock(salt: &[u8]) -> Script {
        let args = ProcessLockArgs::new([0xC1; 32], 1, salt.to_vec())
            .encode()
            .expect("process lock args should encode");
        Script::new_builder()
            .code_hash([0xB1; 32].pack())
            .hash_type(ScriptHashType::Type.into())
            .args(args.pack())
            .build()
    }

    fn secp_change_lock(args_len: usize) -> Script {
        Script::new_builder()
            .code_hash([0xB2; 32].pack())
            .hash_type(ScriptHashType::Type.into())
            .args(vec![0xAA; args_len].pack())
            .build()
    }

    fn create_args(
        salt: &[u8],
        capacity_ckb: u64,
        change_capacity_ckb: u64,
        funding_input_capacity_ckb: u64,
    ) -> Result<String, String> {
        create_state_cell(
            &format!("0x{}", hex::encode([0xA1; 32])),
            &format!("0x{}", hex::encode([0xC1; 32])),
            1,
            salt,
            capacity_ckb,
            &format!("0x{}-0", hex::encode([0xF1; 32])),
            change_capacity_ckb,
            &format!("0x{}", hex::encode([0xD1; 32])),
            1,
            &hex::encode([0xAA; 20]),
            funding_input_capacity_ckb,
        )
    }

    fn occupied_ckb_for_salt(salt: &[u8]) -> u64 {
        let lock = Script::new_builder()
            .code_hash(compute_type_id_script_hash(&[0xA1; 32]).pack())
            .hash_type(ScriptHashType::Type.into())
            .args(
                ProcessLockArgs::new([0xC1; 32], 1, salt.to_vec())
                    .encode()
                    .expect("encode")
                    .pack(),
            )
            .build();
        state_occupied_with_type_id(&lock).expect("occupied") / SHANNONS_PER_CKB
    }

    #[test]
    fn create_rejects_inventory_instance_salt() {
        let inventory_salt =
            ProcessLockArgs::inventory([0xC1; 32], 1, [0x32; 32], 600 * SHANNONS_PER_CKB)
                .instance_salt;

        let result = create_args(&inventory_salt, 200, 700, 1000);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("inventory"),
            "expected inventory rejection, got: {}",
            err
        );
    }

    #[test]
    fn create_rejects_zero_settlement_reserve_without_top_up() {
        // Exact occupied (139 CKB empty salt) is consensus-valid, but digests need fee headroom.
        let result = create_args(&[], 139, 800, 1000);

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("top-up") && err.contains("occupied"),
            "expected zero-reserve rejection without top-up, got: {}",
            err
        );
    }

    #[test]
    fn create_accepts_exact_occupied_when_top_up_funder_configured() {
        let salt = encode_top_up_salt(&format!("0x{}", hex::encode([0xAB; 32])), None)
            .expect("top-up salt");
        let occupied_ckb = occupied_ckb_for_salt(&salt);
        assert!(
            occupied_ckb > 139,
            "top-up salt increases occupied capacity"
        );

        let funding = occupied_ckb + 100;
        let change = funding - occupied_ckb - 1;
        let result = create_args(&salt, occupied_ckb, change, funding);

        assert!(
            result.is_ok(),
            "exact occupied with top-up funder should pass: {:?}",
            result.err()
        );
    }

    #[test]
    fn occupied_capacity_rejects_underfunded_state_cell() {
        // Empty salt + TYPE_ID occupies 139 CKB; 100 CKB must be rejected.
        let result = build_transaction_skeleton(
            OutPoint::default(),
            Capacity::shannons(1000 * SHANNONS_PER_CKB),
            process_state_lock(&[]),
            Capacity::shannons(100 * SHANNONS_PER_CKB),
            secp_change_lock(20),
            Capacity::shannons(61 * SHANNONS_PER_CKB),
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("State cell capacity") && err.contains("occupied"),
            "expected underfunded state rejection, got: {}",
            err
        );
    }

    #[test]
    fn occupied_capacity_rejects_underfunded_change() {
        // 20-byte lock args occupy 61 CKB; 1 CKB change must be rejected.
        let result = build_transaction_skeleton(
            OutPoint::default(),
            Capacity::shannons(1000 * SHANNONS_PER_CKB),
            process_state_lock(&[]),
            Capacity::shannons(200 * SHANNONS_PER_CKB),
            secp_change_lock(20),
            Capacity::shannons(1 * SHANNONS_PER_CKB),
        );

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("Change capacity") && err.contains("occupied"),
            "expected underfunded change rejection, got: {}",
            err
        );
    }

    #[test]
    fn occupied_capacity_accepts_exact_minima() {
        // Empty-salt state with TYPE_ID: 139 CKB; 20-byte change lock: 61 CKB.
        let result = build_transaction_skeleton(
            OutPoint::default(),
            Capacity::shannons(1000 * SHANNONS_PER_CKB),
            process_state_lock(&[]),
            Capacity::shannons(139 * SHANNONS_PER_CKB),
            secp_change_lock(20),
            Capacity::shannons(61 * SHANNONS_PER_CKB),
        );

        assert!(
            result.is_ok(),
            "exact occupied minima should pass: {:?}",
            result.err()
        );
        let tx = result.unwrap();
        assert_eq!(tx.outputs().len(), 2);
        // Skeleton still omits TYPE_ID on the state output.
        assert!(tx.output(0).unwrap().type_().to_opt().is_none());
    }

    #[test]
    fn occupied_capacity_accepts_valid_capacities_with_fee() {
        let result = build_transaction_skeleton(
            OutPoint::default(),
            Capacity::shannons(1000 * SHANNONS_PER_CKB),
            process_state_lock(&[0x01, 0x02]),
            Capacity::shannons(200 * SHANNONS_PER_CKB),
            secp_change_lock(20),
            Capacity::shannons(799 * SHANNONS_PER_CKB),
        );

        assert!(
            result.is_ok(),
            "funded outputs with fee headroom should pass: {:?}",
            result.err()
        );
    }

    #[test]
    fn top_up_salt_encoding_matches_policy() {
        let funder_hash = [0xAB; 32];
        let suffix = vec![0x01, 0x02];

        let encoded = encode_top_up_salt(
            &format!("0x{}", hex::encode(funder_hash)),
            Some(&hex::encode(&suffix)),
        )
        .expect("encode should succeed");

        // Should be "topup" (5 bytes) + funder_hash (32 bytes) + suffix (2 bytes)
        assert_eq!(encoded.len(), 5 + 32 + 2);
        assert_eq!(&encoded[..5], b"topup");
        assert_eq!(&encoded[5..37], &funder_hash);
        assert_eq!(&encoded[37..], &suffix);

        // Verify it matches ProcessLockArgs::top_up_funder
        let args = ProcessLockArgs::new([0xC1; 32], 1, encoded.clone());
        let parsed_funder = args.top_up_funder();
        assert_eq!(parsed_funder, Some(funder_hash));
    }

    #[test]
    fn top_up_salt_without_suffix() {
        let funder_hash = [0xCD; 32];

        let encoded = encode_top_up_salt(&format!("0x{}", hex::encode(funder_hash)), None)
            .expect("encode should succeed");

        // Should be "topup" (5 bytes) + funder_hash (32 bytes)
        assert_eq!(encoded.len(), 5 + 32);
        assert_eq!(&encoded[..5], b"topup");
        assert_eq!(&encoded[5..], &funder_hash);
    }
}
