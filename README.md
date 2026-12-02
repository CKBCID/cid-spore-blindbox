# CID Spore 盲盒（官方案例 v1）

这是一份给**独立 Dapp 开发者**看的案例：在不改 CID lock、也不改官方 keyless 后端协议行为的前提下，怎么用 CID 框架做一版「指定盒子开箱」。

仓库依赖 CID 合约 **v0.1.4**（`b2d01e0`）。这里只提供一个自定义 Process 和它的政策库，**不会**替换 `cid_process_example`，也**不会**改 `deployment/` 或 CID lock 二进制。

## 先把边界说清楚

第一版做的是：

- 运营方**预先铸造**一批 Spore，作为库存。
- 用户的 Intention 只锁**纯 CKB**（无 type、data 为空），payload 里写明受益人，以及要开的那一个盒子的 OutPoint。
- 同一笔 digest 交易里，自定义 Process 把这个 Spore 转给受益人，把货款打到政策里写死的金库 lock，并重建 Process 状态。

第一版**不是**：

- 随机盲抽，也不是后端当时决定开哪一个。
- 在 digest 里现场 mint 新的 Spore。
- 把 Spore 锁进 CID lock。Spore 有自己的 type 和内容 data，CID lock 不认这种资产（花费时会走 exit 29）。
- 盒子已经被别人花掉时，自动把用户的 CKB 退回去。

官方教程不能示范「可被操纵的抽取」。所以这是**定点开箱**：用户指定 OutPoint，链上规则按这个 OutPoint 执行。

## 用户锁进去的是什么

Intention 的 lock 仍是官方 CID lock，args 为：

```text
process_type_hash[32] || molecule(CidEntry { version, user_lock, payload })
```

`process_type_hash` 必须等于本案例 Process **状态 cell** 的 TYPE_ID script hash（也就是这个实例的身份）。payload 对 CID 本身是不透明的，由本案例 Process 解析。

payload 的 molecule 布局（见 `crates/cid-spore-blindbox-policy` 的 `BlindboxPayload`）是：

1. 受益人 `Script`（开箱后 Spore 转到这个 lock）
2. 目标盒子 `OutPoint`（`tx_hash` + `index`）

官方 CID CLI 目前只能写「受益人 Script」这一种 payload，**组不出**本案例的 payload。Dapp 需要自己编码 Intention，不要把未合并的合约 CLI 改动当成已经可用。

资产限制：

- 只接受无 type、data 为空、容量不低于政策下限（默认 600 CKB）的纯 CKB。
- xUDT、带 type 的 cell、data 非空的 CKB，都会被 filter 判为不受支持。它们**不会**因为「盒子不在」而走退款。

## Process 怎么锁库存、怎么收货款

Process 状态 cell：

- lock = 本案例 Process 合约（code Type ID，`hash_type=type`）
- type = 内置 TYPE_ID
- lock args 与官方后端约定一致：`cid_code_hash[32] || cid_hash_type[1] || instance_salt`

库存 Spore **不要**锁在 CID lock 下。它们锁在同一个 Process 合约上，salt 为 `state_type_hash[32] || inv`（`ProcessLockArgs::inventory`）。状态 cell 不能使用这种 35 字节 salt，否则会并进库存 lock 组。旧的 3 字节 `inv` salt 不再是库存，已创建的库存需要按新 args 重铸。不同状态的 TYPE_ID 不能共用一批库存。

这样 Process 在 digest 里可以自己花费库存，用户不必再签一次名。verify 只允许库存作为 Burn 被消耗，并且同一笔交易里必须有一次合法的状态 Transfer（TYPE_ID 连续、1→1 重建）。库存容量不计入交易费。

货款打到政策函数 `treasury_lock()` 写死的 lock。仓库里的默认值只是演示：

```text
code_hash = 0x71 重复 32 字节，hash_type = 1，args = "treasury"
```

