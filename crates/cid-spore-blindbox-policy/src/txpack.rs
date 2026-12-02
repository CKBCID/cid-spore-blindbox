//! One-buffer molecule packing for the digest transaction.
//!
//! The guest heap is 516 KiB and rounds allocations up to buddy blocks. A
//! 128 KiB Spore must be copied straight into the final transaction bytes.
//! Building a `Bytes` value, a `BytesVec`, and then the transaction keeps
//! several of those blocks alive at once and aborts assembly.

extern crate alloc;

use alloc::vec::Vec;

/// A code dependency. `CellDep` is a molecule struct: out point + one byte.
#[derive(Clone, Copy)]
pub struct MolDep {
    pub tx_hash: [u8; 32],
    pub index: u32,
    pub dep_type: u8,
}

/// A transaction input. `since` is the molecule `Uint64`.
#[derive(Clone, Copy)]
pub struct MolInput {
    pub since: u64,
    pub tx_hash: [u8; 32],
    pub index: u32,
}

/// A script table. `args` is the raw args, without the molecule length prefix.
pub struct MolScript<'a> {
    pub code_hash: [u8; 32],
    pub hash_type: u8,
    pub args: &'a [u8],
}

/// A cell output. `type_script = None` is molecule `ScriptOpt` none.
pub struct MolOutput<'a> {
    pub capacity: u64,
    pub lock: MolScript<'a>,
    pub type_script: Option<MolScript<'a>>,
}

/// The digest transaction, minus the Spore bytes written in place.
#[derive(Clone, Copy)]
pub struct DigestTx<'a> {
    pub version: u32,
    pub deps: &'a [MolDep],
    pub header_deps: &'a [[u8; 32]],
    pub inputs: &'a [MolInput],
    pub outputs: &'a [MolOutput<'a>],
    pub process_data: &'a [u8],
    pub payment_data: &'a [u8],
    pub spore_len: usize,
    pub witnesses: &'a [&'a [u8]],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackFailure<E> {
    Overflow,
    Write(E),
}

struct Layout {
    total: usize,
    raw_len: usize,
    deps_len: usize,
    headers_len: usize,
    inputs_len: usize,
    outputs_len: usize,
    outputs_data_len: usize,
    spore_at: usize,
}

fn add(a: usize, b: usize) -> Result<usize, PackFailure<()>> {
    a.checked_add(b).ok_or(PackFailure::<()>::Overflow)
}

fn mul(a: usize, b: usize) -> Result<usize, PackFailure<()>> {
    a.checked_mul(b).ok_or(PackFailure::<()>::Overflow)
}

fn script_len(script: &MolScript) -> Result<usize, PackFailure<()>> {
    // table header 16 + code hash 32 + hash type 1 + Bytes header 4 + args
    add(53, script.args.len())
}

fn script_opt_len(script: Option<&MolScript>) -> Result<usize, PackFailure<()>> {
    // `ScriptOpt` is empty for none, or the script table itself for some.
    match script {
        None => Ok(0),
        Some(script) => script_len(script),
    }
}

fn output_len(output: &MolOutput) -> Result<usize, PackFailure<()>> {
    // table header 16 + capacity 8 + lock + type option
    let lock = script_len(&output.lock)?;
    let typ = script_opt_len(output.type_script.as_ref())?;
    add(24, add(lock, typ)?)
}

fn dynvec_len(item_lens: &[usize]) -> Result<usize, PackFailure<()>> {
    let header = add(4, mul(4, item_lens.len())?)?;
    let mut total = header;
    for len in item_lens {
        total = add(total, *len)?;
    }
    Ok(total)
}

