extern crate alloc;

use crate::ProcessError;
use alloc::vec::Vec;
use ckb_ssri_std::high_level::{
    find_cell_by_out_point, find_cell_data_by_out_point, get_block_hash,
};
use ckb_std::ckb_types::packed::{Byte32, CellOutput, OutPoint};

#[derive(Clone, Debug)]
pub struct HostCell {
    pub output: CellOutput,
    pub data: Vec<u8>,
}

fn load(out_point: &OutPoint, on_missing: fn() -> ProcessError) -> Result<HostCell, ProcessError> {
    let output = find_cell_by_out_point(out_point.clone()).map_err(|_| on_missing())?;
    let data = find_cell_data_by_out_point(out_point.clone()).map_err(|_| on_missing())?;
    Ok(HostCell { output, data })
}

pub fn get_cell_by_out_point(out_point: &OutPoint) -> Result<HostCell, ProcessError> {
    load(out_point, || ProcessError::HostQueryFailed)
}

pub fn get_live_box(out_point: &OutPoint) -> Result<HostCell, ProcessError> {
    load(out_point, || ProcessError::BoxNotLive)
}

pub fn block_hash(block_number: u64) -> Result<Byte32, ProcessError> {
    get_block_hash(block_number).map_err(|_| ProcessError::HostQueryFailed)
}
