# 开发经验记录

## Windows + Rust (windows-gnu) 工具链编译问题

### 1. libshlwapi.a 缺失（链接失败：cannot find -lshlwapi）
rustup 自带的 self-contained 目录不完整，需要从 MinGW 安装目录补充：
```powershell
Copy-Item "C:\mingw64\x86_64-w64-mingw32\lib\libshlwapi.a" -Destination "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\lib\self-contained\libshlwapi.a"
```

### 2. dlltool.exe 找不到
GNU 工具链编译时需要 MinGW 的 binutils，运行前把 MinGW 加入 PATH：
```powershell
$env:PATH = "C:\mingw64\bin;$env:PATH"
cargo build
```

### 3. WebView2Loader.dll 找不到（Dioxus 桌面应用运行时）
编译产物不会自动包含 WebView2Loader.dll，需手动复制到 exe 同目录：
```powershell
Copy-Item "target\debug\build\webview2-com-sys-*\out\x64\WebView2Loader.dll" -Destination "target\debug\WebView2Loader.dll"
```

## 岛（island）动画约定

### 两侧尺寸动画只能用 flex-grow / flex-basis，禁止 flex:1 ↔ width 切换
`.side-left` / `.side-right` 的宽度变化必须始终通过 `flex-grow` + `flex-basis`（数值↔数值可插值）表达。
若在 `flex: 1`（flex 驱动）与 `width: 48px`（长度）之间切换，CSS transition 无法插值，会导致左右互切时一侧瞬缩、一侧瞬开。
折叠侧固定 `flex-grow: 0; flex-basis: 48px`，展开侧 `flex-grow: 1; flex-basis: 0px`；过渡速率统一走 `--motion-grow` + `--spring-gentle`，与圆球↔岛展开一致。

### 岛是三段（2026-08 起）
`side-left`（任务）/ `side-right`（coding）/ `side-ask`（AI 问答）。circle 态把 right、ask 两段 `flex-basis` 归零隐藏（圆球=左段）；模式优先级 = 面板开 > 悬停 > 空闲，见 `island.rs` 的 `is_circle`/`is_side_left`/`is_side_ask` 判定。新增互斥面板要同步改五处：`IslandState` 的 open signal 组、`collapse()`/`leave_side()` 早退、`hooks.rs` 穿透轮询与外部点击的 `any_open`/`wide`、`ui/mod.rs` 的 `stage_class`、CSS 的 `.ask-expanded .ask-panel-shell` gate。

### 岛上两个浮层（悬停卡片 / 右键菜单，2026-08 起）
都在 `island.rs` 里、以 fragment 根挂在 section 之后，行为约束相反：

- **CodingHoverCard**（悬停 coding 段时的汇总卡片）：纯展示层，CSS 必须 `pointer-events: none`——它**不进** `any_open`/`wide`/hot_rects，穿透轮询完全不用动。显示条件直接复用 `hover_side()==2 && 三个面板全关`，节奏跟 hover 的 100ms 去抖/1s 宽限自然同步。尺寸动画走 `max-height: 0 ↔ 220px`（行数不定，不能用面板那种固定 height）。岛的 monitor 收集逻辑在 `coding_items()` 自由函数，药丸与卡片共用。
- **IslandMenu**（右键菜单，含唯一退出项）：**可交互浮层**，地位等同面板——`hooks.rs` 穿透轮询与外部点击的 `any_open` 都要加 `context_menu.is_some()`（打开期间整窗可交互）；`collapse()` 开头统一清 `context_menu`，Esc/margin 点击/窗口外按下都能连带关菜单。菜单项用 `onmousedown` 触发（不是 click）：main 的全局 mousedown dismiss 在冒泡阶段清 signal，目标处理器先跑才稳。坐标用 `evt.client_coordinates()`（窗口永不滚动，fixed 定位=视口坐标），render 时 clamp 进 436×516 窗口。
- 岛根部的原生 `title` 帮助文案已删：OS 气泡 1 秒后会盖在悬停卡片上，且当初"Right-click to quit"的语义已失效。

