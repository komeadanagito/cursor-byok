# Grok Build DevTools Bridge

本目录包含 Grok BYOK 开源配套 Chrome 扩展（随 GitHub Releases 一起打包发布为 `grok-build-devtools-browser-<version>.zip`）。浏览器调试工具由 BYOK 在会话内注入，Chrome 扩展负责蓝色「Grok Build」标签组和本机连接。

> 如果你需要更通用、更专注的多智能体浏览器扩展和独立 MCP 服务（支持命名标签组、跨任意 MCP 客户端、可视化点击反馈），推荐使用我们的独立开源项目 **[Ago Lite (`ago-browser`)](https://github.com/zkldwxz/ago-browser)**。

```text
manifest.json   Chrome MV3 权限与入口
popup.*         显示连接状态，把当前标签页加入或移出 Grok Build 组
background.js   保持与 BYOK 的连接，以及对组内标签页的调试附加
group.js        蓝色「Grok Build」标签组：组内标签页就是 Grok Build 能操作的
operations.js   实现浏览器调试操作
policy.js       判断哪些地址可以打开，并脱敏网络字段
recording.js    捕获录制中的标签页里的点击和普通输入
smoke.mjs       在隔离 Chrome 配置中运行真实扩展
```

## 本地安装与连接

1. 打开一次 Grok BYOK，它会向浏览器登记自己。
2. 从 Releases 下载并解压 `grok-build-devtools-browser-<version>.zip`（或直接使用本目录），打开 Chrome 的 `chrome://extensions/`，启用开发者模式并选择「加载已解压的扩展程序」。扩展会自动连接，不用配对。
3. 在 Grok Build 里使用 `cursor-devtools`。SSH 工作区的本地浏览器目标可使用已转发到桌面的开发端口。

所有网站默认可用，登录状态就是你 Chrome 里的登录状态。Grok Build 能看到所有打开网页的标题和地址；要用哪个，它会自己放进名为「Grok Build」的蓝色标签组，只有组内的网页能读取和操作。组内标签页可以跨网站跳转。把标签拖出组、在弹窗点「移出 Grok Build 组」，或在 Chrome 的调试提示条上点「取消」，就收回了：它不能自己再拿走，直到你拖回组里。无痕窗口里的网页它看不到。

扩展拒绝工具直接打开 BYOK 管理地址及 `file:`、`chrome:` 等非网页地址；若顶层标签页提交到这类地址，扩展会解除调试附加。这里的 URL 检查不是网页网络隔离：受控页面仍可运行脚本、加载子帧和发起网络请求，管理端必须独立验证鉴权与请求来源。录制跳过常见敏感输入；网络和存储工具不返回 Cookie 值，并对指定敏感字段做脱敏，但这不覆盖页面脚本、截图或控制台里出现的所有敏感数据。组按名称和颜色识别：改名或改色就不再属于 Grok Build，你自己的同名蓝色组也会被识别。

BYOK 的地址和令牌只保留在扩展的内存里，每次连接都通过 Chrome 的原生消息向 BYOK 重新取；`manifest.json` 里的 `key` 固定了扩展 ID，只有它能取。页面、请求和录制也只保留在内存中。

## 实现范围

- 页面导航、标签页、选择器操作、键盘、弹窗、可操作元素列表、标注截图和页面 JavaScript。
- 网络列表、脱敏头和 JSON 响应、简化 HAR、WebSocket 帧元数据。Cookie 仅展示名称及属性。请求拦截支持精确 URL 的屏蔽、固定响应和限时延迟。
- 页面导航时间、LCP、CLS、交互耗时样本及长动画帧。性能录制只返回顶层 frame 的时序事件。内存比较记录堆和 DOM 计数快照。
- 断点、条件、暂停、单步、当前局部变量和已解析脚本。可查看 source map 内嵌的原文件。CSS 样式和盒模型、事件监听、CSS 覆盖率、常见框架的组件与属性名、设备和网络模拟。
- 保留近期页面、网络、控制台事件，支持录制并回放点击和普通输入。

当前 Chrome 扩展通道的边界包括对象级堆快照、独立 CPU 栈剖析、原始变量名映射、日志断点、跨重启录制与凭据请求重放。完整 DevTools 能力仍可在 Chrome 自带的 DevTools 中查看。

## 验收

```bash
npm run check
CHROME_EXECUTABLE='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' node smoke.mjs
```

冒烟测试以临时配置装载扩展，使用回环夹具，不接触当前 Chrome 窗口或配置。
