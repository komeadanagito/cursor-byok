# QueryOne 自托管中继

一台中继管理多台电脑。账号服务验证登录，主机通过出站 WebSocket 注册，手机通过中继访问主机。主机负责审批、设备会话、工作区和文件权限。中继看得到登录请求和转发内容，请只连接自己信任的中继。

```text
apps/remote-relay/
├── src/
│   ├── main.rs           读取配置并锁定独立数据目录
│   ├── lib.rs            组装路由并校验 Host 和 Origin
│   ├── identity.rs       调用 QueryOne 登录和 2FA，签发独立中继凭据
│   ├── cloud/
│   │   ├── mod.rs        浏览器账号验证、电脑列表和远程解绑
│   │   ├── devices.rs    浏览器登录列表的公开字段、名称和远程退出接口
│   │   ├── requests.rs   已验证邮箱收件箱和批准、拒绝操作
│   │   └── session.rs    保存短时登录状态并轮换 Cookie 和 CSRF 凭据
│   ├── host_requests/
│   │   ├── mod.rs        处理主机签名的申请、轮询、取消和领取
│   │   ├── proof.rs      验证 Ed25519 签名、目标、时效及主机匹配码
│   │   └── store.rs      持久化申请、防重放记录和一次性绑定事务
│   ├── activity.rs       按当前主机连接聚合匿名活动计数
│   ├── environments.rs  原子更新账号绑定并管理在线连接
│   ├── limits.rs         按对端地址、机器和操作限流
│   ├── browser.rs        提供内置手机资源并筛选可转发请求
│   ├── tunnel.rs         接管主机连接并分发 HTTP 和 WebSocket 消息
│   └── wire.rs           定义主机和中继各自允许发送的帧
├── migrations/           创建中继专用 SQLite 表和索引
└── tests/
    ├── cases/            验证登录、隔离、转发和双进程崩溃恢复
    ├── container.sh      在无外网的临时容器中验证镜像和数据卷
    └── support/          提供临时认证服务和子进程管理
```

## 启动

在仓库根目录运行。示例假设可信 QueryOne 认证服务已在本机 8080 端口运行。只做联调时直接运行下方测试，测试会自行创建模拟认证服务。

```sh
umask 077
export QUERYONE_RELAY_AUTH_URL=http://127.0.0.1:8080
export QUERYONE_RELAY_PUBLIC_URL=http://127.0.0.1:8090
export QUERYONE_RELAY_DATA_DIR="$HOME/.local/share/queryone-relay"
export QUERYONE_RELAY_LISTEN=127.0.0.1:8090
cargo run -p queryone-remote-relay
```

在主机的远程控制设置中填入 `QUERYONE_RELAY_PUBLIC_URL`。回环地址只适合同机测试。手机访问时应使用独立的 HTTPS 域名，把请求反向代理到监听地址，保留公开的 Host、Origin 和 WebSocket 升级头，空闲超时设为超过 60 秒。不要在该域名挂载其他脚本，也不要记录请求体、Authorization、文件查询参数或配对链接。中继只读取直接连接的对端 IP，反向代理后的请求会共用一个 IP 配额。

两个 URL 都必须是无路径、账号、查询或片段的 HTTPS 源，仅回环允许 HTTP。缺少认证源、公开源或数据目录时启动失败。监听地址默认 `127.0.0.1:8090`。每个目录只允许一个中继进程，使用 `relay.lock` 和 `relay.sqlite3`。备份运行中的数据库请使用 SQLite 备份接口，保留 WAL 中已提交的事务。

### Docker

从仓库根目录构建 `remote-relay` 目标，省略 `--target` 仍会构建 `cursor-server`。将两个示例域名替换为中继的公开 HTTPS 地址和容器可访问的可信认证服务地址。容器内的 `127.0.0.1` 指向容器自身。

