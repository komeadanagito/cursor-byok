# QueryOne Agent 工作区

在桌面打开「手机遥控 → 进入 Agent」即可使用本机工作区。首次进入时可以添加项目，或选择「无项目开始」。使用本机不需要打开手机遥控，也不会自动连接已保存的中继。

## 选择工具

| 工具 | 可用条件 | 模型来源 |
|---|---|---|
| Cursor | 在受接管的 Cursor 或 Grok Build 中打开对应项目，并连接其 Agent 窗口 | QueryOne 已配置的模型和插件，按模型 ID 校验上下文和思考强度 |
| Claude Code | 本机可执行 `claude` | 当前渠道及 Claude 模型槽位。官方渠道通过本机 CLI 的隔离初始化读取选项，需要支持 `--bare`。实际可用范围由账号决定 |
| Codex | 本机可执行 `codex` | 当前渠道或 Codex 返回的完整分页目录。若模型声明支持的思考档位，按其目录展示 |
| Antigravity | 本机 `agy` 支持 ACP，优先使用 QueryOne 的自定义路径 | 首次发送前可使用已同步并启用的原生模型及档位。连接后以当前会话返回的选项为准 |

Claude Code 和 Codex 的网关及插件模式可以使用 QueryOne 模型目录。直连模式只能向当前渠道发送其支持的名称。桌面在同一浏览器来源内，按项目和工具保存明确选择的模型、上下文和思考强度。新草稿恢复前会重新确认模型仍可用。权限模式不会自动带到下一个草稿。

桌面刷新后优先恢复可访问的会话。会话已消失时，回到对应项目和可用工具的草稿。手机刷新后停留在会话列表。界面支持简体中文、英语和巴西葡萄牙语。

在对话中可排队、编辑、移除和调整待发消息顺序。停止当前轮次会暂停队列，点击继续后依次发送。Claude Code、Codex 和 Antigravity 支持粘贴或选择图片，可单独发送图片，每条最多 4 张，压缩后合计最多 4 MiB。实际图像理解能力取决于模型。Cursor 的本机通道只支持文本。

## 操作

| 操作 | 桌面键盘 | 手机入口 |
|---|---|---|
| 搜索项目、会话和命令 | ⌘/Ctrl + K | 项目搜索 |
| 查找项目文件 | ⌘/Ctrl + P | 输入区「＋」或输入 `@` 引用文件 |
| 查找当前会话 | ⌘/Ctrl + F，Enter 往后，Shift + Enter 往前 | 对话标题或输入区「＋」 |
| 切换会话 | Ctrl + Tab，反向加 Shift | 会话列表 |
| 新建草稿 | ⌘/Ctrl + N | 新建按钮 |
| 开关 Git 面板 | ⌘/Ctrl + Alt + B | 对话顶部的变更按钮 |
| 放大 Git 面板 | ⌘/Ctrl + Alt + E | 窄屏使用弹出面板 |

输入 `/` 可查看当前可用命令。会话内查找覆盖已加载的消息、待办和可见工具步骤。查找折叠命令的输出前，先展开对应步骤。文件选择器按电脑上当前项目的边界和忽略规则过滤文件。回滚会修改工作区，请在执行前核对所选轮次及差异。

## 从手机连接

1. 部署或选择可信的 [QueryOne 中继](../../apps/remote-relay/README.md)，在桌面「手机遥控」中指定它的 HTTPS 地址。自行部署时，账号服务和中继服务各有独立地址。
2. 在电脑上用密码和必要的二次验证登录，或申请「免密码绑定」，登录中继首页核对电脑显示的匹配码并批准。
3. 开启手机遥控。在手机扫描电脑生成的一次性二维码，或在中继首页选择对应电脑，申请连接并在电脑端核对、批准。
4. 可将对应电脑的页面添加到主屏幕。每台电脑的安装入口都是它自己的 `/m/{id}/`，不会带上二维码秘密。在支持通知和 Service Worker 的浏览器里，进入「设置 → 任务提醒」开启后台提醒。选择「仅在需要处理时提醒」可静默成功消息。

通知只在对应网页仍保持连接时触发。首次连接和重连静默同步，浏览器暂停页面或系统关闭进程后无法保证送达。锁屏通知省略项目、会话名称和消息内容。中继能接触转发中的内容，需使用可信的独立域名并避免记录敏感请求。