正式收资金前，**必须改成你自己的金库 lock 并重新编译、部署 Process**。状态 cell 只出矿工费，货款不会并进状态容量。手续费按 `(molecule_len + 4) * FEE_RATE / 1000`，`FEE_RATE = 1000`。

Spore 转移只改 lock，type、data、capacity 保持不变。不要在同一笔交易里既转移又熔掉同一个 Spore。第一版库存 data 上限是 128 KiB（`MAX_SPORE_DATA_LEN`）。assemble 把内容直接写进最终交易缓冲，这个长度能放进约 516 KiB 的 guest 堆；更大的内容会在分配前被拒绝（`SporeTransferInvalid` / 44）。受益人不能是本 Process 的 code hash，也不能是状态 args 里配置的那把 CID lock（code hash 与 hash type 都相同）。同一 code hash 的其它 hash type，包括 `data2`，仍然可以当受益人。

## filter / assemble / verify

三个 SSRI 入口的分工如下。

### `Process.batch`

固定返回 `(1, 1)`。第一版一次只开一个盒子。

### `Process.filter`

只看请求里已经打包进来的 Intention cell，**不**做 HostQuery，也**不**去链上问这个 OutPoint 还在不在。

| reason | 含义 | 后端会怎样 |
| --- | --- | --- |
| 0 | 形态合法，接受 | 进入 assemble |
| 1 | 请求本身坏了 | 记日志，Intention 继续留着，不退款 |
| 4 | 和本 Process 无关等 | 可走 DigestIncompatible 自动退款 |
| 5 | 低于最低存款 | 可走自动退款 |
| 6 | payload 解不开 / 字段不合法，或 CID `user_lock` 的 hash type 不是 0/1/2 | 可走自动退款 |

**没有 reason 7，也不会把「盒子已被花费」写成 4–7。** 一份形态正确、只是目标 OutPoint 已经不在的 Intention，filter 仍然给 0。这是第一版的明确决策：不为查活盒子去给 filter 加 HostQuery。lock args 超过 2048 字节会在解码前被判为 reason 6，避免单个超大 payload 把整桶 filter 撑爆。

### `Process.assemble`

组交易时才会用 HostQuery 去取目标盒子。

成功时交易形态是：