```sh
docker build --target remote-relay -t queryone-remote-relay:local .
docker run --rm --name queryone-remote-relay \
  --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  --publish 127.0.0.1:8090:8090 \
  --mount type=volume,source=queryone-relay-data,target=/data \
  --env QUERYONE_RELAY_PUBLIC_URL=https://relay.example.com \
  --env QUERYONE_RELAY_AUTH_URL=https://accounts.example.com \
  queryone-remote-relay:local
```

镜像默认以 UID 10001 在容器内监听 `0.0.0.0:8090`。保留非 root 用户，只将宿主机回环端口交给上方配置的 HTTPS 反向代理。`/data` 独占保存 SQLite 数据库、WAL 和目录锁。删除容器后复用同一命名卷即可保留绑定。浏览器登录和在线连接随进程结束失效。改用宿主机目录时，先确保 UID 10001 对该私有目录可读写。

本地运行 `sh apps/remote-relay/tests/container.sh queryone-remote-relay:local` 可验证镜像。测试不发布端口，使用独立临时卷，检查缺失配置时拒绝启动、健康检查、静态资源和重建容器后数据库复用。

## 连接流程

```text
电脑 → POST /auth/device-login[/2fa] → 已配置的 /api/v1/auth/login[/2fa]
    ← 绑定 ID、机器凭据或 5 分钟内有效的二次验证标识
    → WS /tunnel/connect + Bearer → 主机收取 ready，进入转发循环
    → GET /api/environments + Bearer → 本账号的 {id, name, online, url, activity} 列表
浏览器 → / → 短期账号登录 → 选择本账号的一台在线电脑
手机 → /m/{id}/ → crates/remote-client/web 的内置页面
    → POST api/pair → 主机验证一次性二维码，或等待桌面批准、拒绝、取消
    → WS ws → 主机验证手机令牌后发送会话
    → GET api/file?path=... + Bearer → 主机检查设备和工作区
探测 → GET /m/{id}/.well-known/queryone/environment → 主机返回相同 ID
注销 → POST /auth/device-logout + Bearer → 撤销本机凭据并关闭关联连接
```

- 中继只使用登录服务返回的用户 ID 和邮箱。数据库保存账号、机器标识、凭据的摘要以及显示名称。密码、认证服务令牌、2FA 验证码、手机令牌均不入中继数据库。认证源参与账号和机器凭据的摘要计算。主机的 `client_key` 应和机器凭据一样保密。
- 同账号同主机重新登录时复用 ID 并轮换凭据。切换账号时撤销原绑定。注销记录清空名称和凭据，启动时清理撤销超过 30 天的记录。在线状态只保存在进程内。同一连接被接管时旧连接收到关闭码 4001，迟到的断开事件不会移除新连接。
- 主机不能向同源页面提供脚本或任意管理接口。浏览器请求只转发必要的头，文件响应强制下载，禁止嗅探和嵌入。配对秘密在 URL 片段内，由浏览器提交。空码只申请主机审批。每台电脑每个对端 IP 每分钟最多发起 6 次审批，另有 60 次轮询额度。
- 认证服务若启用了额外人机验证，中继可透传 Turnstile 或腾讯验证码字段，当前主机登录表单仅提供账号密码和 2FA。

## 浏览器账号

在浏览器打开中继根地址。内置账号页面由 `crates/remote-client/cloud` 提供，资源位于 `/connect/`。登录后可查看本账号的电脑和活动计数。选择电脑后仍需一次性二维码或电脑端审批。退出浏览器账号只关闭目录会话，已配对的手机应在对应电脑上移除。

| 接口 | 作用 |
|---|---|
| `GET /api/cloud/session` | 获取匿名或已登录会话、用户邮箱、机器列表、浏览器登录列表 `devices`、`expires_at_ms` 和 `csrf_token` |
| `POST /api/cloud/login` | 提交 `email` 和 `password` 登录 |
| `POST /api/cloud/environments/{id}/unlink` | 使用本次登录的邮箱和重新输入的 `password` 验证移除操作 |
| 上述两个 POST 地址追加 `/2fa` | 提交本次操作返回的 `temp_token` 和 `totp_code` |
| `POST /api/cloud/logout` | 关闭账号会话并删除 Cookie，返回 204 |
| `POST /api/cloud/devices/{id}/logout` | 退出本账号在另一浏览器上的登录，返回 204 并保留当前 Cookie 和 CSRF |

