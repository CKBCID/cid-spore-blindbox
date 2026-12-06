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

受益人应使用能花费 Spore 的钱包 lock。Process 拒绝订单使用的 CID lock 作为受益人，也拒绝已公布的 testnet CID v0.1.4 二进制的 `data`、`data1` 和 `data2` 别名。这些地址会在 filter 被判为 reason 6，assemble 和链上校验也会拒绝。

官方 CID CLI 目前只能写「受益人 Script」这一种 payload，**组不出**本案例的 payload。Dapp 需要自己编码 Intention，不要把未合并的合约 CLI 改动当成已经可用。

资产限制：

- 只接受无 type、data 为空的纯 CKB。600 CKB 是 filter 的预检查下限。最终成交价还要满足下文的库存规则。
- xUDT、带 type 的 cell、data 非空的 CKB，都会被 filter 判为不受支持。它们**不会**因为「盒子不在」而走退款。

## Process 怎么锁库存、怎么收货款

Process 状态 cell：

- lock = 本案例 Process 合约（code Type ID，`hash_type=type`）
- type = 内置 TYPE_ID
- lock args 与官方后端约定一致：`cid_code_hash[32] || cid_hash_type[1] || instance_salt`

库存 Spore 使用同一个 Process 合约，lock args 使用以下布局。状态 cell 的 `instance_salt` 保留 `inv` 前缀给库存。

```text
cid_code_hash[32] || cid_hash_type[1] || "inv" || state_type_hash[32] || minimum_price_le[8]
```

`state_type_hash` 是状态 cell 的完整 TYPE_ID script hash，与 Intention 的 `process_type_hash` 相同。`minimum_price_le` 是运营方为该盒子设置的最低成交价，使用 shannons 的小端 `u64`。Rust 端可以用 `ProcessLockArgs::inventory(...).encode()` 生成完整 args。

链上与 assemble 都要求付款至少达到 `max(600 CKB, minimum_price, 库存 cell 容量)`。库存的全部容量随 Spore 一起交割，运营方若希望获得正的净收入，应把溢价加在库存容量上。挂牌下限写入库存 lock 后固定。金库接收 Intention 的全部容量。Dapp 应在买家签字前读出目标库存的实例和最低成交价，按实际容量计算付款并展示总额。

旧版仅含 `inv` 的库存缺少实例和价格信息。本版本需要新的 Process 代码 Type ID、状态 cell 和按新格式锁定的库存。旧库存继续使用其原代码部署处理。

这样 Process 在 digest 里可以自己花费库存，用户不必再签一次名。verify 只允许库存作为 Burn 被消耗，并且同一笔交易里必须有一次合法的状态 Transfer（TYPE_ID 连续、1→1 重建）。库存容量不计入交易费。

货款打到政策函数 `treasury_lock()` 写死的 lock。仓库里的默认值只是演示：

```text
code_hash = 0x71 重复 32 字节，hash_type = 1，args = "treasury"
```

正式收资金前，**必须改成你自己的金库 lock 并重新编译、部署 Process**。状态 cell 只出矿工费，货款不会并进状态容量。手续费按 `(molecule_len + 4) * FEE_RATE / 1000`，`FEE_RATE = 1000`。

Spore 转移只改 lock，type、data、capacity 保持不变。库存的完整 cell data 上限是 128 KiB，包括 Molecule 头、内容类型、内容和可选 Cluster ID。CI 使用真实 CID 和 Spore 脚本验证此上限。

### 给状态 cell 补充手续费余额

创建状态 cell 时，可把 `instance_salt` 编码为 `"topup" || funder_lock_hash[32] || instance_suffix`。其中 `funder_lock_hash` 是运营方出资 lock 的完整 script hash，后缀可为空。用官方 `create-process` 时可以把这段字节的十六进制写入请求的 `process_lock_salt`，状态 data 可保持为空。

补资交易花费当前状态 cell 和一个由该 lock 控制的纯 CKB 输入，重建同一个状态并提高其容量。可加一个同出资 lock 的纯 CKB 找零输出，容量差支付矿工费。运营方按自己的 lock 规则授权出资输入，并添加所需的 cell deps。补资后，daemon 根据原 TYPE_ID 查找新的状态 OutPoint。建议在接受新订单前检查状态余额是否足够支付该笔 digest 的手续费。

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
| 6 | payload 解不开 / 字段不合法 | 可走自动退款 |