- 输入：恰好 Intention + Process 状态 + 该库存 Spore。多出来的输入（包括另一笔 CID 退款）是 `UnexpectedInput` / 38，不会和货款输出并成矿工费。少一个输入并不是自动退款。
- 输出：重建后的状态（扣掉手续费）+ 货款（Intention 的全部 CKB，无 type、data 为空）到金库 + Spore（只改 lock 为受益人）。第一版 verify 要求整笔交易恰好 3 个输出，避免两笔 digest 共用一笔货款。
- witness：Intention 和状态为空；库存输入为官方 Spore 0.2.2 所需的 CoBuild `WitnessLayout::SighashAll`，里面带 `TransferSpore`（spore_id、from=库存 lock、to=受益人 lock）。没有这个 action，主网和测试网上的 Spore type 都会拒绝交易。
- cell_deps 从 draft 拷贝。若 draft 里已有 `dep_type=code` 且 cell data 的 hash 等于盒子 type 的 code hash，assemble 保留它，不再追加已经不在的旧 outpoint。否则补上钉住的代码 cell。超过 256 KiB 或查不到的 dep 不算匹配。testnet 钉住的 cell 为 `0xe71e3d378ab589685cafb9ea7da6bd42c9b0b770016d32b727a1e4118ac8d680` index 0（2026-11-25 重部署，code_hash 不变），mainnet 为 `0x96b198fb5ddbd1eed57ed667068f1f1e55d07907b4c0dbd38675a69ea1b69824` index 0。部署前再核对 [VERSIONS.md](https://github.com/sporeprotocol/spore-contract/blob/master/docs/VERSIONS.md)。

失败且盒子不在（exit `42` `BoxNotLive`；只有连 draft 输入都查不到时才会落到 `36` HostQueryFailed）时：**不会退款**。后端应把这笔 Intention 隔离。用户等到 `TIMEOUT_BLOCKS = 10800` 后，自己授权 `TimeoutBurn`，按原样取回 CKB。

若受益人 lock 的 args 比库存 lock 更长，Spore 输出的 occupied 可能超过原盒子容量。assemble 会因此失败（`CapacityInsufficient` / 37），同样不自动退款。运营方预铸库存时应给盒子留出足够容量，或限制受益人脚本长度。

### 链上 `verify`

与 assemble 的约束对齐，并额外卡住库存 lock 的花费方式：没有同时进行的合法状态 Transfer，就不能单独烧掉库存。库存 lock **允许 Create**（预铸时把 Spore 锁进来，不要求 TYPE_ID），**拒绝 Transfer**。状态 TYPE_ID 只能留在状态 lock 自己身上。输出容量低于 CKB occupied（8 + data + lock + 可选 type，不含分子表头）会被拒绝。

## 怎么用自建的官方 daemon 注册

不要默认官方公开 daemon 会接受第三方注册。第一版的开发者应**自己跑一份**官方后端（`ckb-cid-backend-server`，协议行为以 `main` / `c13d0de` 为准），把这个 Process 注册进去。后端始终是 keyless 的：不持有用户或运营方私钥，也不替你签名 Intention。

建议步骤（部署和链上广播不在本仓库范围内，需你自行完成）：

1. 按 CID v0.1.4 的方式部署本案例 Process 代码 cell（新的 code Type ID，不要覆盖已有 `cid_process_example`）。
2. 创建一个 Process 状态 cell：lock 指向该 code Type ID，type 为 TYPE_ID，args 绑定你使用的 CID 部署。
3. 把预铸的 Spore 转到库存 lock（同一 code，salt = 该状态 TYPE_ID script hash 再接 `inv`）。
4. 启动官方 daemon。testnet 可参考其后端仓库的 `examples/cid.testnet.toml`。官方示例配置里通常只有 xUDT，没有 Spore。assemble 会在漏配时自己补上 Spore 代码 cell；静态 `[[cell_deps]]` 里再写一份也可以，同一个 outpoint 不会插两次。
5. 把状态身份和代码 Type ID 登记到本机 registry（默认需打开 `observe.api_bind`，一般为回环地址）：

```bash
curl -sS -X POST http://127.0.0.1:9101/v1/processes \
  -H 'Content-Type: application/json' \
  -d '{
    "identity_type_id_args": "0x<状态 cell 的 TYPE_ID args，32 字节>",
    "identity_type_id": "0x<可选，完整 type-script hash>",
    "code_type_id_args": "0x<本案例 Process 代码 cell 的 TYPE_ID args，32 字节>",
    "code_type_id": "0x<可选，完整 type-script hash>"
  }'
```

6. Dapp 自行编码 Intention 并上链。daemon 扫描到后走 filter → assemble → 提交。确认深度默认 24。

Spore 的 code_hash 请在真正部署前再核对 [官方 Deployed Info](https://docs.spore.pro)。政策库里的 testnet / mainnet 常量只是编写时的记录。

## 失败、退款和超时

能花掉这笔 Intention 的路径仍然只有 CID 的三条：

- **digest_ok**：盒子还在，Process 配对成功，Spore 交给受益人，货款进金库。
- **DigestIncompatible**：仅当 filter 给出 reason 4–7。第一版不会因为「盒子没了」走到这里。
- **TimeoutBurn**：10800 个块之后，由用户自己授权，按原额取回。

因此：

- 盒子还在，但 payload 解不开、存款不足：filter 给出 reason 5 或 6。**reason 4–7 只决定官方 daemon 会不会尝试提交 DigestIncompatible 退款交易**；链上是否退得成，仍由 CID lock 自己的规则决定。CID 认纯 CKB，以及数量合法的标准 xUDT。第一版 Process 本身只接受纯 CKB，所以 reason 5/6 这条路径退的是 CKB。
- 资产形态不对：filter 给出 reason 4，daemon 仍可能尝试退款。若误锁的是数量合法的标准 xUDT，CID **可以**把它退回 user_lock。若是 Spore 或 data 非空的未类型 cell 等 CID 不认的资产，退款和 TimeoutBurn 都花不掉，这类 Intention 等于锁死，Dapp 不应写成「会自动退回」。
- 盒子已经被消耗：filter 仍接受（reason 0），assemble 失败，daemon 应隔离而**不会**走 4–7 自动退款。Intention 继续锁在 CID lock 下，直到用户超时自取。Dapp 必须把这种状态显示成「已隔离，等超时」，而不是「已自动退款」。

### 观察路径（必做）

对**同一个已经花掉的 OutPoint** 再付一笔合法 Intention，预期是：

1. filter 返回 0（接受）；
2. assemble 失败（盒子不在）；
3. 这笔 CKB **不会**自动退回；
4. 用户等到超时后，用 TimeoutBurn 取回。

集成测试 `guest_assemble_fails_when_box_is_not_live_and_is_not_a_filter_refund` 在链下 SSRI 里覆盖了第 1、2 点：filter 仍返回 0，assemble 以 `BoxNotLive`（42）失败。它不模拟官方 daemon 的隔离流程，也不广播 TimeoutBurn；那两步由 CID 协议和自建 daemon 的既有行为保证，需要在你自己跑 daemon 时观察。

## 构建与测试

需要 Rust stable、`riscv64imac-unknown-none-elf`、以及可用于交叉编译的 clang（`scripts/find_clang` 会按 18…系统 clang 的顺序查找）。

```bash
make fmt
make clippy
cargo test            # 默认：政策与协议形态，不需要 ELF
make build            # 编出 RISC-V ELF 到 build/release/
make test             # 先 build，再跑 ignored 客户机测试和 FakeRpc VM 测试
```

默认 `cargo test` 不会链接 RISC-V 合约。Guest 测试也可手动指定：

```bash
# 在仓库根目录执行；路径必须是绝对路径，或相对 *tests 包* 的位置。
export CID_SPORE_BLINDBOX_PATH="$PWD/build/release/cid_spore_blindbox_process"
cargo test -- --include-ignored
```

本仓库不部署合约，不广播交易，也不在测试里花费 testnet。

## 仓库结构

- `crates/cid-spore-blindbox-policy`：payload、库存 salt、金库 lock、filter 分类（无 HostQuery）
- `contracts/cid_spore_blindbox_process`：SSRI Process 与链上 verify
- `tests`：主机测试、需要 ELF 的 ignored 客户机测试，以及 `vm` feature 下的 FakeRpc 测试（含 testnet Spore 二进制）
- `docs/PLAN.md`：案例方案与已定决策

## 第一版明确不做

随机开箱、digest 里 mint、自动查询盒子存活并退款、把 Spore 当作 Intention 资产、复用或原地替换 `cid_process_example`、改 CID lock / 官方后端协议。这些若要做，需要单独的 Process 政策，而不是悄悄改这一版。

带 mutant 参数的 `content-type` 需要额外的 extension cell dep。第一版不插入这些 dep，这类盒子会被 Spore type 脚本拒绝。普通没有 mutant 的内容（例如 `text/plain`）可以转移。Cluster 仍不参与 transfer。

FakeRpc 测试把仓库里的 testnet Spore 二进制（`tests/binaries/spore_testnet_0.2.2-beta.2`，只读拉取后核对过 data hash）放进交易，跑通一笔 digest：Process lock 与这份 Spore type 都是 exit 0，CoBuild `TransferSpore` 被该二进制接受。测试不向节点提交交易。mainnet 那份二进制没有执行。演示金库是占位 lock，VM 里解析不了它的代码 cell，测试会跳过这个 lock 组；Process 仍然按字节检查货款输出。纯 Create（只有库存 lock 输出、没有对应输入）在 CKB 上不会执行 lock，VM 同样组不出这个 lock 组。