POST 使用同源 JSON 请求、当前 Cookie 和 `X-QueryOne-CSRF` 头。会话保存在中继内存，固定 15 分钟有效，重启后失效。Cookie 带 HttpOnly 和 SameSite=Strict，在 HTTPS 上使用 Secure 和 `__Host-` 前缀。登录和移除成功返回 200，轮换会话和 CSRF。需 2FA 时返回 202 和仅当前浏览器、操作、目标绑定可用的五分钟验证码标识。密码或动态码不匹配返回 401，CSRF 或会话无效返回 403，目标不可见返回 404，重绑或并发冲突返回 409，验证码过期返回 410，限流返回 429。

`devices` 只包含本账号在中继上完成验证且仍有效的浏览器登录。匿名会话返回空数组。每项包含 `id`、`name`、`current`、`issued_at_ms` 和 `expires_at_ms`，当前登录排在第一位。名称仅取浏览器和系统类别，不保存原始 User-Agent。每次成功登录或重新验证移除电脑时，随机生成独立的 32 位十六进制 ID，旧 ID 随旧会话失效。该 ID 不能用于认证。

退出其他浏览器时向对应地址 POST `{}`。目标已退出、过期或属于其他账号均返回 404。对当前会话使用此接口或遇到正在提交的验证操作会返回 409。登录退出后该浏览器无法再批准电脑申请或完成未提交的二次验证。此操作保留主机绑定、隧道连接及电脑上已配对的手机权限。

账号远程移除与主机自行注销的行为不同。远程移除在同一事务中删除本次绑定并保留旧凭据摘要 30 天，随后断开手机和对应隧道。在线主机收到 4403，离线主机凭相同旧令牌重连时收到 401 和 `x-queryone-tunnel-revoked: 1`。普通认证失败不会携带该标记。下一次绑定创建新机器 ID，主机清除旧手机授权。仅持有机器凭据无法远程移除其他电脑。

### 手机离线期间的解绑

手机重新连到 `/m/{id}/ws` 时，中继按以下规则处理。只有收到明确撤销信号，手机客户端才会清除这台电脑的授权、草稿和待发送命令。

| 电脑状态 | 同源手机重新连接时的结果 |
|---|---|
| 在线 | 进入当前主机连接，由主机验证手机凭据 |
| 临时断网、关闭手机遥控、中继重启后尚未重连、未知机器 ID | HTTP 503，手机保留配置并自动重试 |
| 账号远程解绑，或电脑主动注销且尚未重绑 | 在 30 天内完成 WebSocket 握手后立即发送关闭码 4403，只发关闭帧，不建立设备会话 |
| 电脑注销后用同一 ID 重新绑定 | 按当前绑定和在线状态处理，由主机拒绝失效的手机令牌 |
| 远程解绑后重新绑定 | 新 ID 独立工作，旧 ID 在保留期内继续返回 4403 |

迁移 `0004` 在原有撤销记录中加入机器 ID 摘要和局部唯一索引。老版本远程移除时没有记录对应的 ID，无法推断其归属。旧记录和已过期记录均返回 503。在线握手直接读取连接表，离线时在同一个目录锁内执行一条索引查询。离线查询按对端 IP 共用每分钟 60 次的限额，超过返回 429。限额独立于在线连接。

## 无密码电脑绑定

在电脑端填写中继地址和收件账号。在已登录该账号的浏览器里打开中继根地址，核对电脑端与浏览器显示的八位匹配码和主机自报名称，确认后批准。可以拒绝陌生申请，也可以撤回尚未被电脑领取的批准。电脑完成绑定后，手机配对仍须主机单独授权。