| 事件 | 授权及消息 |
|---|---|
| 临时断线或中继重启 | 手机按已有授权重连。主机仍在运行时保留队列。浏览器刷新后可回到原会话继续编辑文字 |
| 关闭手机遥控 | 断开手机连接，停止派发手机待发消息，保留配对和本机工作区。已派发的任务继续执行 |
| 移除一台手机 | 撤销该设备会话和它授予的长期审批。该设备遗留的消息需要有效设备明确恢复才可派发 |
| 退出中继网页账号 | 结束浏览器目录登录。需要撤销工作区访问时，在电脑端移除配对 |
| 主机注销、解绑或换账号 | 原手机授权和旧账号的待发消息失效。收到明确撤销时浏览器清除该电脑的文本草稿、提醒偏好和打开的内容 |
| 主机进程退出 | 内存队列和暂存附件随进程结束，后续由各 Agent 自有历史恢复已保存的对话 |

## 代码路径

```text
apps/
├── desktop/src/features/remote/      桌面入口、账号、电脑和授权管理
└── remote-relay/                     Rust 中继，维护账号绑定和在线连接
crates/remote-client/
├── src/lib.rs                        提供内嵌资源及页面安全策略
├── cloud/                            登录、主机申请、电脑目录和浏览器会话管理
├── web/                              手机和桌面共享的对话工作区
└── scripts/import-t3.mjs              从固定版本生成浏览器工具函数
server/src/remote/
├── mod.rs                            本机工作区和手机入口的独立生命周期
├── desktop.rs                        回环地址上的桌面入口
├── access/                           配对凭据、审批和设备撤销
├── tunnel/                           注册、探测、断线重连和中继传输
├── web.rs                            验证客户端并分派工作区命令
├── web/queue.rs                      按会话串行发送和明确恢复
├── web/publish.rs                    合并概览、发送变化的消息和队列
├── web/alerts.rs                     识别每个已授权连接的新提醒
├── agents/                           三种 CLI 的进程与协议
├── sessions.rs                       Cursor 主机的会话和审批
├── models.rs                         当前模型目录和有效选项
├── project_files/                    项目文件检索与预览
└── checkpoint.rs                     每轮开始和结束的 Git 快照
```

```text
桌面 Agent ── 本机 WebSocket ─────────────────────────┐
手机网页 ── HTTPS/WSS ── 中继 ── 主机出站隧道 ── 设备授权 ─┤
                                                    ↓
              主机工作区 ── 会话队列 ── 模型和授权校验 ── Cursor / Claude Code / Codex / agy
                   ↑                                             │
                   └── 对话事件、审批、工具输出、Git 快照 ───────────┘
                   ├── 已授权页面收到会话列表和增量消息
                   └── 中继目录只显示匿名活动计数
```

## 本地验证

从仓库根目录执行。浏览器测试需要本机 Playwright 和对应的浏览器。若将 Playwright 单独安装在其他目录，可用 `NODE_PATH` 指向它的 `node_modules`。

```sh
npm --prefix apps/desktop run check
cargo build -p cursor-server --bin cursor-server -p queryone-remote-relay --bin queryone-remote-relay
cargo test -p cursor-server --lib remote::
cargo test -p queryone-remote-client -p queryone-remote-relay
cargo test -p queryone-remote-relay --test relay real_host -- --ignored
node --test apps/desktop/test/remote*.test.mjs apps/desktop/test/virtual-row.test.mjs
ENGINE=webkit node --test apps/desktop/test/remote-session.test.mjs apps/desktop/test/remote-end-to-end.test.mjs apps/desktop/test/remote-*-browser.test.mjs
REMOTE_BROWSER=webkit node --test --test-name-pattern=appearance apps/desktop/test/remote-layout.test.mjs
```

浏览器端到端测试在临时目录中启动真实 Rust 主机和中继，使用本地测试登录服务、模拟的 Codex 进程和独立浏览器配置。Chromium 的通知测试模拟操作系统的授权决定。测试缺少依赖或二进制时会注明跳过原因。原始文件及移植对应关系见 [UPSTREAM.md](../../UPSTREAM.md)。