fn layout(tx: &DigestTx) -> Result<Layout, PackFailure<()>> {
    let DigestTx {
        deps,
        header_deps,
        inputs,
        outputs,
        process_data,
        payment_data,
        spore_len,
        witnesses,
        version: _,
    } = *tx;
    let deps_len = add(4, mul(37, deps.len())?)?;
    let headers_len = add(4, mul(32, header_deps.len())?)?;
    // CellInput is a fixed struct (44 bytes), so the vector is a fixvec.
    let inputs_len = add(4, mul(44, inputs.len())?)?;
    let mut output_items = Vec::with_capacity(outputs.len());
    for output in outputs {
        output_items.push(output_len(output)?);
    }
    let outputs_len = dynvec_len(&output_items)?;
    let data_items = [
        add(4, process_data.len())?,
        add(4, payment_data.len())?,
        add(4, spore_len)?,
    ];
    let outputs_data_len = dynvec_len(&data_items)?;
    let raw_header = 28usize; // 4 + 4 * 6
    let raw_len = add(
        raw_header,
        add(
            add(add(4, deps_len)?, add(headers_len, inputs_len)?)?,
            add(outputs_len, outputs_data_len)?,
        )?,
    )?;
    // Spore payload sits at the end of outputs_data, which is the last raw field.
    // raw starts at offset 12 of the transaction. Inside raw, outputs_data is last.
    let spore_bytes_header_at = raw_len - data_items[2];
    let spore_at = add(12, add(spore_bytes_header_at, 4)?)?;
    let mut witness_items = Vec::with_capacity(witnesses.len());
    for witness in witnesses {
        witness_items.push(add(4, witness.len())?);
    }
    let witnesses_len = dynvec_len(&witness_items)?;
    let total = add(12, add(raw_len, witnesses_len)?)?;
    Ok(Layout {
        total,
        raw_len,
        deps_len,
        headers_len,
        inputs_len,
        outputs_len,
        outputs_data_len,
        spore_at,
    })
}

