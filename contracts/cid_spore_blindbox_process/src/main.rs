#![no_std]
#![no_main]

mod classify;
mod host;
mod ssri;
mod verify;

use ckb_cinnabar_verifier::{define_errors, CUSTOM_ERROR_START};

const ERROR_PROCESS_PAIR_INVALID: i8 = 30;
const ERROR_BATCH_COUNT_INVALID: i8 = 31;
const ERROR_BENEFICIARY_MISSING: i8 = 32;
const ERROR_PAYMENT_MISMATCH: i8 = 33;
const ERROR_UNSUPPORTED_ASSET: i8 = 34;
const ERROR_TYPE_ID_INVALID: i8 = 35;
const ERROR_HOST_QUERY_FAILED: i8 = 36;
const ERROR_CAPACITY_INSUFFICIENT: i8 = 37;
const ERROR_UNEXPECTED_INPUT: i8 = 38;
const ERROR_DEPOSIT_BELOW_MINIMUM: i8 = 39;
const ERROR_CID_LOCK_MISMATCH: i8 = 40;
const ERROR_PROCESS_LOCK_ARGS_INVALID: i8 = 41;
const ERROR_BOX_NOT_LIVE: i8 = 42;
const ERROR_INVENTORY_LOCK: i8 = 43;
const ERROR_SPORE_TRANSFER_INVALID: i8 = 44;
const ERROR_TOP_UP_INVALID: i8 = 45;

define_errors!(ProcessError, {
    ReadFailed = CUSTOM_ERROR_START, // 20
    IncompatibleBatch,               // 21
    ProcessPairInvalid = ERROR_PROCESS_PAIR_INVALID,
    BatchCountInvalid = ERROR_BATCH_COUNT_INVALID,
    BeneficiaryMissing = ERROR_BENEFICIARY_MISSING,
    PaymentMismatch = ERROR_PAYMENT_MISMATCH,
    UnsupportedAsset = ERROR_UNSUPPORTED_ASSET,
    TypeIdInvalid = ERROR_TYPE_ID_INVALID,
    HostQueryFailed = ERROR_HOST_QUERY_FAILED,
    CapacityInsufficient = ERROR_CAPACITY_INSUFFICIENT,
    UnexpectedInput = ERROR_UNEXPECTED_INPUT,
    DepositBelowMinimum = ERROR_DEPOSIT_BELOW_MINIMUM,
    CidLockMismatch = ERROR_CID_LOCK_MISMATCH,
    ProcessLockArgsInvalid = ERROR_PROCESS_LOCK_ARGS_INVALID,
    BoxNotLive = ERROR_BOX_NOT_LIVE,
    InventoryLock = ERROR_INVENTORY_LOCK,
    SporeTransferInvalid = ERROR_SPORE_TRANSFER_INVALID,
    TopUpInvalid = ERROR_TOP_UP_INVALID,
});

#[derive(Default)]
struct Context;

mod guest_entry {
    use crate::{ssri, verify, Context};
    use ckb_cinnabar_verifier::{cinnabar_main, TREE_ROOT};

    // The packed Molecule output data, raw transaction and SSRI response each
    // need a buffer larger than the Spore payload during assembly.
    macro_rules! process_alloc {
        () => {
            ::ckb_std::default_alloc!({ 4 * 1024 }, { 2 * 1024 * 1024 }, 64);
        };
    }

    mod ckb_std {
        pub(super) use ::ckb_std::{entry, env, high_level, syscalls};
        pub(super) use process_alloc as default_alloc;
    }

    cinnabar_main!(
        Context,
        (TREE_ROOT, verify::Root),
        SSRI {
            "Process.batch" => ssri::batch_handler,
            "Process.filter" => ssri::filter_handler,
            "Process.assemble" => ssri::assemble_handler,
        },
    );
}
