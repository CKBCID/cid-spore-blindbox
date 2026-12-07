# Process deployment records

Cinnabar writes deployment history here as
`deployment/<network>/<contract_name>.json` when you run a real
`cargo deploy` / `migrate` / `consume` (not `--dry-run`).

This repository ships an empty `deployment/` tree so the CLI default
`--deployment-path deployment` works out of the box. It does **not**
commit live keys, transaction caches, or a claim that the Process is
already on any public chain.

## Contract binary this tree is for

| Field | Value |
|-------|--------|
| Contract package / binary name | `cid_spore_blindbox_process` |
| Build output (CLI default `--contract-path`) | `build/release/cid_spore_blindbox_process` |
| Typical deploy flag | `--type-id` (Process lock is referenced by code Type ID) |

After `make build`, dry-run against testnet (needs a reachable indexer; does
not broadcast when `--dry-run` is set):

```bash
cargo run -p cid_spore_blindbox-runner -- --json --dry-run --network testnet deploy \
  --contract-name cid_spore_blindbox_process --tag v0.1.0 \
  --payer-address <ckt1...> --type-id
```

A successful non-dry-run write lands under `deployment/testnet/` (or
`deployment/mainnet/`). Transaction draft cache under `deployment/txs/` is
gitignored.

Do not confuse this directory with CID lock deployment metadata in
`ckb-common-intention-dispatcher`. This example must deploy a **new** Process
code Type ID and must not overwrite `cid_process_example` or the CID lock.