## AI 问答（Ask 面板）

实现在 `src/ask.rs`（OpenAI 兼容 chat/completions 客户端）+ `src/ui/ask_panel.rs`。key 复用 Coding 面板的 providers.json（`ask::find_key` 取该 provider 第一个非空 key 的实例，不区分多实例）。坑点：

- 端点/模型集中在 `ask::PROVIDERS` 一张表，换模型只改一处：GLM `open.bigmodel.cn/api/coding/paas/v4/chat/completions`（`glm-5.3`）、DeepSeek `api.deepseek.com/chat/completions`（`deepseek-chat`，别名自动路由最新版）、Kimi `api.kimi.com/coding/v1/chat/completions`（`kimi-k2-turbo-preview`）。**Kimi coding plan 的 key（sk-kimi- 前缀）必须走 api.kimi.com 的 /coding/v1 前缀**，老 api.moonshot.cn / .ai 都报 Invalid Authentication。**GLM coding plan key 同理必须走 /api/coding/paas/v4**：普通 /api/paas/v4 端点不认订阅、按平台余额计费（欠费报 1113「余额不足」，消息会透出到错误行）。
- **GLM chat 接口用标准 `Bearer` 鉴权**，与 quota 监控接口的裸 key（Authorization 直填）不同，别照抄 `balance/glm.rs`。
- **SSE 流式**（`stream:true` + `Accept: text/event-stream`）：`ask::complete_stream` 用 `resp.chunk()` 逐块读（reqwest 需 `stream` feature），**不能设 client 总超时**（会掐断长流），改为 `connect_timeout(15s)` + 每块 `tokio::time::timeout(90s)` 防挂死。SSE 行解析在 `feed_sse_bytes`/`sse_line`：字节缓冲按 `\n` 切行（防 chunk 切断多字节字符）、忽略 `:` 注释行、`data: [DONE]` 终止、GLM 末尾 usage chunk 的 `choices` 为空直接跳过。401/403 → Auth 错误提示 key 失效；非 2xx 尝试从 `{"error":{"message":...}}` 提取服务端报错。
- Kimi K2 是 reasoning 模型：流式 delta 里 `reasoning_content` 是思考过程、`content` 才是答案，两者都透出（UI 思考过程灰色小字流式显示、答案出现后折叠成 `<details>`）；历史上下文只回传 `content`。设小 `max_tokens` 会被 reasoning 耗尽导致 content 为空（所以请求不设 max_tokens）。
- 发送路径三分：`send`（新问题，push User bubble）→ `dispatch`（快照历史、push 占位、spawn 流式）；`retry`（错误行旁的 Retry 按钮）先 pop 失败遗留的部分回答、再对**当前选中 provider** 重发最后一条 User——切换 provider 后点 Retry 即换家重问。
- **回答按 Markdown 渲染**：`src/ui/markdown.rs` 的 `md_html`（pulldown-cmark，tables+strikethrough）→ `dangerous_inner_html` 注入。安全过滤必须保留：丢弃 `Html`/`InlineHtml` 事件（0.13 无 IncludeFragment），Link/Image URL 走 `safe_url` 协议白名单（http/https/mailto/相对路径，含冒号的其余 scheme 换 `#`）。流式期间每帧对全文重新 md 渲染（未闭合代码块 pulldown 能容忍）；不做语法高亮。
- 流式 UI 骨架：发送即 push 空 `Bubble::Assistant`占位，delta 就地 `last_mut()` 追加（Clear 竞态时 match 不上自然丢弃）；错误时占位仍全空才移除，部分内容保留。闪烁光标是纯 CSS：`.ask-bubble.ai.streaming .ask-md > :last-child::after`（不能把光标做成 innerHTML 的兄弟节点，`dangerous_inner_html` 的 div 里放不了 rsx 子元素）。自动滚动只在「接近底部(<160px)」时跟随，用户上翻不被拉回。
- 输入框自动增高用 CSS `field-sizing: content` + `max-height` 封顶内滚（Chromium 123+，WebView2 evergreen 满足），无 JS 参与。
- 对话多轮（发最近 16 条）、内存态不落盘；textarea 全局字体/reset 靠 app.css 顶部把 `textarea` 并入 `button, input` 选择器组。rsx 子级里不能写 `let` 语句和 `match` 臂（只能 if let 链），Dioxus 0.7 的坑。

