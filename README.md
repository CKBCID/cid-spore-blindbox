# CID Spore Blind Box

This [CID](https://github.com/CKBCID/ckb-common-intention-dispatch) Process
lets a buyer pay for a pre-minted Spore on CKB. The buyer picks the box and
recipient. The backend can settle the purchase while the buyer is offline.

## Opening a Spore blind box

**Two transactions, one signature** · 64 seconds · English narration with English and Chinese subtitles

https://github.com/user-attachments/assets/1b117297-e48c-48ff-b523-8ae2fdef87f3

1. **The buyer signs.** The wallet submits an Intention to CKB. In the
   video, this cell holds 600 CKB and specifies Box 2 and the recipient.
2. **The backend settles.** A worker finds the Intention and runs the
   Process to check availability and price. It submits a transaction that
   transfers the Spore, pays the treasury and updates the Process state.
   The recipient sees the Spore when their wallet syncs.

If the box has already sold, there is **no automatic refund**. The buyer
can [reclaim the payment after a timeout](docs/integration.md#refunds-and-timeouts).

[Follow the video in the code](docs/flow/README.md#follow-the-code) · [English SRT](docs/flow/spore-blind-box.en.srt) · [中文字幕](docs/flow/spore-blind-box.zh.srt)

## For developers

Run the local tests with stable Rust, Make and Clang with RISC-V support.

```sh
make prepare
make test
```

**Before deploying**, replace the [demo treasury](crates/cid-spore-blindbox-policy/src/lib.rs#L123-L129)
and rebuild. This example targets CID v0.1.4. To use the
[current backend](https://github.com/CKBCID/ckb-cid-backend-server), first
[update the Process’s SSRI methods](docs/integration.md#backend-compatibility).

[Integration guide](docs/integration.md) · [Process code](contracts/cid_spore_blindbox_process/src/) · [Policy](crates/cid-spore-blindbox-policy/src/lib.rs)
