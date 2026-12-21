<!-- Provenance for the Rust reimplementation and its compatibility fixtures. -->
# Semble upstream

- Repository: https://github.com/MinishLab/semble
- Baseline commit: `921849164e2632dd4f0e1c1370f82cfe15ed6d6c`
- License: MIT
- Model: `minishlab/potion-code-16M-v2`

The Rust implementation preserves the externally useful indexing and search behavior while remaining independent of Python at runtime.

## T3 Code

[Source at 7f1fc05d](https://github.com/pingdotgg/t3code/tree/7f1fc05dc29574b5744a43c1b31a6b5293599c36) · [MIT notice](licenses/t3code-MIT.txt)

The checkout used for the port is `../t3code`. QueryOne runs the host and self-hosted relay in Rust. The existing desktop shell uses React. The host, mobile web page and relay serve the same embedded browser modules from `crates/remote-client`. The T3 checkout and a TypeScript runtime are unnecessary at runtime.

### Reproducing the directly imported modules

With the desktop dependencies installed, run `node crates/remote-client/scripts/import-t3.mjs ../t3code`. Append `--check` to compare without writing. The script checks the revision above and bundles selected exports from the checkout. It rejects external runtime imports. Review the generated diff with the matching upstream license when advancing the revision.

| QueryOne module in `crates/remote-client/web` | Original entry points in T3 Code |
|---|---|
| `palette-search.js` | `packages/shared/src/paletteSearch.ts` |
| `composer-trigger.js` | `packages/shared/src/composerTrigger.ts`, including its file-link and Markdown helpers |
| `image-codec.js` | `packages/client-runtime/src/imageAttachmentSize.ts`, `packages/shared/src/imageDimensions.ts`, `apps/web/src/lib/imageCanvas.ts` |
| `model-search.js` | `packages/client-runtime/src/modelSearch.ts` and `packages/shared/src/searchRanking.ts` |
| `threadSearch.js` | `packages/shared/src/{threadSearch,threadFindBlockTags}.ts` |
| `markdown-fence.js` | `apps/web/src/components/chat/MarkdownCodeBlock.logic.ts` |
| `draft-hero.js`, `mobile-composer.css` | `apps/web/src/components/chat/draftHeroTransition.ts` and `apps/web/src/index.css`. The browser writes synchronously to the DOM, so the importer replaces React's `flushSync(update)` with `update()` |

### Adapted browser behavior

Paths in the middle column are relative to `apps/web/src` unless they start with `packages/` or `apps/`. The browser keeps presentation, keyboard state and unsent text. The Rust host decides which projects, models, permissions and queued turns are valid.

| QueryOne code | T3 source | Port boundary |
|---|---|---|
| `web/model.js`, `conversations.js`, `sidebar.js` | `components/Sidebar.logic.ts`, `components/Sidebar.tsx`, `components/ui/sidebar.tsx` | Project grouping, thread traversal and drag-to-collapse |
| `web/workspace.js`, `navigation.js`, `palette.js`, `transition.js` | `navigationHistory.ts`, `components/NoProjectsHero.tsx`, `components/CommandPalette.logic.ts`, `components/chat/{DraftHeroHeadline,DraftHeroProjectHeading}.tsx`, `components/chat/draftHeroTransition.ts`, `packages/shared/src/keybindings.ts` | The Agent frame owns its history independently of the desktop Back button |
| `web/app.js`, `navigation.js` | `hooks/useHandleNewThread.ts`, `components/desktop/SnapShotCoordinator.tsx`, `routes/_chat.index.tsx`, `components/chat/useComposerSend.ts` | Desktop reload restores a validated thread or draft after project registration. On mobile, the first send waits for the new layout snapshot |
| `web/link.js` | `packages/client-runtime/src/connection/{supervisor,wakeups}.ts` | Quick first retry, backoff until stable and immediate probes on resume. Revoked sessions never retry |
| `web/inspector.js`, `workspace.css` | `rightPanelLayout.ts`, `panelAnimations.ts`, `components/chat/ChatRightPanel.tsx`, `components/preview/RightPanelResizeHandle.tsx`, `hooks/useResizableWidth.ts` | Resizable Git panel with a narrow-screen sheet |
| `web/dock.js`, `drafts.js`, `sticky-model.js`, `tune.js`, `suggestions.js` | `composer-logic.ts`, `composerDraftStore.ts` (`mergeComposerDraftStates`, `setStickyModelSelection`, `applyStickyState`), `components/chat/{ProviderModelPicker,ModelPickerContent,ChatComposer}.tsx`, `packages/client-runtime/src/modelSearch.ts` | IME-safe send, local drafts, file mentions and validation of explicit desktop choices against the live menu |
| `web/images.js`, `queued.js` | `lib/imageCompression.ts`, `components/chat/{ComposerImageThumbnail,QueuedRunsControl}.tsx`, `components/chat/queuedMessageEdit.ts`, `packages/client-runtime/src/{queuedRunEdit,state/threadWorkflows}.ts` | Browser compression, previews, queue edits, reordering and focus |
| `web/chat.js`, `timeline.js`, `timelineCopy.js`, `messageContent.js` | `components/chat/{MessagesTimeline.logic,MarkdownCodeBlock.logic}.ts`, `components/chat/{MarkdownCodeBlock,MessageCopyButton,CommandOutputPanel,DiffStatLabel,AgentElapsed}.tsx`, `lib/tickTextContent.ts`, `packages/client-runtime/src/work-log/{commandLabel,presentation}.ts` | Stable timeline rows, grouped tool work, raw Markdown copy, elapsed time and changed-line totals |
| `web/threadFind.js`, `threadFindRanges.js`, `threadSearch.js` | `components/chat/{ThreadFindBar,ThreadFindProvider}.tsx`, `components/chat/{threadFind,threadFindHighlights}.ts`, `packages/shared/src/{threadSearch,threadFindBlockTags}.ts` | Search visible message text with source offsets and preserved selection |
| `web/manifest.webmanifest`, `notifications.js`, `activity-worker.js` | `apps/web/public/manifest.webmanifest`, `apps/mobile/src/features/agent-awareness/{registrationPayload,notificationNavigation}.ts` | One launch path per machine. Opt-in alerts while the browser is connected, with opaque per-tab targets |
| `cloud/` and `apps/desktop/src/features/remote/` | `components/cloud/{HostRequests,CloudEnvironmentConnectList}.tsx`, `components/cloud/cloudEnvironmentConnectionPresentation.ts`, `components/settings/{ConnectionsSettings.logic.ts,ConnectionsSettings.tsx}`, `packages/client-runtime/src/relay/managedRelayState.ts`, `apps/mobile/src/widgets/AgentActivity.tsx` | QueryOne sign-in, signed host requests, connection status, account machines, browser sessions and activity |

### Rust business logic

The first column below is relative to `server/src/remote`. The second is relative to `apps/server/src` unless a repository root directory is specified.

| QueryOne module | T3 source | QueryOne integration |
|---|---|---|
| `access.rs`, `access/`, `web.rs` | `auth/PairingGrantStore.ts`, `packages/contracts/src/auth.ts`, `socketHeartbeat.ts` | One-shot pairing, desktop confirmation, revocable per-device connections and heartbeats |
| `tunnel.rs`, `tunnel/{origin,http,transport,reachability,retry}.rs` | `cloud/{CloudLink,ConnectReachability,ManagedEndpointRuntime,managedTunnelStartup,relayResponse,publicConfig}.ts`, `packages/shared/src/relayUrl.ts`, `packages/client-runtime/src/{relay/discovery,connection/supervisor}.ts` | Outbound WebSocket supervision, identity probes, account discovery and retry lifecycle |
| `tunnel/enrollment.rs`, `tunnel/enrollment/` | `cloud/HostEnrollment.ts`, `infra/relay/src/environments/HostRequests.ts`, `packages/shared/src/{hostRequest,relayJwt}.ts` | Host signing, matching code, expiry, cancellation, atomic one-time redemption |
| `activity.rs`, `tunnel/activity.rs`, `web/alerts.rs` | `relay/AgentAwarenessRelay.ts`, `infra/relay/src/agentActivity/{agentActivityPayloads,agentActivityAggregate,agentActivityAlerts}.ts` | The account directory gets counts. An authenticated machine socket receives its own thread transitions |
| `project_files.rs`, `project_files/` | `workspace/{WorkspaceEntries,WorkspaceSearchIndex,WorkspaceFileSystem}.ts`, `packages/shared/src/{searchRanking,filePreview,legacyTextEncoding}.ts` | Project-rooted path search and size-limited previews |
| `web/queue.rs`, `checkpoint.rs` | `orchestration-v2/QueuedRunOrder.ts` and the client workflows above | One ordered queue per conversation, approvals, stop/resume and separate per-turn Git snapshots |
| `agents/`, `images.rs`, `models.rs`, `transcript.rs` | `orchestration-v2/Adapters/{CodexAdapter,ClaudeAdapter}.ts`, `provider/acp/{AntigravityAcpSupport,AntigravityConfig,AntigravityProtocol}.ts`, `packages/provider-acp/src/server/adapter.ts` | Codex JSON-RPC, Claude Code CLI and Antigravity ACP. Cursor uses QueryOne’s existing host protocol. Model hashes and plugin IDs stay local to QueryOne |
| `agents/claude/models.rs`, `agents/codex.rs`, `agents/antigravity.rs`, `models.rs` | `provider/{ClaudeProvider,ClaudeCodeModelRoutes,ClaudeModelCatalog,CodexProvider,Drivers/AntigravityDriver}.ts` | Prompt-free Claude initialization, paginated Codex capabilities, cached and live native Antigravity choices |

### Mobile app & relay activity push (at `d9fd728b`)

| QueryOne module | T3 source (`d9fd728b`) | QueryOne integration |
|---|---|---|
| `apps/remote-relay/src/agent_activity/{aggregate,alerts,fcm,apns,stream,mod}.rs` | `infra/relay/src/agentActivity/{agentActivityAggregate,agentActivityAlerts,fcmPayloads,FcmClient,FcmDeliveries,ApnsClient,ApnsDeliveries,LiveActivities,AgentActivityPublisher}.ts` | Direct Rust FCM HTTP v1 (RS256) and APNs HTTP/2 (ES256) push delivery, 5-row priority aggregate, transition alerts, plus SSE fan-out for no-GMS Android |
| `apps/remote-relay/src/mobile/{mod,registrations}.rs` | `infra/relay/src/agentActivity/MobileRegistrations.ts` | Cookie-free Bearer auth boundary (`/api/mobile/*`, `/mobile/m/{id}/*`) backed by SQLite persistent sessions |
| `apps/mobile/android/app/src/main/java/com/queryone/remote/{AgentActivityPresentation,AgentNotifications}.kt` | `apps/mobile/modules/t3-agent-notifications/android/src/main/java/expo/modules/t3agentnotifications/{AgentActivityPresentation,AgentNotifications}.kt` | Native Android 16 Live Updates (Promoted Ongoing Notification), alert deduplication, foreground suppression, and `queryone://m/` deep links |

[Relay sources, endpoints and integration tests](apps/remote-relay/README.md) document the additional translations from `infra/relay`. [Workspace usage and verification](crates/remote-client/README.md) describe the supported clients and their runtime boundaries. The self-hosted service uses QueryOne identity and SQLite; Clerk, DPoP, T3 Chat billing, PR/Issues/Terminal/Voice, and Cloudflare-managed resources remain excluded.