```text
电脑 POST /v1/host-requests                         → pending，返回 hr_ 开头的申请 ID
账号 GET  /v1/client/host-requests                  → 当前已验证邮箱的待处理和已批准申请
账号 POST /v1/client/host-requests/{id}/approve     → approved，必须匹配选中的 hostKeyThumbprint
账号 POST /v1/client/host-requests/{id}/reject      → rejected，待处理或尚未领取均可拒绝
电脑 POST /v1/host-requests/{id}/poll               → 仅 approved 返回五分钟内有效的 challenge
电脑 POST /v1/host-requests/{id}/link               → linked，原子创建绑定并消耗批准
电脑 POST /v1/host-requests/{id}/cancel             → cancelled，终态保持不变
```

- 电脑每次 POST 只提交 `{proof}`。签名使用 EdDSA 和 Ed25519 的 SPKI 公钥。中继用 `spki` 解析密钥，`ring` 校验签名，并检查 JWT 类型、公开源、签发者、主机、操作、申请 ID 和最多 5 分钟的时效。每次生成独立的 `jti`，已接受的签名不能在重启后重放。
- 主机标识由公钥 DER 的 SHA-256 得到。匹配码按 T3 的 `hostRequestCode` 从申请 ID 和公钥指纹计算。最终领取证明包含中继刚签发的随机挑战和原有的 `clientKey`。中继保留挑战摘要。重新轮询获批申请会替换上一次的挑战。
- 邮箱只持久化为标准化摘要和掩码。所有者来自认证服务返回的邮箱。每个来源和每个收件地址每分钟最多发起 20 次申请，每地址最多 10 条待处理。相同密钥重复申请同一地址会返回原 ID，更换收件地址会取消上一条申请。
- 待批准申请有效 7 天，批准后重新获得 7 天领取期限。过期后禁止领取。中继在启动和新申请时清理已过期超过 7 天的记录。浏览器端的批准和拒绝使用账号会话以及同源 CSRF 校验。
- 申请、轮询与取消遵循 T3 的 `t3-env-host-request+jwt`，领取使用 `t3-env-link+jwt`。QueryOne 领取参数为 `requestId`、`challenge`、`clientKey` 和公共声明。结果包含 `machine_id`、`token`、掩码 `email` 和 `url`，可直接沿用电脑端的反向连接流程。

## 活动摘要

中继通过 `ready.agent_activity=true` 声明支持匿名快照。主机在连接后、状态变化时和定时刷新时发送 `{"type":"agent_activity","rows":[{"phase":"running","updated_at_ms":1770000000000}]}`，只包含阶段和活动实际变化的毫秒时间戳。每台电脑最多 256 行，每个连接每秒最多处理 4 次，完整空数组清空状态。带额外字段的行、未知阶段和错误时间戳会使整份快照失效，保留上一份有效数据。

机器列表中的 `activity` 只含 `running`、`waiting_for_approval`、`waiting_for_input`、`completed`、`failed` 五个计数。按 T3 的时间窗口，运行和启动中的活动保留 2 小时，等待输入或审批保留 24 小时，完成与失败保留 15 分钟。`stale` 不计入当前工作。时间窗口按活动更新时间计算。断线、同机接管、解绑和重启时立即清空。中继不持久化活动明细。

## 复跑

```sh
cargo test -p queryone-remote-relay
cargo test -p queryone-remote-relay --test relay cases::enrollment -- --nocapture
cargo test -p queryone-remote-relay --test relay cases::offline -- --nocapture
cargo build -p cursor-server --bin cursor-server
cargo test -p queryone-remote-relay --test relay real_host -- --ignored --nocapture
```

