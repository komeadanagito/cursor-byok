# QueryOne Agent 与 T3 Code 云端移植交接

**接手现有工作区，第一步复现模型选择弹层透字。** 桌面入口、共享 Web 工作区、Rust 主机和自托管中继都已有实现。主机与中继的双进程恢复测试已通过。当前仍有前端回归、偶发测试失败和未覆盖的云端能力。本文记录 2026-12-20 上海时间的本地开发状态。

## 给下一位 agent 的启动指令

> 先读 `AGENTS.md`、本文件和 `UPSTREAM.md` 的 T3 Code 部分。保留工作区的未提交内容，先跑下方的弹层回归。使用 subagent 分开处理前端、Rust 主机与中继、独立验证。用户要求以已拉取的 `../t3code` 源码为依据，直接提取可复用实现，业务逻辑转 Rust，前端沿用 QueryOne 风格。只做 Cursor、Claude Code（CC）、Codex、Antigravity（agy）。优先把 Web 端的工作流、模型选择、夜间模式、工具尺寸和动画在 Chromium、WebKit 验证好。每次改行为先写失败测试，保留对照的上游路径和实测结果。不要凭印象重写或引入其他工具。

### 先确认拿到的是哪份代码

- 仓库为 `/Users/quan/myfile/code_project/cursor-byok`，分支 `main`，基线 `5c1a4c1d816ceb28a13c03b73744bf39e6d129ce`。交接文档写入前有 **41 个修改、24 个删除、184 个未跟踪文件**，暂存区为空。新文件包括完整中继、共享前端、测试、许可和 Tauri 权限。只检出 HEAD 或只复制 `git diff` 都会丢代码。换机器时一起转移这些未跟踪源码。
- 上游位于 `../t3code`，核对过的提交为 `7f1fc05dc29574b5744a43c1b31a6b5293599c36`。保留 [MIT 声明](../licenses/t3code-MIT.txt)。[移植对照表](../UPSTREAM.md#t3-code) 逐项标出原文件和本仓库落点。
- 用户正在使用的已安装版与仓库构建分开。联调使用临时 HOME、临时数据库和回环端口。避免退出或覆盖 `/Applications/QueryOne-Byok.app`，也不要拿真实密钥、账号、配对码或会话内容做测试。

```sh
git status --short --untracked-files=all
git rev-parse HEAD
git -C ../t3code rev-parse HEAD
git -C ../t3code status --short
node crates/remote-client/scripts/import-t3.mjs ../t3code --check
```

导入检查依赖 `apps/desktop/node_modules`，缺依赖时先按锁文件运行 `npm --prefix apps/desktop ci`。导入器从固定提交生成 7 个 JS 模块和 1 份 CSS，涵盖搜索、输入触发、图片、Markdown 和首发动画。要调整生成内容，改 [导入脚本](../crates/remote-client/scripts/import-t3.mjs)，再去掉 `--check` 重新生成并审阅差异。手改生成文件会在下次导入时丢失。

## 接手顺序

### 1. 前端先处理玻璃弹层透字

[已写好的回归](../apps/desktop/test/remote-layout.test.mjs#L170) 在 Chromium 和 WebKit 都测到浅色背景的 alpha 为 `219/255`，要求至少 `245/255`。它读取计算后的背景色，浅色断言失败后没有跑到深色。可用本机临时截图 `/tmp/qo-remote-check/picker.png` 对照，截图不在仓库中。

```sh
# 在当前机器可用。换机器时见下方 Playwright 环境说明。
export NODE_PATH=/tmp/byok-agent-verify/node_modules
node --test --test-name-pattern=appearance apps/desktop/test/remote-layout.test.mjs
REMOTE_BROWSER=webkit node --test --test-name-pattern=appearance apps/desktop/test/remote-layout.test.mjs
```

定位 [style.css 的 dialog](../crates/remote-client/web/style.css#L964) 和 `prefers-reduced-transparency` 规则。可先单独给弹层增加接近实色的 `--surface` 底色，再保留边缘高光和模糊。不要全局改变 `--glass`，也不要降低测试阈值。验收时在明暗两色、禁用模糊、减少透明度和减少动态效果下打开模型选择器，确认正文不透出、选中行可见、开合没有跳变。

### 2. 独立复核手机连接和临时目录清理

| 观察 | 下一步 |
|---|---|
| Chromium 全组运行时曾在 [pair 连接等待](../apps/desktop/test/remote/relay.mjs#L74) 超时，错误为 `Timed out waiting for connected host`。签名绑定已完成，仍在等待 `connected && machine_id`。单独重跑通过 | 分别记录桌面 `PUT /remote` 是否成功及后续 `enabled`、`web_tunnel.phase`、`attempt`。核对 [桌面更新逻辑](../apps/desktop/src/features/remote/useRemoteControl.ts) 和 [主机隧道](../server/src/remote/tunnel.rs)。确认失败阶段后再修，不能仅延长超时 |
| 两个浏览器都曾在 `remote-session` 断言完成后清理临时 HOME 时出现 `ENOTEMPTY`。WebKit 单独重跑通过 | [测试环境](../apps/desktop/test/remote/browser.mjs) 给子进程配置了独立 HOME 和精简 PATH。macOS 的 [CLI 查找](../server/src/local_app/cli_tools.rs) 还搜索 Homebrew，本机存在 `/opt/homebrew/bin/agy`。临时目录出现了 `.gemini/antigravity-cli`。核实 ACP 子进程退出与清理顺序，优先隔离测试中的 CLI 发现，根因尚未确认 |

```sh
node --test --test-name-pattern="a paired phone" apps/desktop/test/remote-end-to-end.test.mjs
ENGINE=webkit node --test apps/desktop/test/remote-session.test.mjs
```

### 3. 验证用户关心的完整交互

- 桌面从「手机遥控 → 进入 Agent」进入。手机遥控关闭时也能创建项目或无项目草稿，不能偷偷启动隧道。检查添加目录、项目切换、刷新恢复和首轮发送。慢 CLI 不应遮住其他工具的历史，也不应让记住的会话被空草稿替换。
- 逐个验证四个工具的模型、思考强度、切换后的实际请求、停止、审批和继续。桌面按来源、项目和工具记住用户明确选过的模型。新草稿应重新校验能力，权限模式不随模型继承。
- 检查 `@` 文件预览、`/` 命令、会话内查找、排队编辑与换序、Git 侧栏和 worktree。回滚测试只使用临时 Git 仓库。检查 320、390、768、1024、1440 像素宽度和软键盘弹出后约 350 像素的可见高度，关注审批、停止和输入区能否点到。
- 手机上走完申请绑定、核对匹配码、批准新设备、发送、重启中继后重连、远程解绑。确认撤销后旧设备无法继续派发，界面清除旧会话。浏览器自动化使用临时身份服务和模拟 Codex，真机、生产账号及公网链路仍待验证。

## 代码在哪里

```text
apps/
├── desktop/src/features/remote/    React 桌面入口、登录、主机申请和设备授权
├── desktop/src-tauri/              桌面原生目录选择命令及权限
├── desktop/test/remote/            浏览器测试的临时主机、中继和 CLI 环境
└── remote-relay/                   Rust 自托管中继
    ├── src/cloud/                  账号登录、电脑目录、浏览器会话和解绑
    ├── src/host_requests/          签名匹配、审批和一次性领取
    ├── src/tunnel.rs               转发主机 HTTP 与 WebSocket 流量
    ├── migrations/                 中继独立 SQLite 表和索引
    └── tests/cases/                账号隔离、重放、离线撤销和崩溃恢复
crates/remote-client/
├── src/lib.rs                      编译时内嵌页面和静态资源，设置响应策略
├── cloud/                          中继首页的登录、电脑列表和审批页面
├── web/                            手机与桌面 iframe 共享的工作区
│   ├── app.js                      组装交互和消息分发
│   ├── navigation.js               项目、草稿和上次会话恢复
│   ├── dock.js                     输入区、工具和发送操作
│   ├── tune.js                     模型选择及能力选项
│   ├── transition.js               首次发送的视图过渡
│   ├── style.css                   明暗主题、玻璃弹层与公共控件
│   └── link.js                     手机配对、保活和重连
└── scripts/import-t3.mjs           从固定 T3 源码生成可离线运行的模块
server/src/
├── control/remote.rs               桌面控制接口
├── store/settings.rs               主机绑定回执与已配对设备的持久化
└── remote/                         Rust 主机工作区
    ├── mod.rs                      本机工作区和手机入口的独立生命周期
    ├── access.rs                   设备配对、会话鉴权和撤销
    ├── access/grants.rs            短期配对码和单次审批
    ├── tunnel/                     申请绑定、出站连接、探测和重试
    ├── web.rs                      验证客户端并分派工作区命令
    ├── web/queue.rs                每个会话内串行派发和停止后恢复
    ├── web/publish.rs              汇总会话、增量发布变化的内容
    ├── models.rs                   渠道、模型和参数校验
    ├── sessions.rs                 Cursor 主机协议和审批
    ├── agents/                     Claude Code、Codex 和 agy 三个驱动
    ├── project_files/              限定项目范围的搜索和文件预览
    └── checkpoint.rs               每轮 Git 快照及恢复
```

旧目录 `server/src/remote/client/` 已迁到 `crates/remote-client/web/`。桌面 React 负责外层管理页，Agent 页面由 Rust 内嵌的浏览器模块提供。只构建 Vite 无法更新主机和中继里已编译的页面。修改 `web/` 或 `cloud/` 后重建两个 Rust 二进制，再跑端到端测试。

```text
桌面 Agent iframe ──回环 WebSocket──────────────────────┐
手机 /m/{id}/ ──HTTPS/WSS──中继──主机出站隧道──设备鉴权──┤
                                                      ↓
    文字、附件、模型选择 → 主机校验 → 会话队列 → 四种工具之一
                           ↑                       ↓
                 审批与继续 ← 增量消息、工具输出、每轮 Git 快照
                           ├─ 已授权工作区收到会话更新
                           └─ 账号电脑列表只收到匿名活动计数
```

### 不能破坏的行为

| 工具 | 模型和协议边界 |
|---|---|
| Cursor | 使用 QueryOne 受接管的 Cursor Agent 窗口、已配置模型和插件。现有主机协议仅支持文本 |
| Claude Code | 网关或插件可使用 QueryOne 配置。官方渠道通过支持 `--bare` 的本机 CLI 隔离初始化获取选项，发送时遵守 CLI 能力 |
| Codex | 网关或插件可使用 QueryOne 配置。原生目录读取所有分页。模型显式声明空的思考档位时不得补出默认选项 |
| Antigravity | 优先使用配置的 `agy` 路径。首发使用启用的 ACP 同步目录，连接后用实时会话选项复核。不要硬塞其他渠道的模型 ID |

三种 CLI 的历史独立刷新。T3 `apps/server/src/provider/ProviderRegistry.ts` 的 `refreshOneSource` 对应 `agents/mod.rs` 的 `follow_agent`。主机通过 `discovering` 标记尚未完成首轮发现的工具，前端等目标工具就绪再决定是否恢复。Claude 摘要参考 `apps/server/src/project/AgentSessionScanner.ts` 的 `selectMetadataTranscripts`，按修改时间选最近 40 条有效记录，单文件摘要限前 30 行、8 MiB。限制只作用于列表扫描。

| 事件 | 状态和边界 |
|---|---|
| 暂时断网或中继重启 | 主机在线则队列保留。已有配对可重连，首次同步不补发历史提醒 |
| 停止当前轮次 | 队列暂停，用户明确继续后再派发。每会话最多 32 条。手机入口关闭不结束本机工作区 |
| 退出中继目录账号 | 仅结束浏览器目录登录。工作区授权由主机单独管理 |
| 解绑或换账号 | 旧授权和旧账号待发消息失效，明确撤销后客户端停止重连 |
| 主机进程退出 | 内存队列和暂存附件丢失。已保存的对话从各工具的历史恢复。图片每条最多 4 张，压缩后合计最多 4 MiB |

详细操作见 [Agent 工作区说明](../crates/remote-client/README.md)。中继安装、配置变量、Docker 和原始 T3 接口映射见 [中继说明](../apps/remote-relay/README.md)。

## 云端还差哪些能力

当前实现覆盖 QueryOne 账号登录和 2FA、签名免密码主机申请、电脑目录、设备审批、机器解绑、活动计数、HTTP 与 WebSocket 转发、掉线恢复。它依赖独立的 QueryOne 认证服务。中继能看到转发内容，部署应使用可信的独立 HTTPS 域名，避免记录请求体、配对链接、授权头和文件路径。本次没有部署公网服务。

| 尚未覆盖的上游功能 | 下一步从 `../t3code` 核对的位置 |
|---|---|
| Clerk、DPoP、托管端点和 Cloudflare 资源分配 | `infra/relay/src/auth/`、`infra/relay/src/environments/`、`apps/server/src/cloud/`。先对照 QueryOne 登录与自托管隧道已有行为，列出仍缺的用户操作 |
| 计费套餐、Webhook 收件箱 | `infra/relay/src/t3chat/`、`infra/relay/src/hooks/`。标出依赖的服务、凭据和数据流，区分 T3 专属设施与 QueryOne 可复用业务 |
| 原生 APNs、FCM、Live Activities 和原生移动端 | `infra/relay/src/agentActivity/`、`apps/mobile/src/features/agent-awareness/`。现有 PWA 仅支持用户主动开启且页面仍连接时的任务提醒，浏览器进程退出后无法保证送达 |

继续移植时把每项上游源码、Rust 落点、测试和剩余差异补进 `UPSTREAM.md`。涉及 UI 时先读 `.agents/skills/` 下的 `frontend`、`queryone-design` 和对应的 `i18n`、`floating-ui`、`model-selection`。改存储或历史时遵循 `database-schema`、`cursor-prefix-stability`。浏览器有独立文案表，桌面文案使用 `t()`，两端都需要验收简中、英文、巴西葡语。

## 交接时的实测结果

下表记录本机 macOS 上的测试，Node `22.21.1`、Cargo `1.99.1`、Playwright `1.66.1`。临时日志在 `/tmp/qo-remote-check/`，换机器请用下方命令重跑。

| 检查 | 实测结果 | 临时日志 |
|---|---|---|
| 上游导入 `--check`、`git diff --check`、`cargo fmt --all -- --check` | 通过 | 可直接重跑 |
| `cargo test --workspace --all-targets` | 950 通过，0 失败，2 忽略。包含主机库 645 项 | `handoff-workspace` |
| 双进程崩溃恢复及账号隔离 | 上一行忽略的 `real_host` 已单独跑过，1 通过。另一项是 Semble 计时基准 | `handoff-pair` |
| `npm --prefix apps/desktop run check` | 通过，保留现有构建体积和动态导入警告 | `handoff-desktop` |
| Chromium 加 Node 远程相关测试第二轮 | 228 通过，2 失败，0 跳过。失败为弹层背景和临时目录清理。首轮另有配对超时，单独重跑及第二轮通过 | `handoff-chrome-final`、`handoff-chrome`、`handoff-e2e-recheck` |
| WebKit 端到端第二轮 | 12 通过，1 次清理失败，1 项通知权限模拟按设计跳过。另跑外观组 1 通过，1 项弹层背景失败 | `handoff-webkit-final`、`handoff-session-recheck`、`handoff-glass-wk` |
| 严格 Clippy | 未通过，见下方既有告警 | `handoff-clippy`、`clippy-allowed-2` |
| 较早的桌面调试构建 | `--debug --no-bundle` 曾成功生成 `target/debug/cursor-byok-desktop`，早于最新历史发现改动，交付前需重建 | `tauri-debug-1` |

严格 Clippy 在 `server/src/provider/acp/binary.rs:100` 报未使用导入，`server/src/local_app/cli_tools.rs:548` 与 `server/src/local_app/zed.rs:334` 报未使用函数。早先临时放宽这两类告警后，另见 `apps/desktop/src-tauri/src/update/mod.rs:164` 的 `manual_inspect`。这些告警与本次远程功能无关，按仓库约定单列。额外跑全部桌面 Node 测试时，`cursor-providers.test.mjs`、`overview-metrics.test.mjs` 还引用了仓库中缺失的旧模块。

早先用已安装的 Codex 和 Claude Code CLI 各跑两轮，模型响应来自本地模拟服务，确认图片到达上游请求，见 `images-cli3`。真实数据库副本的配对测试见 `backup-result`。副本始终为 597,385,216 字节，设置行数从 11 到 12，解绑重启后为 10。绑定回执从 0 到 1 再到 0，设备列表记录从 1 到 0。后续改存储仍需在新副本上重新测量。

## 从仓库根目录复跑

用独立终端或子 shell 隔离 Rust 测试的 HOME，同时保留原有工具链路径。以下命令按组执行，严格 Clippy 失败时仍需独立运行其余检查。

```sh
npm --prefix apps/desktop run check
(
  export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  export HOME="$(mktemp -d)" TMPDIR="$(realpath "${TMPDIR:-/tmp}")"
  export CODEX_HOME="$HOME/.codex" CLAUDE_CONFIG_DIR="$HOME/.claude"
  export NO_PROXY=localhost,127.0.0.1 no_proxy=localhost,127.0.0.1 RUST_TEST_THREADS=6
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace --all-targets
  cargo build -p cursor-server --bin cursor-server -p queryone-remote-relay --bin queryone-remote-relay
  cargo test -p queryone-remote-relay --test relay real_host -- --ignored
)
```

浏览器测试用常规 HOME 查找浏览器缓存，测试脚本会为子进程创建临时 HOME。若本机的临时 Playwright 已清除，可在独立目录安装，避免修改项目依赖。

```sh
if [ ! -d /tmp/byok-agent-verify/node_modules/playwright ]; then
  pw_dir="$(mktemp -d)"
  npm install --prefix "$pw_dir" playwright@1.66.1
  "$pw_dir/node_modules/.bin/playwright" install chromium webkit
  export NODE_PATH="$pw_dir/node_modules"
else
  export NODE_PATH=/tmp/byok-agent-verify/node_modules
fi
node --test --test-concurrency=3 apps/desktop/test/remote*.test.mjs apps/desktop/test/virtual-row.test.mjs
ENGINE=webkit node --test --test-concurrency=2 apps/desktop/test/remote-session.test.mjs apps/desktop/test/remote-end-to-end.test.mjs apps/desktop/test/remote-*-browser.test.mjs
REMOTE_BROWSER=webkit node --test --test-name-pattern=appearance apps/desktop/test/remote-layout.test.mjs
```

测试显示 `requires Playwright` 或 `build cursor-server and the desktop console` 时属于跳过。检查 `apps/desktop/dist/index.html`、`target/debug/cursor-server` 和 `target/debug/queryone-remote-relay` 都已生成。浏览器测试结束后再运行 `npm --prefix apps/desktop run tauri:build -- --debug --no-bundle`，构建过程中 Vite 会重写 `dist`。
