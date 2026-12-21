# QueryOne Agent 手机 App 改造方案（对齐 T3 Code 源码 · 仅保留现有功能与 4 个 Agent）

## 结论与选型边界

已拉取 [`pingdotgg/t3code`](https://github.com/pingdotgg/t3code) 到 `/data/projects/t3code`（`HEAD = d9fd728b`）。对照 T3 Code 移动端与中继源码后，采用 **“Capacitor 7 复用 `apps/remote-web` + 1:1 移植 T3 Code 的中继活动聚合 / FCM / APNs / 安卓实况通知 / iOS 灵动岛机制”** 的架构，**先完成底座与安卓，第二阶段补齐 iOS 灵动岛**。

### 明确范围（做 vs 不做）

| 维度 | 保留 / 移植 | 明确裁剪（不引入） |
|---|---|---|
| **支持的 Agent** | 仅 `cursor`、`codex`、`claude` (CC)、`antigravity` (agy) | 不引入 T3 Code 其他 Agent / Provider |
| **工作区能力** | 完整复用 `apps/remote-web` 与 `server/src/remote` 现有全部功能（流式对话、WorkLog、模型/模式/思考强度选择与记忆、消息排队编辑/换序/暂停恢复、图片 96KB 分片上传、`@` 文件检索预览、`/` 命令、会话内查找、Git Diff/Commit/Push/Worktree、Turn Checkpoints 回滚、Agent Handoff、扫码/审批配对） | 不引入 T3 Code 的 PR Review、Issues、内置 Terminal、Voice 听写、Workflows、Usage 计费、Effect 运行时 |
| **账号与中继** | 沿用 QueryOne 账号登录 + 2FA + 自托管 Rust SQLite 中继；**去掉 15 分钟会话硬过期**并持久化会话；新增无 Cookie 的移动端 Bearer 鉴权通道 | 不引入 Clerk、DPoP、Cloudflare Workers/Queues、Postgres |
| **移动端原生能力** | **1:1 对照 T3 Code 移植**：Android 16 Live Updates + Android 8–15 常驻实况条 + 高优去重审批通知（`t3-agent-notifications`）；iOS 灵动岛（`AgentActivity.tsx` 同款布局 + APNs `liveactivity`）；扫码配对、安全存储、Deep Link；额外补一个**安卓无 GMS 轻量保活 SSE 通道** | 不用 React Native 重写整套对话 UI（避免重复维护两套前端） |

---

## 一、T3 Code 上游对照表（本次移植映射）

| QueryOne 落点 | T3 Code 上游源码（`/data/projects/t3code`） | 移植规则与适配说明 |
|---|---|---|
| `apps/remote-relay/src/agent_activity/` | `infra/relay/src/agentActivity/{agentActivityPayloads,agentActivityAggregate,agentActivityAlerts,AgentActivityPublisher,LiveActivities}.ts` | 业务逻辑转 Rust + SQLite；保留 5 行上限、阶段优先级（`approval/input > failed > running/starting > stale/completed`）、2h/24h/15m 过期窗口、未观察完成态提醒抑制、15s 节流与状态跃迁即时穿透、2 分钟新启动宽限期、空闲卡片定时结束 |
| `apps/remote-relay/src/push/fcm.rs` | `infra/relay/src/agentActivity/{FcmClient,FcmDeliveries,FcmAssertionSigner,fcmPayloads}.ts` | Rust + 现有 `ring`（RS256）签发 Google OAuth2 JWT，直连 FCM HTTP v1；保留 `user_hash = sha256(user:device)` 隐藏账号 ID、`fitFcmData` 3800B 裁剪、`collapse_key`、`UNREGISTERED` 自动清理 |
| `apps/remote-relay/src/push/apns.rs` | `infra/relay/src/agentActivity/{ApnsClient,ApnsDeliveries,apnsJwt}.ts` | Rust + 现有 `ring`（ES256）签发 `.p8` JWT，直连 APNs HTTP/2；保留 `liveactivity` 与 `alert` 合并推送防重复响铃、4096B 自动裁字/减行、`stale-date`（工作态 10m / 等待态按行过期）、`dismissal-date`（5m / 无内容 15s）、`410`/`BadDeviceToken`/`Unregistered` 自动失效 |
| `server/src/remote/tunnel/activity.rs` | `apps/server/src/relay/AgentAwarenessRelay.ts` | 沿用现有出站隧道上报，将每条活跃会话投影为结构化活动行（支持标准标题与隐私匿名两种模式）；工作态每 4 分钟心跳保活防 iOS `stale`，等待态绝不刷新时间戳以防安卓/iOS 重复响铃 |
| `apps/mobile/plugins/queryone-native/android/...` | `apps/mobile/modules/t3-agent-notifications/android/src/main/java/expo/modules/t3agentnotifications/{AgentNotifications,AgentActivityPresentation,T3AgentNotificationsModule}.kt` | 直接对齐 Kotlin 原生实现：无 JS 依赖后台接收 FCM Data Message、`setRequestPromotedOngoing` + `setColorized(false)` + `setShortCriticalText` 适配 Android 16 实况药丸、5 行着色卡片、SHA-256 `alert_id` 64 条去重、单调时间戳防乱序、前台同会话抑制、`ACTION_APP_NOTIFICATION_PROMOTION_SETTINGS` 跳转；另挂无 GMS SSE 服务喂入同一 `receive()` |
| `apps/mobile/ios/QueryOneLiveActivity/` | `apps/mobile/src/widgets/AgentActivity.tsx` | 原生 SwiftUI `ActivityKit` 复刻同款灵动岛 6 个槽位：`compactLeading`（品牌图标按最高优阶段着色）、`compactTrailing`（运行态静默图标，审批/输入/失败/完成显示文字）、`minimal`（阶段图标）、`expandedLeading`（图标+计数）、`expandedBottom`（前 3 行）、`banner`（锁屏 5 行 + 居中汇总 + 液态玻璃背景） |
| `apps/remote-web/src/transport/` & `components/mobile/` | `apps/mobile/src/features/agent-awareness/{registrationPayload,notificationNavigation,foregroundNotificationBehavior}.ts` | 前台所在会话上报给原生抑制重复提醒、通知点击 Deep Link 路由、推送偏好与设备注册签名去重 |

---

## 二、目录结构对比（现状 vs 目标）

> 行数说明：已有文件为实测总行数（含空行与内联测试）；新增/改造文件为估算目标 `≈N lines`（不含测试与生成产物）。

### 2.1 现状结构（节选相关模块）

```text
apps/
├── remote-relay/
│   ├── migrations/0001..0004.sql       # 主机绑定、撤销记录、免密码申请表
│   └── src/
│       ├── lib.rs                      # 路由装配与强制同源 boundary (180 lines)
│       ├── browser.rs                  # /m/{id}/* 静态资源与转发，强制 Origin (247 lines)
│       ├── tunnel.rs                   # 反向隧道多路复用与 4403 撤销 (394 lines)
│       ├── wire.rs                     # 隧道帧协议 (57 lines)
│       ├── activity.rs                 # 匿名计数聚合 (99 lines)
│       ├── environments.rs             # SQLite 绑定与在线隧道表 (294 lines)
│       └── cloud/
│           ├── mod.rs                  # 浏览器账号登录/解绑 (228 lines)
│           ├── session.rs              # 内存 HashMap 会话，硬编码 15 分钟 TTL (299 lines)
│           ├── devices.rs              # 浏览器设备列表 (68 lines)
│           └── requests.rs             # 主机绑定审批 (72 lines)
├── remote-web/
│   └── src/
│       ├── App.tsx                     # 单机工作区壳 (108 lines)
│       ├── lib/protocol.ts             # WS 协议类型 (328 lines)
│       ├── transport/link.ts           # 耦合 window.location，未处理 4403 (465 lines)
│       └── transport/store.ts          # 状态、队列、图片、Git (1088 lines)
server/src/remote/
├── activity.rs                         # 会话阶段映射 (87 lines)
├── tunnel/activity.rs                  # 30s 匿名状态上报 (53 lines)
└── web/alerts.rs                       # 会话级新提醒检测 (159 lines)
```

### 2.2 目标结构（新增 / 修改 / 重构显式标注）

```text
apps/
├── remote-relay/
│   ├── migrations/
│   │   └── 0005_sessions_devices_and_activity.sql  # [新增 ≈85 lines] 持久化账号会话 + 移动推送设备 + 灵动岛状态 + 活跃线程行
│   └── src/
│       ├── lib.rs                                  # [修改 ≈240 lines] 分流浏览器同源边界与移动端无 Cookie/Bearer 边界，启动空闲岛清理任务
│       ├── main.rs                                 # [修改 ≈90 lines] 读取可选 FCM / APNs 环境变量配置
│       ├── wire.rs                                 # [修改 ≈85 lines] 扩展 AgentActivity 携带结构化线程行（保持精简上限）
│       ├── tunnel.rs                               # [修改 ≈430 lines] 上报活动变化与下线/解绑事件给 AgentActivityPublisher
│       ├── browser.rs                              # [修改 ≈290 lines] 共享转发逻辑给 /m/{id}/* 与 /mobile/m/{id}/*
│       ├── cloud/
│       │   ├── mod.rs                              # [修改 ≈230 lines] 改为 SQLite 持久化会话
│       │   ├── session.rs                          # [重构 ≈260 lines] 移除 15 分钟硬 TTL，统一管理 browser + mobile 持久化会话
│       │   ├── devices.rs                          # [修改 ≈90 lines] 展示所有浏览器与手机会话，撤销时级联清理推送注册
│       │   └── requests.rs                         # [修改 ≈85 lines] 同时支持 Cookie 与 mobile Bearer 主体
│       ├── mobile/                                 # [新增目录] 移动端无 Cookie Bearer API
│       │   ├── mod.rs                              # [新增 ≈280 lines] /api/mobile/login[/2fa], /session, /logout, /devices/{id}/logout, /environments/{id}/unlink, /host-requests, /events(SSE)
│       │   └── registrations.rs                    # [新增 ≈160 lines] /api/mobile/devices (PUT/DELETE), /live-activity (PUT), /activity-snapshot (GET)
│       └── agent_activity/                         # [新增目录，取代原单文件 activity.rs] 1:1 对照 T3 Code infra/relay/src/agentActivity/
│           ├── mod.rs                              # [新增 ≈220 lines] Publisher：写行、聚合、按用户/设备扇出、注册回放、15m 空闲岛清理
│           ├── aggregate.rs                        # [新增 ≈170 lines] T3 聚合算法（5 行上限、阶段排序、2h/24h/15m 窗口、Counts 兼容目录显示）
│           ├── alerts.rs                           # [新增 ≈150 lines] 跃迁检测（首次回放不响铃、2m 新鲜完成窗、按偏好过滤、多行合并文案）
│           ├── fcm.rs                              # [新增 ≈240 lines] FCM HTTP v1 客户端（ring RS256 OAuth2 缓存 50m、fitFcmData 3800B、user_hash、UNREGISTERED 清理）
│           ├── apns.rs                             # [新增 ≈280 lines] APNs HTTP/2 客户端（ring ES256 .p8 JWT 缓存 50m、4096B 裁行、liveactivity + alert 合并策略）
│           └── stream.rs                           # [新增 ≈120 lines] 内存按账号广播，给安卓无 GMS SSE 推送与 fcmPayloads 完全一致的 data map
├── remote-web/
│   ├── vite.config.ts                              # [修改 ≈45 lines] 增加 VITE_MOBILE=1 构建输出至 dist-mobile（不改 crates/remote-client/app）
│   └── src/
│       ├── App.tsx                                 # [修改 ≈150 lines] 移动端支持「登录/扫码 → 电脑目录 → 工作区」切换与 Deep Link 路由
│       ├── transport/
│       │   ├── runtime.ts                          # [新增 ≈170 lines] 运行环境检测、Keystore/Keychain 存储、推送/实况注册签名去重、前台线程路径同步
│       │   ├── cloud.ts                            # [新增 ≈250 lines] /api/mobile/* 客户端（登录/2FA、电脑列表、主机绑定审批、推送偏好）
│       │   ├── link.ts                             # [修改 ≈520 lines] 解耦 window.location，支持 /mobile/m/{id}/* 与 WS 4403 解绑清理
│       │   └── store.ts                            # [修改 ≈1150 lines] 接入 runtime、多机切换、通知点击直达指定电脑+会话、前台会话抑制同步
│       └── components/
│           ├── mobile/                             # [新增目录]
│           │   ├── RelayConnectScreen.tsx          # [新增 ≈220 lines] 自定义中继 HTTPS 地址、QueryOne 账号/2FA 登录、扫码直连
│           │   ├── MachineDirectory.tsx            # [新增 ≈260 lines] 在线电脑列表、活动状态胶囊、无密码绑定审批、推送/Live Update/无 GMS 保活设置
│           │   └── MobileHeaderMenu.tsx            # [新增 ≈110 lines] 窄屏顶栏溢出菜单（补齐 Checkpoints / Handoff / 会话内查找）
│           └── layout/WorkspaceHeader.tsx          # [修改 ≈240 lines] 窄屏接入 MobileHeaderMenu 与返回电脑目录按钮
├── mobile/                                         # [新增目录] Capacitor 7 双端原生外壳（优先构建安卓）
│   ├── package.json                                # Capacitor 7 + 官方最小依赖
│   ├── capacitor.config.ts                         # appId=com.queryone.remote, androidScheme=https, hostname=app.queryone.local, webDir=../remote-web/dist-mobile
│   ├── scripts/sync.mjs                            # 构建 remote-web mobile target 并同步 Android / iOS
│   ├── plugins/queryone-native/                    # [新增] 自定义原生插件（直接移植 T3 Code 原生实况模块）
│   │   ├── src/index.ts                            # [新增 ≈110 lines] JS 桥接定义与 Web 空实现
│   │   ├── android/src/main/java/com/queryone/remote/
│   │   │   ├── QueryOneNativePlugin.kt             # [新增 ≈230 lines] EncryptedSharedPreferences、ML Kit/ZXing 扫码、深链、openLiveUpdateSettings、保活开关
│   │   │   ├── AgentNotifications.kt               # [新增 ≈440 lines] 对照 T3 AgentNotifications.kt：FCM 接收、SHA-256 64 条去重、单调时间、前台抑制、API 36 Live Update 药丸、Dismiss/Expiry 广播
│   │   │   ├── AgentActivityPresentation.kt        # [新增 ≈190 lines] 对照 T3 AgentActivityPresentation.kt：5 行着色卡片、chip 文案（Approve/Answer/N live/Working/Done/Failed）、动作按钮
│   │   │   └── RelayKeepAliveService.kt            # [新增 ≈160 lines] 可选无 GMS 前台保活服务，订阅 /api/mobile/events SSE 喂入 AgentNotifications.receive()
│   │   └── ios/                                    # [Phase 5]
│   │       ├── QueryOneNativePlugin.swift          # [新增 ≈220 lines] Keychain、APNs token + ActivityKit 启动/监听 activityPushToken 上报、深链
│   │       └── LiveActivityAttributes.swift        # [新增 ≈80 lines] 对应 T3 AgentActivityProps 的 Swift Codable 模型
│   ├── android/                                    # Capacitor Android 工程 + Manifest（Deep Link queryone://、POST_NOTIFICATIONS、FOREGROUND_SERVICE_DATA_SYNC）
│   └── ios/                                        # [Phase 5] Xcode 工程 + QueryOneLiveActivity Widget Extension（对照 T3 AgentActivity.tsx 的 SwiftUI 灵动岛）
crates/remote-client/
└── cloud/                                          # [修改] 移除 cloud.js / session.js / devices.js / language.js 中 15 分钟自动过期逻辑
server/src/remote/
├── activity.rs                                     # [修改 ≈130 lines] 为 4 个 Agent（Cursor/Claude/Codex/agy）生成 T3 同构活动行，支持隐私脱敏模式
└── tunnel/activity.rs                              # [修改 ≈120 lines] 4 分钟工作态心跳（等待态不刷新时间戳）+ 增量/全量同步至中继
```

**模块变更摘要**：
- **替换**：`apps/remote-relay/src/activity.rs`（99 行）升级拆分为 `apps/remote-relay/src/agent_activity/` 模块组。
- **重构**：`apps/remote-relay/src/cloud/session.rs` 移除内存 15 分钟硬 TTL，改为 SQLite `account_sessions` 持久化。
- **新增**：`apps/remote-relay/src/mobile/`、`apps/remote-web/src/components/mobile/`、`apps/mobile/`。
- **零破坏保留**：`apps/desktop` 桌面 iframe 链路、`/m/{id}/` 网页入口、主机 `access.rs` 配对撤销机制。

---

## 三、完整架构与数据流图

### 3.1 认证、多机目录与实时工作区控制路径

```text
┌──────────────────────── 手机 App (Capacitor 7 · 复用 apps/remote-web) ────────────────────────┐
│  Android Origin: https://app.queryone.local   |   iOS Origin: capacitor://localhost            │
│  安全存储 (Android EncryptedSharedPreferences / iOS Keychain):                                 │
│    ├─ relay_url + mobile_account_token (持久化 Bearer，重启中继不掉线，无 15 分钟限制)          │
│    └─ machine_tokens[relay_url::machine_id] (各电脑主机颁发的长期 device_token)                │
└───────────────────────────────┬───────────────────────────────┬────────────────────────────────┘
                                │                               │
    [A] 账号目录 / 绑定审批 / 推送注册                           │ [B] 主机工作区（4 个 Agent）
    Authorization: Bearer <acct>                                │ POST /mobile/m/{id}/api/pair
    (严格禁止 Cookie，免 CSRF)                                   │ WSS  /mobile/m/{id}/ws
                                ▼                               ▼
┌──────────────────────────── apps/remote-relay (私有自托管 Rust) ───────────────────────────────┐
│  boundary 中间件分流:                                                                          │
│   ├─ 浏览器路线 (/, /api/cloud/*, /m/{id}/*)  → 原样保持 strict same-origin + Cookie + CSRF    │
│   └─ 移动端路线 (/api/mobile/*, /mobile/m/{id}/*)                                              │
│         → 校验 same_host + (无 Origin 或 白名单 Capacitor Origin) + 输出对应 CORS 头            │
│         → 忽略任何 Cookie；敏感操作均凭 Bearer Token 或一次性二维码密文鉴权                     │
└───────────────────────────────────────────────┬────────────────────────────────────────────────┘
                                                │ 现有出站反向隧道 WS /tunnel/connect
                                                ▼
┌──────────────────────────── 电脑主机 (server/src/remote) ──────────────────────────────────────┐
│  web.rs: 校验 device_token → 会话串行队列 → Cursor / Claude Code / Codex / Antigravity         │
└────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 3.2 后台提醒 + 安卓实况药丸 + iOS 灵动岛数据流（对齐 T3 Code）

```text
电脑主机 (server/src/remote/tunnel/activity.rs)
  ├─ 监听 Cursor / Claude Code / Codex / Antigravity 会话状态
  ├─ 规则（对齐 T3 AgentAwarenessRelay.ts）：
  │    • 工作态 (starting/running) 每 4 分钟发心跳，防止 iOS 10 分钟 stale
  │    • 等待态 (waiting_for_approval/waiting_for_input) 绝不刷新 updated_at_ms，防止重复响铃
  │    • 隐私模式开启时：threadTitle/projectTitle 自动脱敏为「电脑名 + 状态」，正文永不上传
  └─ 通过现有出站隧道发送: {"type":"agent_activity", "rows":[{thread_id, project_title, thread_title, agent, phase, updated_at_ms}]}
                                                │
                                                ▼
apps/remote-relay :: agent_activity/mod.rs (SQLite: relay_agent_activity_rows)
  ├─ 按账户聚合活跃行 (aggregate.rs): 最多 5 行，排序 approval/input > failed > running > completed
  ├─ 对比上次已下发快照 (alerts.rs):
  │    • 首次注册回放 (previous == null) 不触发响铃
  │    • 仅新进入 waiting_for_approval/input 或 2 分钟内新完成的线程触发 alert
  │
  ├─▶ [Android · 通道 1: FCM HTTP v1 (fcm.rs)]
  │     • data-only HIGH priority, ttl=300s, user_hash=sha256(account:device), fitFcmData<=3800B
  │     • 客户端 AgentMessagingService 原生后台接收（无需启动 JS/WebView！）
  │       └─ AgentNotifications.receive():
  │            ├─ 前台正在看同一 thread → 抑制提醒弹窗
  │            ├─ 否则发高优 `agent-alerts` 通知（SHA-256 alert_id 64 条去重 + 单调时间防乱序）
  │            └─ 刷新 `agent-activity` 实况卡片：
  │                 • Android 16 (API 36): setRequestPromotedOngoing + setColorized(false) + setShortCriticalText("Approve"/"2 live"/...)
  │                 • Android 8–15: 常驻 5 行着色卡片 + Approve/Answer/Dismiss 快捷按钮 + setTimeoutAfter 绝对过期
  │
  ├─▶ [Android · 通道 2: 无 GMS 备选保活 (stream.rs → RelayKeepAliveService.kt)]
  │     • 用户手动开启后，前台服务长连 GET /api/mobile/events (SSE)
  │     • 下发与 FCM 完全同构的 Map<String, String>，直接复用同一个 AgentNotifications.receive()！
  │
  └─▶ [iOS · Phase 5: APNs HTTP/2 (apns.rs → QueryOneLiveActivity)]
        • 有活跃 Live Activity 时：
          └─ 发 apns-push-type: liveactivity (update / end)，需要提醒时直接内联 aps.alert（避免双响！）
          └─ 15s 节流（计数/阶段/需审批变化立即穿透）；stale-date=10m；结束 dismissal-date=5m
          └─ 后台定时任务每 5m 扫一次，结束超过 15m 终态的空闲岛
        • 无活跃 Live Activity 时：
          └─ 退化为标准 apns-push-type: alert 锁屏横幅，点击深链 queryone://m/{machineId}/s/{threadId}
```

---

## 四、数据库表设计（`apps/remote-relay/migrations/0005_sessions_devices_and_activity.sql`）

启用 `PRAGMA foreign_keys = ON`，全表 `STRICT`，不存任何明文会话令牌：

```sql
-- 1. 持久化浏览器与移动端账号会话（去掉 15 分钟硬过期，重启中继不掉线，仅主动退出/踢出删除）
CREATE TABLE account_sessions (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id) = 32),
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    email TEXT NOT NULL CHECK(length(email) > 0),
    token_hash BLOB UNIQUE NOT NULL CHECK(length(token_hash) = 32),
    csrf_token TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('browser', 'mobile')),
    platform TEXT NOT NULL CHECK(platform IN ('web', 'android', 'ios')),
    device_name TEXT NOT NULL CHECK(length(device_name) > 0),
    issued_at_ms INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_account_sessions_account ON account_sessions(account_hash, issued_at_ms DESC);

