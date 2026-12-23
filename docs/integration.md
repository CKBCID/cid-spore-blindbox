# Spore Blind Box integration guide

The [walkthrough](flow/README.md#follow-the-code) follows one purchase from
the buyer’s wallet to settlement. This guide covers the v1 Process and
its deployment. Run commands from the repository root.

[Inventory and pricing](#inventory-and-pricing) · [Intention format](#intention-format) · [Settlement](#settlement) · [Refunds](#refunds-and-timeouts) · [State cell](#create-the-state-cell) · [Registration](#register-the-process)

## Backend compatibility

[Cargo.toml](../Cargo.toml) pins CID v0.1.4 (`b2d01e0`). The
[Process](../contracts/cid_spore_blindbox_process/src/main.rs#L72-L76)
exports `batch`, `filter` and `assemble`. For this version, use the
[matching backend revision](https://github.com/CKBCID/ckb-cid-backend-server/tree/c13d0de2a8d34b71c4cea991381837695010decf).

The [current backend](https://github.com/CKBCID/ckb-cid-backend-server)
uses `new_context`, `batch`, `handle` and `assemble`. Port the Process to
the [current wire format](https://github.com/CKBCID/ckb-common-intention-dispatch/blob/main/docs/ssri-backend-interface.md)
before using it with that backend. Registering the state and code IDs
does not check SSRI compatibility.

## Inventory and pricing

The operator pre-mints the Spores. The buyer selects an exact inventory
OutPoint before signing. The backend cannot draw a different box or mint a
replacement during settlement.

**Replace the demonstration [`treasury_lock()`](../crates/cid-spore-blindbox-policy/src/lib.rs#L123-L129)
before accepting payments.** The sample uses `[0x71; 32]`, hash type `1`
and `"treasury"` as arguments. Set the operator’s script, rebuild and deploy
the Process under its own code Type ID. Keep the CID deployment and
`cid_process_example` intact.

The state and inventory reference the same Process code by Type ID
(`hash_type=type`). The state carries a built-in `TYPE_ID` type script.
Its script hash identifies the instance. The two cells use different
arguments.

```text
State      cid_code_hash[32] || cid_hash_type[1] || instance_salt
Inventory  cid_code_hash[32] || cid_hash_type[1] || "inv" || state_type_hash[32] || minimum_price_le[8]
```

Reserve the `inv` prefix for inventory. Use `ProcessLockArgs::inventory(...).encode()`
from the [policy crate](../crates/cid-spore-blindbox-policy/src/lib.rs).
`state_type_hash` matches the Intention’s `process_type_hash`. The floor is
a little-endian `u64` in shannons. Earlier inventory marked with `inv` alone
must use its original deployment. Set up a new code Type ID, state and
inventory to use this layout.

Before the buyer signs, read the box’s instance, price floor and capacity.
The payment must cover **the largest of 600 CKB, the box’s price floor and
the inventory cell’s capacity**. The treasury receives the entire payment.
The recipient receives the Spore with its capacity intact. Account for
that capacity when setting a premium.

Check inventory before listing it. CKB does not execute the inventory
script when the output is first created.

- Allow at most 128 KiB of Spore cell data including Molecule headers,
  content type, content and optional Cluster ID.
- Reserve enough capacity for the recipient’s script. A longer script
  can make the transferred cell exceed the box’s original capacity.
- Use content such as `text/plain` that needs no mutant extension.
  This version does not add extension dependencies. A transfer does
  not require the Cluster cell.

## Intention format

Fund each Intention with pure CKB, no type script and empty cell data.
Keep the Spore in inventory. CID v0.1.4 cannot spend a Spore placed in
an Intention. The Intention arguments are

```text
process_type_hash[32] || molecule(CidEntry { version, user_lock, payload })
```

The state’s type script hash selects the Process. `user_lock` receives
refunds. The app encodes [`BlindboxPayload`](../crates/cid-spore-blindbox-policy/src/lib.rs#L288-L308)
with the beneficiary’s `Script` followed by the box’s `OutPoint`
(`tx_hash` and `index`). The beneficiary-only CLI in the pinned CID
revision cannot encode this pair.

Choose a wallet script that can spend the Spore. The Process rejects
the CID script as beneficiary, including `data`, `data1` and `data2`
aliases of the pinned testnet CID binary.

## Settlement

[`Process.batch`](../contracts/cid_spore_blindbox_process/src/ssri.rs)
returns `(1, 1)`. Each settlement opens one box.
[`Process.filter`](../contracts/cid_spore_blindbox_process/src/classify.rs)
inspects the Intention without querying live inventory.

| Reason | Meaning | Compatible backend action |
| --- | --- | --- |
| 0 | Valid request, even if the box has since sold | Try assembly |
| 1 | Malformed cell | Log the failure and keep the Intention |
| 4 | Unsupported asset or invalid cell data | May attempt a refund |
| 5 | Less than 600 CKB | May attempt a refund |
| 6 | Invalid payload, beneficiary or arguments over 2,048 bytes | May attempt a refund |

`Process.assemble` loads the draft’s Intention and state through
[host queries](../contracts/cid_spore_blindbox_process/src/host.rs).
It resolves the exact inventory OutPoint and checks its instance and
price. [On-chain verification](../contracts/cid_spore_blindbox_process/src/verify.rs)
requires exactly three outputs, so two purchases cannot share a payment.

| Input | Required output |
| --- | --- |
| Intention | Full payment to the treasury in pure CKB with empty data |
| Process state | Same instance and `TYPE_ID`, with only the miner fee deducted |
| Inventory Spore | Recipient’s script with the original Spore ID, type, data and capacity |

The state pays `(molecule_len + 4) * FEE_RATE / 1000` shannons at
`FEE_RATE = 1000`. The inventory input must accompany a valid state
transition. Only the recreated state may carry its `TYPE_ID`.

The Intention and state witnesses are empty. The inventory witness uses
CoBuild `WitnessLayout::SighashAll` with a `TransferSpore` action binding
the Spore ID, inventory script and recipient. Assembly preserves draft
dependencies and adds the matching Spore code cell once with `dep_type=code`.

## Refunds and timeouts

The [backend for CID v0.1.4](https://github.com/CKBCID/ckb-cid-backend-server/blob/c13d0de2a8d34b71c4cea991381837695010decf/crates/cid-backend-core/src/process_batch.rs)
can attempt `DigestIncompatible` for filter reasons 4–7. This Process emits
only 4, 5 and 6 in that range. CID still validates each refund. A valid
standard xUDT may be refundable even though the Process only accepts CKB.
Unsupported assets such as Spore or untyped cells with nonempty data can
make every spend path fail.

**A sold box does not trigger an automatic refund.** A valid request passes
`filter` with reason 0. If assembly fails, the Intention stays live. The
daemon can try other candidates and return `RetryLater`.

| Assembly exit | What to check |
| --- | --- |
| 33 | Payment must meet both the listing floor and inventory capacity. |
| 36 · `HostQueryFailed` | Check the host’s lookup of the draft inputs. |
| 37 · `CapacityInsufficient` | Check recipient script size and the state’s fee reserve. |
| 42 · `BoxNotLive` | Query the inventory again. An RPC error can also cause this exit. |

Keep the purchase pending if the lookup is inconclusive. If the box is
spent and the Intention is live, display the earliest reclaim height.
For [the pinned CID revision](https://github.com/CKBCID/ckb-common-intention-dispatch/blob/b2d01e0a5a9760c8ee627633365aa98dd7a99859/protocol/src/lib.rs#L27)
this is the Intention’s confirmation height plus **10,800 blocks**.
The buyer can then authorize `TimeoutBurn` for the full amount, funding
the fee separately.

The [spent-box test](../tests/src/lib.rs#L674-L699) covers acceptance followed by
assembly failure. Check daemon retries and timeout recovery separately
with the matching backend on a test chain.

## Build and test

Use stable Rust, Make and Clang with RISC-V support.
[`find_clang`](../contracts/cid_spore_blindbox_process/scripts/find_clang)
selects the compiler. `make prepare` installs the Rust target.

| Command | Purpose |
| --- | --- |
| `cargo test --locked` | Run host tests without building the contract or deploy CLI. |
| `make prepare` | Install `riscv64imac-unknown-none-elf`. |
| `make fmt` and `make clippy` | Check formatting and lint the workspace. |
| `make build` | Build the RISC-V executable in `build/release/`. |
| `make test` | Build the contract and run host, SSRI and CKB-VM tests. |
| `make check-runner` | Check the optional deploy CLI with OpenSSL headers installed. |

To run the guest tests against an existing build, set the executable path first.

```bash
export CID_SPORE_BLINDBOX_PATH="$PWD/build/release/cid_spore_blindbox_process"
cargo test --locked -p cid-spore-blindbox-tests --features vm -- --include-ignored
```

This repository's tests do not deploy contracts, broadcast transactions, or spend on any network.

The [VM tests](../tests/src/lib.rs) use the bundled testnet binaries for
[CID v0.1.4](../tests/binaries/cid_testnet_v0.1.4) and
[Spore 0.2.2-beta.2](../tests/binaries/spore_testnet_0.2.2-beta.2).
They verify the assembled transaction, payment, fee and 128 KiB inventory
limit. They do not exercise a live daemon or the mainnet Spore binary.

## Deploy the Process

The optional [Cinnabar runner](../runner/) uses the same revision as
`ckb-cinnabar-verifier` (`8cd49b0`). On Debian or Ubuntu, install
`libssl-dev` and `pkg-config`. The [Cargo aliases](../.cargo/config.toml)
run the following subcommands.

| Alias | Expands to |
|-------|------------|
| `cargo deploy` | `cargo run -p cid_spore_blindbox-runner -- deploy` |
| `cargo migrate` | `cargo run -p cid_spore_blindbox-runner -- migrate` |
| `cargo consume` | `cargo run -p cid_spore_blindbox-runner -- consume` |
| `cargo list` | `cargo run -p cid_spore_blindbox-runner -- list` |

The runner reads binaries from `build/release` and records from
`deployment` by default. Put global flags before the subcommand.
This testnet dry run needs a reachable indexer. It prints the result
without broadcasting or writing deployment records.

```bash
make build
cargo run -p cid_spore_blindbox-runner -- --json --dry-run --network testnet deploy \
  --contract-name cid_spore_blindbox_process --tag v0.1.0 \
  --payer-address ckt1qzda0cr08m85hc8jlnfp3zer7xulejywt49kt2rr0vthywaa50xwsq28phxutezqvjgfv5q38gn5kwek4m9km3cmajeqs \
  --type-id
```

A broadcast can use `--privkey-env` or an interactive `ckb-cli` session.
Keep private keys and `.env` files out of Git. Successful deployments
write `deployment/<network>/cid_spore_blindbox_process.json`. See the
[testnet record](../deployment/testnet/cid_spore_blindbox_process.json).

Check the [CID deployment record](https://github.com/CKBCID/ckb-common-intention-dispatch/blob/b2d01e0a5a9760c8ee627633365aa98dd7a99859/deployment/testnet/ckb_common_intention_dispatcher.json)
and [Spore versions](https://github.com/sporeprotocol/spore-contract/blob/master/docs/VERSIONS.md)
against the target network. The policy uses these Spore code OutPoints,
both at index 0.

| Network | Transaction hash |
| --- | --- |
| Testnet | `0xe71e3d378ab589685cafb9ea7da6bd42c9b0b770016d32b727a1e4118ac8d680` |
| Mainnet | `0x96b198fb5ddbd1eed57ed667068f1f1e55d07907b4c0dbd38675a69ea1b69824` |

## Create the state cell

The [offline helper](../crates/create-state-cell/src/main.rs) produces a
transaction skeleton and backend registration data. Replace the placeholders
with values from your deployment.

```bash
cargo build --package create-state-cell --release
```

```bash
./target/release/create-state-cell create \
  --process-code-type-id-args 0x<this_example_Process_code_cell_TYPE_ID_args_32_bytes> \
  --cid-code-hash 0x<CID_lock_code_hash_32_bytes> \
  --cid-hash-type 1 \
  --instance-salt 0x<optional_instance_identifier> \
  --capacity-ckb 200 \
  --funding-input 0x<funding_tx_hash>-<index> \
  --funding-input-capacity-ckb 1000 \
  --change-lock-code-hash 0x<change_lock_code_hash> \
  --change-lock-args 0x<change_lock_args> \
  --change-capacity-ckb 799
```

Do not use an inventory salt for a state cell. Set change explicitly to
funding minus state capacity and the estimated fee. An empty salt requires
at least 139 CKB for the state with `TYPE_ID`. A change script with 20 bytes
of arguments requires at least 61 CKB. Leave room above occupied capacity
for settlement fees or configure a top-up funder. The helper rejects a
state with no fee reserve and no top-up path.

The helper prints the state arguments, skeleton, precomputed `TYPE_ID`
arguments, state and code type hashes, and registration JSON. Attach the
reported `TYPE_ID` script to output 0 before signing. Keep the first input
and state output index unchanged or recompute the IDs. Sign and broadcast
separately, wait for confirmation and compare the live state with the
skeleton.

### Top up the fee reserve

To enable top-ups, use the funder’s script hash in place of `--instance-salt`.

```bash
--top-up-salt <32-byte funder lock script hash in hex> [--top-up-suffix <optional suffix hex>]
```

This encodes `"topup" || funder_lock_hash[32] || instance_suffix`. The suffix
can be empty. The same bytes can be supplied manually as `--instance-salt`
with the prefix `0x746f707570`.

A top-up spends the state and a pure CKB input authorized by the designated
funder. Recreate the same state with more capacity. An optional change
output uses the funder’s script. Include the funding script dependencies
and pay the miner fee from the balance. The daemon finds the new OutPoint
by the unchanged state `TYPE_ID`.

## Register the Process

Use the [matching daemon](#backend-compatibility) with its registry API
enabled on loopback. For an existing state, generate the registration JSON
using the two 32-byte `TYPE_ID` arguments.

```bash
./target/release/create-state-cell registration \
  --identity-type-id-args 0x<state_cell_TYPE_ID_args> \
  --code-type-id-args 0x<Process_code_cell_TYPE_ID_args>
```

The [registry API](https://github.com/CKBCID/ckb-cid-backend-server/blob/c13d0de2a8d34b71c4cea991381837695010decf/crates/cid-backend-daemon/src/registry_api.rs)
requires `identity_type_id_args` and `code_type_id_args`. The optional
`identity_type_id` and `code_type_id` fields let it check the full hashes.
It checks the live state, the referenced Process code and the CID binding
before persisting the registration.

```bash
curl -sS -X POST http://127.0.0.1:9101/v1/processes \
  -H 'Content-Type: application/json' \
  -d '{
    "identity_type_id_args": "0x<state_cell_TYPE_ID_args_32_bytes>",
    "identity_type_id": "0x<optional_full_type_script_hash_32_bytes>",
    "code_type_id_args": "0x<Process_code_cell_TYPE_ID_args_32_bytes>",
    "code_type_id": "0x<optional_full_code_type_script_hash_32_bytes>"
  }'
```

List the pre-minted inventory with the correct instance and minimum price.
After the app creates a valid Intention, the daemon scans, filters, assembles
and submits the settlement. The matching daemon defaults to 24 confirmations.

See [the initial design notes](PLAN.md) for the original v1 decisions.