**没有 reason 7，也不会把「盒子已被花费」写成 4–7。** 一份形态正确、只是目标 OutPoint 已经不在的 Intention，filter 仍然给 0。这是第一版的明确决策：不为查活盒子去给 filter 加 HostQuery。lock args 超过 2048 字节会在解码前被判为 reason 6，避免单个超大 payload 把整桶 filter 撑爆。

### `Process.assemble`

组交易时才会用 HostQuery 去取目标盒子。

成功时交易形态是：

- 输入：Intention + Process 状态 + 该库存 Spore
- 输出：重建后的状态（扣掉手续费）+ 货款（Intention 的全部 CKB，无 type、data 为空）到金库 + Spore（只改 lock 为受益人）。第一版 verify 要求整笔交易恰好 3 个输出，避免两笔 digest 共用一笔货款。
- witness：Intention 和状态为空；库存输入为官方 Spore 0.2.2 所需的 CoBuild `WitnessLayout::SighashAll`，里面带 `TransferSpore`（spore_id、from=库存 lock、to=受益人 lock）。没有这个 action，主网和测试网上的 Spore type 都会拒绝交易。
- cell_deps 从 draft 拷贝，并且 **assemble 会补上 Spore 代码 cell**（按盒子的 code hash 选 testnet 或 mainnet，`dep_type=code`）。draft 里已经有同一个 outpoint 且 `dep_type=code` 时不重复插入。testnet 当前代码 cell 为 `0xe71e3d378ab589685cafb9ea7da6bd42c9b0b770016d32b727a1e4118ac8d680` index 0（2026-11-25 重部署，code_hash 不变），mainnet 为 `0x96b198fb5ddbd1eed57ed667068f1f1e55d07907b4c0dbd38675a69ea1b69824` index 0。部署前再核对 [VERSIONS.md](https://github.com/sporeprotocol/spore-contract/blob/master/docs/VERSIONS.md)。

目标盒子查询失败时返回 exit 42（`BoxNotLive`），草稿输入查询失败时返回 exit 36（`HostQueryFailed`）。exit 42 也可能由 RPC 查询故障触发，Dapp 应独立查询库存是否仍 live。付款低于库存 lock 中的挂牌下限或库存 cell 容量时返回 exit 33。以上组装失败都保留用户的 Intention，超时后可由用户授权 `TimeoutBurn`。

若受益人 lock 的 args 比库存 lock 更长，Spore 输出的 occupied 可能超过原盒子容量。assemble 会因此失败（`CapacityInsufficient` / 37），同样不自动退款。运营方预铸库存时应给盒子留出足够容量，或限制受益人脚本长度。

### 链上 `verify`

链上校验绑定库存的状态 TYPE_ID、订单指定的 OutPoint、付款和 Spore 输出。库存离开原 lock 时，必须同时完成该实例的有效 digest。CKB 在创建库存输出时不执行库存 lock，运营方应在入库前检查数据大小、Spore 版本、成交价和库存参数。状态 TYPE_ID 只能留在对应的状态 lock 上。输出容量至少要覆盖 CKB occupied。

## 创建 Process 状态 cell

本仓库提供 `create-state-cell` 工具用于构建 Process 状态 cell 交易和生成后端注册参数。

### 编译工具

```bash
cargo build --package create-state-cell --release
```

编译后的二进制在 `target/release/create-state-cell`。

### 使用方式

该工具有两个子命令：

#### 1. `create` - 构建状态 cell 交易

```bash
./target/release/create-state-cell create \
  --process-code-type-id-args 0x<本案例Process代码cell的TYPE_ID args, 32字节> \
  --cid-code-hash 0x<CID lock code hash, 32字节> \
  --cid-hash-type 1 \
  --instance-salt 0x<可选的实例标识> \
  --capacity-ckb 200 \
  --funding-input 0x<出资tx_hash>-<index> \
  --funding-input-capacity-ckb 1000 \
  --change-lock-code-hash 0x<找零lock code_hash> \
  --change-lock-args 0x<找零lock args>
```

该命令输出：
- 完整的状态 cell lock args
- 交易骨架（inputs/outputs）
- 计算出的 TYPE_ID args（交易上链后的状态 cell 身份）
- 后端注册所需的 JSON 格式

**重要**：工具**不会**自动广播交易。你需要：
1. 手动添加 TYPE_ID script 到输出 0（工具会告诉你具体参数）
2. 对交易签名
3. 广播到 CKB 网络
4. 等待确认（默认 24 个块）

#### 2. `registration` - 为已有状态 cell 生成注册 JSON

如果状态 cell 已经上链，可以直接生成注册 JSON：

```bash
./target/release/create-state-cell registration \
  --identity-type-id-args 0x<状态cell的TYPE_ID args> \
  --code-type-id-args 0x<Process代码cell的TYPE_ID args>
```

## 怎么用自建的官方 daemon 注册

不要默认官方公开 daemon 会接受第三方注册。第一版的开发者应**自己跑一份**官方后端（`ckb-cid-backend-server`，协议行为以 `main` / `c13d0de` 为准），把这个 Process 注册进去。后端始终是 keyless 的：不持有用户或运营方私钥，也不替你签名 Intention。

**后端 API 确认**：官方 `ckb-cid-backend-server` main 分支的 `POST /v1/processes` 注册接口接受以下字段（见 `crates/cid-backend-daemon/src/registry_api.rs`）：
- `identity_type_id_args`：状态 cell 的 TYPE_ID args（32 字节）
- `identity_type_id`：可选，完整 type-script hash
- `code_type_id_args`：Process 代码 cell 的 TYPE_ID args（32 字节）
- `code_type_id`：可选，完整 code type-script hash

建议步骤（部署和链上广播不在本仓库范围内，需你自行完成）：

1. 按 CID v0.1.4 的方式部署本案例 Process 代码 cell（新的 code Type ID，不要覆盖已有 `cid_process_example`）。
2. 使用 `create-state-cell` 工具构建状态 cell 交易，或手动创建：lock 指向该 code Type ID，type 设为 TYPE_ID，args 绑定 CID 部署。需要补资时按上文配置出资 lock hash。
3. 把预铸的 Spore 转到库存 lock，编码状态 TYPE_ID script hash 和每盒最低成交价。
4. 启动官方 daemon。testnet 可参考其后端仓库的 `examples/cid.testnet.toml`。官方示例配置里通常只有 xUDT，没有 Spore。assemble 会在漏配时自己补上 Spore 代码 cell；静态 `[[cell_deps]]` 里再写一份也可以，同一个 outpoint 不会插两次。
5. 把状态身份和代码 Type ID 登记到本机 registry（默认需打开 `observe.api_bind`，一般为回环地址）。可使用 `create-state-cell` 输出的 JSON 格式：

```bash
curl -sS -X POST http://127.0.0.1:9101/v1/processes \
  -H 'Content-Type: application/json' \
  -d '{
    "identity_type_id_args": "0x<状态 cell 的 TYPE_ID args，32 字节>",
    "code_type_id_args": "0x<本案例 Process 代码 cell 的 TYPE_ID args，32 字节>"
  }'
```

6. Dapp 自行编码 Intention 并上链。daemon 扫描到后走 filter → assemble → 提交。确认深度默认 24。

Spore 的 code_hash 请在真正部署前再核对 [官方 Deployed Info](https://docs.spore.pro)。政策库里的 testnet / mainnet 常量只是编写时的记录。

## 失败、退款和超时

能花掉这笔 Intention 的路径仍然只有 CID 的三条：

- **digest_ok**：盒子还在，Process 配对成功，Spore 交给受益人，货款进金库。
- **DigestIncompatible** 由 CID lock 根据交易形态校验。官方 daemon 在 filter 给出 reason 4–7 时尝试提交这类自动退款交易。
- **TimeoutBurn**：10800 个块之后，由用户自己授权，按原额取回。

因此：

- payload 解不开或存款低于全局 600 CKB 下限时，filter 给出 reason 6 或 5。盒子特定的付款下限由 assemble 和链上校验检查。**reason 4–7 只决定官方 daemon 会不会尝试提交 DigestIncompatible 退款交易**；链上是否退得成，仍由 CID lock 自己的规则决定。CID 认纯 CKB，以及数量合法的标准 xUDT。第一版 Process 本身只接受纯 CKB，所以 reason 5/6 这条路径退的是 CKB。
- 资产形态不对：filter 给出 reason 4，daemon 仍可能尝试退款。若误锁的是数量合法的标准 xUDT，CID **可以**把它退回 user_lock。若是 Spore 或 data 非空的未类型 cell 等 CID 不认的资产，退款和 TimeoutBurn 都花不掉，这类 Intention 等于锁死，Dapp 不应写成「会自动退回」。
- 盒子已经被消耗时，filter 仍接受形态合法的 Intention（reason 0）。daemon 会记录组装失败并按有限预算尝试其他候选，没有可提交交易时可返回 `RetryLater`。如果链上确认盒子已被消耗且 Intention 仍 live，Dapp 可以显示「盒子已不可用，等待超时取回」，并显示该 Intention 上链高度加 10800 所得的超时高度。查询失败时应保留待确认状态。

### 观察路径（必做）

对**同一个已经花掉的 OutPoint** 再付一笔合法 Intention，预期是：

1. filter 返回 0（接受）；
2. assemble 失败（盒子不在）；
3. 这笔 CKB **不会**自动退回；
4. 用户等到超时后，用 TimeoutBurn 取回。

集成测试 `guest_assemble_fails_when_box_is_not_live_and_is_not_a_filter_refund` 在本地覆盖前两步。后两步可以用自建 daemon 和测试链观察。

## 构建与测试

需要 Rust stable、`riscv64imac-unknown-none-elf`、以及可用于交叉编译的 clang（`scripts/find_clang` 会按 18…系统 clang 的顺序查找）。

```bash
make fmt
make clippy
cargo test            # 默认：政策与协议形态，不需要 ELF
make build            # 编出 RISC-V ELF 到 build/release/
make test             # 构建 ELF，运行主机、SSRI 和 CKB VM 测试
```

默认 `cargo test` 不会链接 RISC-V 合约。Guest 测试也可手动指定：

```bash
# 在仓库根目录执行；路径必须是绝对路径，或相对 *tests 包* 的位置。
export CID_SPORE_BLINDBOX_PATH="$PWD/build/release/cid_spore_blindbox_process"
cargo test --locked -p cid-spore-blindbox-tests --features vm -- --include-ignored
```

本仓库不部署合约，不广播交易，也不在测试里花费 testnet。

## 仓库结构

- `crates/cid-spore-blindbox-policy`：payload、库存 salt、金库 lock、filter 分类（无 HostQuery）
- `contracts/cid_spore_blindbox_process`：SSRI Process 与链上 verify
- `tests` 包含主机、SSRI 和 CKB VM 测试，以及匹配公开部署 data hash 的 CID 和 Spore 二进制
- `docs/PLAN.md` 保存初版设计背景

## 第一版明确不做

随机开箱、digest 里 mint、自动查询盒子存活并退款、把 Spore 当作 Intention 资产、复用或原地替换 `cid_process_example`、改 CID lock / 官方后端协议。这些若要做，需要单独的 Process 政策，而不是悄悄改这一版。

带 mutant 参数的 `content-type` 需要额外的 extension cell dep。第一版不插入这些 dep，这类盒子会被 Spore type 脚本拒绝。普通没有 mutant 的内容（例如 `text/plain`）可以转移。Cluster 仍不参与 transfer。

CKB VM 集成测试把 `Process.assemble` 返回的原始交易交给 CKB 脚本验证器，执行真实 CID v0.1.4、状态和库存 Process lock、内置 TYPE_ID，以及 testnet Spore 0.2.2-beta.2。它校验两份部署二进制的 data hash，并测试 128 KiB 库存、货款和状态手续费。这组测试在本地执行，主网 Spore 二进制和真实 daemon 联调需另行验证。

- `tests/binaries/cid_testnet_v0.1.4` 对应 CID v0.1.4 的 testnet 部署记录。 [CID 部署记录](https://github.com/ashuralyk/ckb-common-intention-dispatcher/blob/b2d01e0a5a9760c8ee627633365aa98dd7a99859/deployment/testnet/ckb_common_intention_dispatcher.json)
- `tests/binaries/spore_testnet_0.2.2-beta.2` 对应 Spore 0.2.2-beta.2 的 testnet 部署记录。 [Spore 部署记录](https://github.com/sporeprotocol/spore-contract/blob/master/docs/VERSIONS.md)