常规测试包含真实 HTTP 和 WebSocket、并发登录、数据库写入失败回滚、凭据轮换、账号会话、活动摘要和中继崩溃。无密码测试使用临时 Ed25519 密钥和真实中继，覆盖重复申请、审批撤回、跨账号拒绝、时效、重放和领取回滚。离线测试覆盖并发握手、写入失败回滚、解绑后重启、同机重绑和保留期清理，并比较旧版数据库升级前后的实际副本。最后一条测试使用上一条构建的同目录主机二进制，独立临时 HOME 和两个 SQLite 数据目录，所有端口只绑定回环。它覆盖两个账号、2FA、审批、一次性二维码、手机连接、工作区边界、分别强制终止主机与中继、重连、浏览器 2FA 远程解绑、重绑后拒绝旧手机和主机注销。测试对每阶段数据库执行 `VACUUM INTO` 和 `PRAGMA integrity_check`，打印副本字节数、绑定行数、账号数、有效和撤销数、远程移除摘要数。无需生产令牌、付费服务或已启动的桌面端。

## 上游对应

基于本机已拉取的 [T3 Code 7f1fc05d](https://github.com/pingdotgg/t3code/tree/7f1fc05dc29574b5744a43c1b31a6b5293599c36) 和 [MIT 许可](../../licenses/t3code-MIT.txt)。表内省略的 T3 根路径为 `infra/relay/`。

| T3 源文件 | QueryOne 的实现 |
|---|---|
| `src/environments/EnvironmentLinks.ts`、`EnvironmentCredentials.ts`、`src/persistence/schema.ts` | `environments.rs` 和 SQL 迁移保留账号隔离、同机接管、凭据撤销与保留期限 |
| `src/http/Api.ts`、`src/environments/HostRequests.ts`、仓库根 `packages/shared/src/relayUrl.ts` | `lib.rs`、`identity.rs`、`limits.rs` 实现源校验、认证和请求限制 |
| `src/environments/EnvironmentConnector.ts`、`ManagedEndpointProvider.ts`、`ManagedEndpointAllocations.ts` | `browser.rs` 和 `tunnel.rs` 将可达性、端点分配和连接所有权映射到已有反向隧道 |
| `src/environments/HostRequests.ts`、仓库根 `packages/contracts/src/relayHostRequests.ts`、`packages/shared/src/hostRequest.ts` 和 `relayJwt.ts` | `host_requests/` 和 `cloud/requests.rs` 转译签名、匹配码、申请状态、限额、审批及单次领取 |
| `src/http/Api.ts` 中的 `listEnvironments` 和 `unlinkEnvironmentRecord`、仓库根 `packages/contracts/src/relay.ts` | `cloud/` 保持用户身份与主机凭据分离，重新校验账号并针对原绑定撤销 |
| `src/http/Api.ts` 的 `listDevicesV2`、`src/agentActivity/Devices.ts` 的 `listForUser` 和 `unregister`、仓库根 `packages/contracts/src/relay.ts` | `cloud/devices.rs` 和 `cloud/session.rs` 复用账号隔离、公开字段筛选和按账号与设备 ID 撤销的规则，作用域为中继浏览器登录 |
| `src/agentActivity/agentActivityAggregate.ts`、`agentActivityPayloads.ts`、`AgentActivityRows.ts` | `activity.rs` 按原阶段和过期窗口投影计数，按隧道隔离，省略线程和项目元数据 |
| `stories/AuthAndLinking.story.ts`、`stories/TunnelsAndConnect.story.ts` | `tests/cases/` 通过真实网络边界和临时身份服务验证状态变化 |

QueryOne 登录字段取自相邻仓库 `query1api/backend/internal/handler/auth_handler.go`，隧道帧遵循本仓库 `server/src/remote/tunnel/transport.rs`。T3 的普通会话流量直达托管端点，QueryOne 的 HTTP 和 WebSocket 均经过自托管中继。此服务不实现 T3 的 Clerk、DPoP、Cloudflare 资源分配、付费套餐、移动推送、Live Activities 或 Webhook 收件箱。
