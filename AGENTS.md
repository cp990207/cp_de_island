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