-- 2. 移动端推送注册（对齐 T3 relay_mobile_devices，级联绑定到 mobile 会话）
CREATE TABLE mobile_push_devices (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES account_sessions(id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    device_id TEXT NOT NULL CHECK(length(device_id) BETWEEN 8 AND 128),
    platform TEXT NOT NULL CHECK(platform IN ('android', 'ios')),
    os_version INTEGER NOT NULL,
    app_version TEXT,
    bundle_id TEXT NOT NULL CHECK(length(bundle_id) > 0),
    aps_environment TEXT CHECK(aps_environment IS NULL OR aps_environment IN ('sandbox', 'production')),
    push_token TEXT,
    push_to_start_token TEXT,
    preferences_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(account_hash, device_id)
) STRICT;

CREATE UNIQUE INDEX idx_mobile_push_token ON mobile_push_devices(push_token) WHERE push_token IS NOT NULL;

-- 3. 实况卡片/灵动岛投递状态（对齐 T3 relay_live_activities，用于去重基准与空闲收起）
CREATE TABLE mobile_live_activities (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES mobile_push_devices(session_id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    activity_push_token TEXT,
    armed_at_ms INTEGER,
    ended_at_ms INTEGER,
    last_aggregate_json TEXT,
    last_delivery_at_ms INTEGER,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX idx_mobile_live_activity_token
    ON mobile_live_activities(activity_push_token) WHERE activity_push_token IS NOT NULL;

-- 4. 活跃 Agent 会话行（对齐 T3 relay_agent_activity_rows，中继重启后仍可对比去重并在超时后自动过期）
CREATE TABLE agent_activity_rows (
    environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    account_hash BLOB NOT NULL CHECK(length(account_hash) = 32),
    thread_id TEXT NOT NULL CHECK(length(thread_id) BETWEEN 1 AND 256),
    project_title TEXT NOT NULL,
    thread_title TEXT NOT NULL,
    agent TEXT NOT NULL CHECK(agent IN ('cursor', 'claude', 'codex', 'antigravity')),
    phase TEXT NOT NULL CHECK(phase IN (
        'starting', 'running', 'waiting_for_approval', 'waiting_for_input',
        'stale', 'completed', 'failed'
    )),
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (environment_id, thread_id)
) STRICT;

CREATE INDEX idx_agent_activity_rows_account ON agent_activity_rows(account_hash, updated_at_ms DESC);
```

---

## 五、分阶段实施与测试计划（Test-First）

遵循 `AGENTS.md`：每个行为变更先写失败测试，再写最小实现；存储变更须在真实数据库副本上实测行数与字节数。

### Phase 1：中继持久化会话 + 移动端无 Cookie 边界（`apps/remote-relay` + `crates/remote-client/cloud`）
- 新增迁移 `0005_sessions_devices_and_activity.sql`。
- 重构 `cloud/session.rs` 落地 `account_sessions`，彻底去掉 15 分钟固定过期限制（浏览器 Cookie 设 1 年 `Max-Age`，重启中继不掉线）；同步清理 `crates/remote-client/cloud/` 过期倒计时代码。
- 在 `lib.rs` 中将 `/api/mobile/*` 与 `/mobile/m/{id}/*` 设为无 Cookie + Capacitor Origin 白名单 CORS 通道，浏览器路径保持原有严格同源策略。
- 实现 `mobile/mod.rs`（登录/2FA、电脑列表、远程踢出/解绑、主机绑定审批、`/api/mobile/events` SSE）与 `mobile/registrations.rs`。
- **先写测试**：中继重启后账号会话仍有效、浏览器仍拦截跨站请求、移动端 Bearer 跨 Origin 可正常读写、踢出设备级联清除推送注册、远程解绑返回 `4403`。

### Phase 2：主机结构化活动上报 + 中继 T3 风格推送引擎（`server/src/remote` + `apps/remote-relay`）
- 升级 `server/src/remote/activity.rs` 与 `tunnel/activity.rs`：只针对 `cursor`/`claude`/`codex`/`antigravity` 生成线程活动行，落实 4 分钟工作态心跳、等待态不刷时间戳、可选匿名锁屏脱敏。
- 按 T3 Code 1:1 转写 Rust 版 `agent_activity/{mod,aggregate,alerts,fcm,apns,stream}.rs`，补齐 15m 空闲岛后台清理任务。
- **先写测试**：5 行优先级排序与过期窗口、首次注册回放不响铃、工作态与等待态跃迁去重、FCM 3800B 裁剪与 `user_hash`、APNs 4096B 裁行与 `410` 自动清理、Mock FCM/APNs 端到端分发、SSE 广播同步。

### Phase 3：`apps/remote-web` 移动端适配与缺陷修复
- 解耦 `transport/link.ts` 对 `window.location` 的依赖，支持 `/mobile/m/{id}/*` 路由、`4403` 解绑即清 token 停重连、`api/file` 携带 `Bearer`。
- 新增 `transport/runtime.ts`、`transport/cloud.ts`、`components/mobile/{RelayConnectScreen,MachineDirectory,MobileHeaderMenu}.tsx`；在 `WorkspaceHeader.tsx` 窄屏补齐 Checkpoints / Handoff / 会话内查找入口与返回电脑目录按钮。
- 接入前台所在会话上报（`setThreadOnScreen`）与通知深链直达（`queryone://m/{machineId}/s/{threadId}`）。
- 补 `vitest` 测试并通过 `npm --prefix apps/remote-web run check` 与 `npm --prefix apps/desktop run check`。

### Phase 4：安卓 App 实现与交付（`apps/mobile` · Capacitor 7 + Kotlin · 优先完成）
- 初始化 `apps/mobile` Capacitor 7 工程与 Android 工程（`com.queryone.remote`，`queryone://` Deep Link）。
- 按 T3 Code `modules/t3-agent-notifications` 移植 `AgentNotifications.kt` + `AgentActivityPresentation.kt`（含 JUnit 单元测试），配合 `QueryOneNativePlugin.kt`（EncryptedSharedPreferences、扫码、深链、API 36 Live Update 设置跳转）与 `RelayKeepAliveService.kt`（无 GMS 可选保活 SSE）。
- 补 GitHub Actions 工作流 `.github/workflows/mobile-android.yml` 自动构建 Debug APK 与运行 Kotlin 单测。

### Phase 5：iOS App 与灵动岛实现（`apps/mobile/ios` · SwiftUI ActivityKit）
- 添加 Capacitor iOS 工程与 `QueryOneLiveActivity` Widget Extension（`NSSupportsLiveActivities = YES`、`NSSupportsLiveActivitiesFrequentUpdates = YES`）。
- 1:1 复刻 T3 Code `AgentActivity.tsx` 的灵动岛 6 槽位布局与锁屏卡片，实现 `QueryOneNativePlugin.swift`（Keychain、APNs token + `activityPushToken` 上报、深链跳转），直接对接 Phase 2 已就绪的 APNs 后端。

---

## 六、验证门禁

```bash
# Phase 1 & 2 (Rust 后端与中继)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo test -p queryone-remote-relay --test relay real_host -- --ignored

# Phase 3 (前端与桌面回归)
npm --prefix apps/remote-web run check
npm --prefix apps/desktop run check

# Phase 4 (安卓 Kotlin 单测与 Debug APK，本地 Android Studio 或 GitHub Actions)
npm --prefix apps/mobile run sync:android
cd apps/mobile/android && ./gradlew testDebugUnitTest assembleDebug
```

---

## 动手前最后确认 2 件事

1. **锁屏/灵动岛展示内容**：T3 Code 默认在实况卡片/灵动岛上展示 **会话标题 + 项目名 + 状态**（点击直达该会话，不含聊天正文）；我们计划设为**默认对齐 T3 Code 展示标题与项目名，同时在 App 设置里提供「隐私模式（锁屏隐藏标题）」开关**，这样是否符合你的预期？
2. **包名与安卓渠道**：默认包名 `com.queryone.remote`（深链 `queryone://`），安卓同时支持 **FCM 推送 + 可选无 GMS 轻量保活开关**，并附带 GitHub Actions 自动构建 APK 工作流；如无修改，点击 Proceed 或回复「开始」我就从 **Phase 1（中继底座）** 直接动手写代码。