/// Molecule length of the digest transaction, including the Spore payload.
pub fn digest_tx_molecule_len(tx: &DigestTx) -> Result<usize, PackFailure<()>> {
    Ok(layout(tx)?.total)
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_usize(out: &mut Vec<u8>, value: usize) -> Result<(), PackFailure<()>> {
    let value = u32::try_from(value).map_err(|_| PackFailure::<()>::Overflow)?;
    push_u32(out, value);
    Ok(())
}

fn write_script(out: &mut Vec<u8>, script: &MolScript) -> Result<(), PackFailure<()>> {
    let total = script_len(script)?;
    push_usize(out, total)?;
    push_u32(out, 16);
    push_u32(out, 48);
    push_u32(out, 49);
    out.extend_from_slice(&script.code_hash);
    out.push(script.hash_type);
    push_usize(out, script.args.len())?;
    out.extend_from_slice(script.args);
    Ok(())
}

fn write_script_opt(out: &mut Vec<u8>, script: Option<&MolScript>) -> Result<(), PackFailure<()>> {
    if let Some(script) = script {
        write_script(out, script)?;
    }
    Ok(())
}

fn write_output(out: &mut Vec<u8>, output: &MolOutput) -> Result<(), PackFailure<()>> {
    let lock_len = script_len(&output.lock)?;
    let total = output_len(output)?;
    push_usize(out, total)?;
    push_u32(out, 16);
    push_u32(out, 24);
    push_usize(out, add(24, lock_len)?)?;
    push_u64(out, output.capacity);
    write_script(out, &output.lock)?;
    write_script_opt(out, output.type_script.as_ref())?;
    Ok(())
}

fn write_dynvec_header(out: &mut Vec<u8>, item_lens: &[usize]) -> Result<(), PackFailure<()>> {
    let total = dynvec_len(item_lens)?;
    push_usize(out, total)?;
    let mut offset = add(4, mul(4, item_lens.len())?)?;
    for len in item_lens {
        push_usize(out, offset)?;
        offset = add(offset, *len)?;
    }
    Ok(())
}

/// Pack the digest transaction, writing the Spore payload in place.
///
/// `write_spore` fills a buffer of exactly `spore_len` bytes. Callers stream
/// the cell data into that hole so the source allocation and the transaction
/// allocation do not both have to exist.
pub fn pack_digest_transaction<E, F>(
    tx: &DigestTx,
    write_spore: F,
) -> Result<Vec<u8>, PackFailure<E>>
where
    F: FnOnce(&mut [u8]) -> Result<(), E>,
{
    let DigestTx {
        version,
        deps,
        header_deps,
        inputs,
        outputs,
        process_data,
        payment_data,
        spore_len,
        witnesses,
    } = *tx;
    macro_rules! sz {
        ($e:expr) => {
            match $e {
                Ok(value) => value,
                Err(_) => return Err(PackFailure::Overflow),
            }
        };
    }
    let layout = sz!(layout(tx));
    let mut out = Vec::with_capacity(layout.total);
    sz!(push_usize(&mut out, layout.total));
    push_u32(&mut out, 12);
    sz!(push_usize(&mut out, sz!(add(12, layout.raw_len))));

    sz!(push_usize(&mut out, layout.raw_len));
    let raw_fields = [
        4usize,
        layout.deps_len,
        layout.headers_len,
        layout.inputs_len,
        layout.outputs_len,
        layout.outputs_data_len,
    ];
    let mut offset = 28usize;
    for field in raw_fields {
        sz!(push_usize(&mut out, offset));
        offset = sz!(add(offset, field));
    }
    push_u32(&mut out, version);

    sz!(push_usize(&mut out, deps.len()));
    for dep in deps {
        out.extend_from_slice(&dep.tx_hash);
        push_u32(&mut out, dep.index);
        out.push(dep.dep_type);
    }

    sz!(push_usize(&mut out, header_deps.len()));
    for hash in header_deps {
        out.extend_from_slice(hash);
    }

    sz!(push_usize(&mut out, inputs.len()));
    for input in inputs {
        push_u64(&mut out, input.since);
        out.extend_from_slice(&input.tx_hash);
        push_u32(&mut out, input.index);
    }

    let mut output_items = Vec::with_capacity(outputs.len());
    for output in outputs {
        output_items.push(sz!(output_len(output)));
    }
    sz!(write_dynvec_header(&mut out, &output_items));
    for output in outputs {
        sz!(write_output(&mut out, output));
    }

    let data_items = [
        sz!(add(4, process_data.len())),
        sz!(add(4, payment_data.len())),
        sz!(add(4, spore_len)),
    ];
    sz!(write_dynvec_header(&mut out, &data_items));
    sz!(push_usize(&mut out, process_data.len()));
    out.extend_from_slice(process_data);
    sz!(push_usize(&mut out, payment_data.len()));
    out.extend_from_slice(payment_data);
    sz!(push_usize(&mut out, spore_len));
    let spore_at = out.len();
    if spore_at != layout.spore_at {
        return Err(PackFailure::Overflow);
    }
    out.resize(sz!(add(spore_at, spore_len)), 0);
    write_spore(&mut out[spore_at..spore_at + spore_len]).map_err(PackFailure::Write)?;

    let mut witness_items = Vec::with_capacity(witnesses.len());
    for witness in witnesses {
        witness_items.push(sz!(add(4, witness.len())));
    }
    sz!(write_dynvec_header(&mut out, &witness_items));
    for witness in witnesses {
        sz!(push_usize(&mut out, witness.len()));
        out.extend_from_slice(witness);
    }
    if out.len() != layout.total {
        return Err(PackFailure::Overflow);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use ckb_types::packed::{Byte32, CellDep, CellInput, CellOutput, OutPoint, Script};
    use ckb_types::prelude::*;

    fn script(code: u8, hash_type: u8, args: &[u8]) -> Script {
        Script::new_builder()
            .code_hash(Byte32::from_slice(&[code; 32]).unwrap())
            .hash_type(hash_type.into())
            .args(args.pack())
            .build()
    }

    #[test]
    fn three_output_digest_matches_ckb_types_including_spore_hole() {
        let process_data = b"state".as_slice();
        let payment: &[u8] = &[];
        let spore = vec![0x5Au8; 300];
        let witness = b"cobuild-witness".as_slice();
        let header = [0x66u8; 32];
        let lock_a = script(0x11, 1, &[1, 2, 3]);
        let lock_b = script(0x71, 1, b"treasury");
        let lock_c = script(0xBE, 1, &[9]);
        let typ = script(0x22, 2, &[0x51; 32]);
        let outputs = vec![
            CellOutput::new_builder()
                .capacity(10u64.pack())
                .lock(lock_a)
                .type_(Some(script(0x99, 1, &[7])).pack())
                .build(),
            CellOutput::new_builder()
                .capacity(20u64.pack())
                .lock(lock_b)
                .build(),
            CellOutput::new_builder()
                .capacity(30u64.pack())
                .lock(lock_c)
                .type_(Some(typ).pack())
                .build(),
        ];
        let inputs = vec![
            CellInput::new_builder()
                .since(0u64.pack())
                .previous_output(
                    OutPoint::new_builder()
                        .tx_hash(Byte32::from_slice(&[0x01; 32]).unwrap())
                        .index(0u32.pack())
                        .build(),
                )
                .build(),
            CellInput::new_builder()
                .since(4u64.pack())
                .previous_output(
                    OutPoint::new_builder()
                        .tx_hash(Byte32::from_slice(&[0x02; 32]).unwrap())
                        .index(1u32.pack())
                        .build(),
                )
                .build(),
        ];
        let dep = CellDep::new_builder()
            .out_point(
                OutPoint::new_builder()
                    .tx_hash(Byte32::from_slice(&[0x55; 32]).unwrap())
                    .index(0u32.pack())
                    .build(),
            )
            .dep_type(0u8.into())
            .build();
        let tx = ckb_types::packed::Transaction::new_builder()
            .raw(
                ckb_types::packed::RawTransaction::new_builder()
                    .version(0u32.pack())
                    .cell_deps(vec![dep].pack())
                    .header_deps(vec![Byte32::from_slice(&header).unwrap()].pack())
                    .inputs(inputs.pack())
                    .outputs(outputs.pack())
                    .outputs_data(
                        vec![
                            process_data.to_vec().pack(),
                            payment.to_vec().pack(),
                            spore.clone().pack(),
                        ]
                        .pack(),
                    )
                    .build(),
            )
            .witnesses(
                vec![
                    ckb_types::packed::Bytes::default(),
                    ckb_types::packed::Bytes::default(),
                    witness.to_vec().pack(),
                ]
                .pack(),
            )
            .build();

        let mol_outputs = [
            MolOutput {
                capacity: 10,
                lock: MolScript {
                    code_hash: [0x11; 32],
                    hash_type: 1,
                    args: &[1, 2, 3],
                },
                type_script: Some(MolScript {
                    code_hash: [0x99; 32],
                    hash_type: 1,
                    args: &[7],
                }),
            },
            MolOutput {
                capacity: 20,
                lock: MolScript {
                    code_hash: [0x71; 32],
                    hash_type: 1,
                    args: b"treasury",
                },
                type_script: None,
            },
            MolOutput {
                capacity: 30,
                lock: MolScript {
                    code_hash: [0xBE; 32],
                    hash_type: 1,
                    args: &[9],
                },
                type_script: Some(MolScript {
                    code_hash: [0x22; 32],
                    hash_type: 2,
                    args: &[0x51; 32],
                }),
            },
        ];
        let mol_inputs = [
            MolInput {
                since: 0,
                tx_hash: [0x01; 32],
                index: 0,
            },
            MolInput {
                since: 4,
                tx_hash: [0x02; 32],
                index: 1,
            },
        ];
        let deps = [MolDep {
            tx_hash: [0x55; 32],
            index: 0,
            dep_type: 0,
        }];
        let witnesses: [&[u8]; 3] = [&[], &[], witness];
        let parts = DigestTx {
            version: 0,
            deps: &deps,
            header_deps: &[header],
            inputs: &mol_inputs,
            outputs: &mol_outputs,
            process_data,
            payment_data: payment,
            spore_len: spore.len(),
            witnesses: &witnesses,
        };
        let packed = pack_digest_transaction(&parts, |hole| {
            hole.copy_from_slice(&spore);
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(packed.as_slice(), tx.as_slice());
        assert_eq!(digest_tx_molecule_len(&parts).unwrap(), tx.as_slice().len());
    }
}
