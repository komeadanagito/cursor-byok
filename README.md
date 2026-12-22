## QueryOne api 中转站

<table>
  <tr>
    <td align="center" width="240">
      <a href="https://queryone.casa" target="_blank">
        <img src="https://raw.githubusercontent.com/komeadanagito/komeadanagito/main/assets/queryone-logo.svg" alt="QueryOne api" width="200" />
      </a>
    </td>
    <td>
      欢迎体验 <a href="https://queryone.casa" target="_blank"><b>QueryOne api</b></a>！主打<b>极致低价</b>的一站式 AI 平台：提供兼容 Anthropic / OpenAI / Gemini 官方协议的高性价比 <b>API 中转站</b>（非常适合长文翻译、Claude Code、Codex 及各类客户端），同时支持 Claude、ChatGPT、Gemini、Grok 等官方账号<b>直充代充</b>，并内置<b>无限画布</b>与多模态生图/视频创作体验。访问 <a href="https://queryone.casa" target="_blank">queryone.casa</a> 立即开始。
    </td>
  </tr>
</table>

<div align="center">

# QueryOne BYOK (cursor-byok)

基于原项目 [leookun/cursor-byok](https://github.com/leookun/cursor-byok) 继续开发与长期维护的增强版本，在保留本地模型网关能力的基础上，扩展支持更多 AI 编程工具、模型协议与可视化管理功能。

[下载最新版本](https://github.com/komeadanagito/cursor-byok/releases/latest) · [提交反馈](https://github.com/komeadanagito/cursor-byok/issues)

[![Release](https://img.shields.io/github/v/release/komeadanagito/cursor-byok?style=flat-square)](https://github.com/komeadanagito/cursor-byok/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/komeadanagito/cursor-byok/total?style=flat-square)](https://github.com/komeadanagito/cursor-byok/releases)
[![License](https://img.shields.io/github/license/komeadanagito/cursor-byok?style=flat-square)](./LICENSE)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey?style=flat-square)](https://github.com/komeadanagito/cursor-byok/releases/latest)

</div>

![QueryOne BYOK 数据概览](./images/dashboard-overview.jpg)

## 项目简介

QueryOne BYOK 是一个开源的本地 AI 模型网关与多工具统一管理桌面端应用。它在本地运行服务，将你的各类 AI 编程工具与自主配置的模型 API 连接起来，同时完整保留工具调用（Tool Calling）、Skills、MCP 与多轮对话能力。

本项目基于原作者开源的 [leookun/cursor-byok](https://github.com/leookun/cursor-byok) 持续迭代维护，进一步扩展了多工具接管、配额与凭证管理、远程控制、语义检索与更完善的可观测性体验。

> [!IMPORTANT]
> 本项目免费且开源，但你所连接的第三方模型 API 可能会按用量计费。本项目为独立开源项目，与相关 IDE 或模型厂商无官方隶属或背书关系。

## 核心功能

- **多工具统一接管与配置**：支持 **Grok Build**、**Zed / Delta**、**Claude Code**、**Codex**、**Antigravity** 等多种 AI 开发工具与客户端的集中配置、状态检测与一键切换。
- **多协议模型接入**：兼容 OpenAI、Anthropic 及自定义 API 端点，支持独立配置模型 ID、API Key、上下文窗口、最大输出 Token、推理强度（Reasoning Effort）、自定义请求头与额外参数。
- **数据概览与调用追踪**：直观展示缓存命中率、LLM 调用统计、Token 消耗（输入 / 缓存 / 输出）、响应延迟与生成速度，并支持按时间范围筛选与单次调用详情排查。
- **插件与工作区能力**：内置插件管理与凭证体系，支持连接测试、批量管理、导出/导入设备迁移配置，以及本地语义检索（`semble`）等扩展能力。
- **[Agent 工作区和手机遥控](crates/remote-client/README.md)** 支持本机直接进入 Agent，或通过 [自托管中继](apps/remote-relay/README.md) 在手机上查看会话、审批、排队消息和 Git 变更。
- **轻量更新**：Windows 与 macOS 端支持软件内一键检查更新与自动替换，无需繁琐手动配置。

## 快速开始

1. 前往 [GitHub Releases](https://github.com/komeadanagito/cursor-byok/releases/latest) 下载对应平台的最新安装包或便携版。
2. 启动应用后，在左侧选择需要配置的工具或进入 **模型配置**，填写目标 API 端点、API Key 与模型 ID。
3. 使用内置连接测试确认模型通道可用后，开启对应接管或服务。
4. 在对应编辑器或 CLI 工具中选择已配置的模型即可开始使用；首次配置或版本更新后，建议完全重启目标客户端以确保配置生效。

### macOS 首次安装提示“已损坏，无法打开”

因应用未进行 Apple Developer ID 签名与公证，通过浏览器下载并拖入「应用程序」后首次打开可能会触发 Gatekeeper 拦截。请在终端执行一次以下命令清除隔离属性：

```bash
xattr -cr /Applications/QueryOne-Byok.app
```

> 通过应用内 **系统设置 → 软件更新** 升级时已自动执行 `xattr -cr`，不会触发此提示。

## 工作原理

```text
AI 客户端 / 编辑器（Cursor、Zed / Delta、Claude Code、Codex 等）
    │
    │ 请求、工具调用与上下文
    ▼
QueryOne BYOK 本地网关服务
    │
    │ OpenAI / Anthropic 兼容协议转发
    ▼
你配置的模型 API 服务商
```

协议适配、请求转发、工具调用协调与会话状态均在本地完成；API 密钥与配置仅保存在本地设备中，请求直接发往你所配置的模型服务商。

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源。