## GLM Coding Plan 用量接口

端点 `GET https://open.bigmodel.cn/api/monitor/usage/quota/limit`（Authorization = **裸 key**，不带 Bearer）。实现见 `src/balance/glm.rs`，坑点：

- 2026-08 起信用制套餐的 5h/weekly 窗口类型从 `TOKENS_LIMIT` 改名为 `CREDIT_LIMIT`，只认旧类型会解析出 0 条额度且**请求仍然成功**（卡片无报错但额度全消失）。两种类型都要认。
- CREDIT_LIMIT 携带真实计数：`usage` = 窗口总额度（credits）、`currentValue` = 已用、`remaining` = 剩余、`percentage` 仍在（≈ currentValue/usage）。只有百分比的旧 TOKENS_LIMIT 响应退回 limit=100 伪额度。
- 5h/weekly 两个窗口按 `nextResetTime` 毫秒时间戳升序区分（较早重置 = 5h）；`TIME_LIMIT` 是 MCP 每月窗口。
- ZCode 本地成本估算的价格表在 `src/balance/zcode_local.rs` 的 `glm_price_for`（模型名小写精确匹配）；GLM-5.3（2026-08 上线）国内列表价 ¥8 输入/¥28 输出/¥2 缓存读每 1M tokens。新模型上线要补条目，否则成本记 0（token 仍统计）。

## DeepSeek 平台内部接口（用量统计）

官方 API 只有 `/user/balance`（Bearer = API key）；用量数据在 platform.deepseek.com 网页端，必须用**账号登录 token**（2026-08 起 API key 作 Bearer 已拒绝，报 40003）。实现见 `src/balance/deepseek_usage.rs`，字段坑点：

- 登录：`POST /auth-api/v0/users/login`（手机号填 `mobile`+`area_code:"+86"`，邮箱填 `email`；`device_id` 用 16 字节随机数 base64，持久化复用；密码错误 `data.biz_code == 2`）。token 取 `data.biz_data.user.token`，无明确过期，HTTP 401 时重登。
- 数据端点均需 `Authorization: Bearer <token>` + `x-client-platform: web` + `x-app-version: 1.0.0` + Chrome UA；成功判定 `code == 0 && data.biz_code == 0`。
- `GET /api/v0/users/get_user_summary`：`normal_wallets` = 充值余额、`bonus_wallets` = 赠送余额（高精度**字符串**），`total_costs` = 累计消费；旧字段 `monthly_costs` 已弃用。有了它，API key 的余额接口完全冗余。
- `GET /api/v0/usage/by_api_key/amount|cost?start=<秒>&end=<秒>&tz=<偏移秒>`：`start`/`end` 左闭右开，`tz` 须为 900 的倍数（北京 28800）；`bucket` 是秒数 86400；`series[]` 是 key×model 笛卡尔积，`api_key` 是对象（`name` 展示名、`sensitive_id` 打码、`valid=false` 已删除 key）；`buckets[]` 覆盖区间每一天（无用量也给 0）。
- amount 的 `usage` 4 个 key 固定：`PROMPT_CACHE_HIT_TOKEN` / `PROMPT_CACHE_MISS_TOKEN` / `RESPONSE_TOKEN` / `REQUEST`（**无 PROMPT_TOKEN**，输入 = HIT+MISS；REQUEST 只算请求数）。旧接口值是字符串、新接口是数字——解析必须两者兼容（`de_f64` / `usage_u64`）。
- cost 的 `biz_data.data` 按币种分组（一般 1 个元素），`cost` 是高精度十进制**字符串**，服务端已算好价格，直接 parse 累加即可，**不需要本地价格表**。
- 用量轮询 ≥10 分钟一次；凭据只存本地明文 JSON。
