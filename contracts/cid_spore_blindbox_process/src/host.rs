extern crate alloc;

use crate::ProcessError;
use alloc::vec::Vec;
use ckb_ssri_std::high_level::{
    find_cell_by_out_point, find_cell_data_by_out_point, get_block_hash,
};
use ckb_std::ckb_types::packed::{Byte32, CellOutput, OutPoint};
use ckb_std::ckb_types::prelude::*;
use ckb_std::error::SysError;

/// Draft input (Intention or Process state). Data is small relative to a Spore.
#[derive(Clone, Debug)]
pub struct HostCell {
    pub output: CellOutput,
    pub data: Vec<u8>,
}

pub fn get_cell_by_out_point(out_point: &OutPoint) -> Result<HostCell, ProcessError> {
    let output =
        find_cell_by_out_point(out_point.clone()).map_err(|_| ProcessError::HostQueryFailed)?;
    let data = find_cell_data_by_out_point(out_point.clone())
        .map_err(|_| ProcessError::HostQueryFailed)?;
    Ok(HostCell { output, data })
}

/// Live cell output only. Cell data is probed separately so a huge payload
/// cannot be allocated before the size policy runs.
pub fn get_live_output(out_point: &OutPoint) -> Result<CellOutput, ProcessError> {
    find_cell_by_out_point(out_point.clone()).map_err(|_| ProcessError::BoxNotLive)
}

/// Byte length of a live cell, using a one-byte probe.
///
/// The executor reports `LengthNotEnough(full_len)` without copying the payload
/// when the guest buffer is short. A missing cell is [`ProcessError::BoxNotLive`].
pub fn cell_data_len(out_point: &OutPoint) -> Result<usize, ProcessError> {
    let mut probe = [0u8; 1];
    match ckb_ssri_std::syscall_branch!(find_cell_data_by_out_point(
        &mut probe,
        out_point.as_slice()
    )) {
        Ok(len) => Ok(len),
        Err(SysError::LengthNotEnough(actual)) => Ok(actual),
        Err(SysError::ItemMissing) | Err(SysError::IndexOutOfBound) => {
            Err(ProcessError::BoxNotLive)
        }
        Err(_) => Err(ProcessError::HostQueryFailed),
    }
}

/// Copy cell data into `buf`. `buf.len()` must already be the cell's exact length.
pub fn read_cell_data_into(out_point: &OutPoint, buf: &mut [u8]) -> Result<(), ProcessError> {
    match ckb_ssri_std::syscall_branch!(find_cell_data_by_out_point(buf, out_point.as_slice())) {
        Ok(len) if len == buf.len() => Ok(()),
        Ok(_) | Err(SysError::LengthNotEnough(_)) => Err(ProcessError::SporeTransferInvalid),
        Err(SysError::ItemMissing) | Err(SysError::IndexOutOfBound) => {
            Err(ProcessError::BoxNotLive)
        }
        Err(_) => Err(ProcessError::HostQueryFailed),
    }
}

pub fn block_hash(block_number: u64) -> Result<Byte32, ProcessError> {
    get_block_hash(block_number).map_err(|_| ProcessError::HostQueryFailed)
}
