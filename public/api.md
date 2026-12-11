# RustCam-Media API 参考

后端 HTTP / WebSocket 接口说明，覆盖 **175 条受保护路由** 与 **21 条公开路由**。

计数口径：**一条路由 = 一个 HTTP 方法 × 一个路径模板**（如 `GET /hook` 与 `POST /hook` 各计一条）。
`GET /api/v1/vision/servers/{node_id}/tasks` 与 `POST` 同路径，各计一条。

| 来源 | 受保护 | 公开 |
|---|:---:|:---:|
| `src/api/http/routes.rs`（`protected_routes` / `public_routes`） | 129 | 20 |
| `src/drone_gateway/api.rs`（移动眼 REST 网关） | 46 | 0 |
| `src/drone_gateway/ws.rs`（移动眼 WS） | 0 | 1 |
| **合计** | **175** | **21** |

- 服务框架：Axum 0.8 + Tokio
- 默认监听：`0.0.0.0:8081`（见 `config.toml` 的 `[server].port`）
- 业务接口统一前缀：`/api/v1`
- 请求与响应均为 `application/json`（`GET /api/v1/metrics` 除外，返回 Prometheus 文本）
- 当前仓库 **未提供 OpenAPI / Swagger 描述文件**，本文件即接口契约的唯一来源

---

## 目录

- [认证](#认证)
- [统一响应格式](#统一响应格式)
- [分页与筛选约定](#分页与筛选约定)
- [接口清单](#接口清单)
  - [系统与监控](#系统与监控)
  - [认证与用户权限](#认证与用户权限)
  - [登录会话管理](#登录会话管理)
  - [设备管理](#设备管理)
  - [通道管理](#通道管理)
  - [云台控制（PTZ）](#云台控制ptz)
  - [流与播放](#流与播放)
  - [会话](#会话)
  - [录像管理](#录像管理)
  - [录像策略](#录像策略)
  - [录像文件与回放](#录像文件与回放)
  - [报警](#报警)
  - [媒体服务器](#媒体服务器)
  - [监控墙布局](#监控墙布局)
  - [视频轮巡方案](#视频轮巡方案)
  - [设备分组与设备树](#设备分组与设备树)
  - [行政区划](#行政区划)
  - [GB28181 参考数据](#gb28181-参考数据)
  - [地图设置](#地图设置)
  - [系统配置](#系统配置)
  - [ONVIF](#onvif)
  - [公开直播](#公开直播)
  - [WebSocket](#websocket)
  - [媒体服务器回调（Hook）](#媒体服务器回调hook)
- [移动眼（drone）接口](#移动眼drone接口)
- [调用示例](#调用示例)
- [已知问题与注意事项](#已知问题与注意事项)
- [视觉分析（vision）](#视觉分析vision)

---

## 认证

除「公开路由」一节列出的端点外，所有 `/api/v1/*` 业务接口都需要携带 **JWT**：

```http
Authorization: Bearer <access_token>
```

- 仅支持 `Authorization` 头，**不支持** Cookie、URL 查询参数
- `Bearer` 前缀大小写敏感，后跟一个空格
- 令牌算法：HS256；载荷含 `sub`(用户 UUID)、`username`、`roles`、`exp`、`iat`、`token_type`
- `token_type` 必须是 `access`（`refresh` 令牌只能用于刷新接口）

### 登录

```http
POST /api/v1/auth/login
Content-Type: application/json

{ "username": "admin", "password": "******" }
```

响应 `data`：

```json
{
  "access_token": "eyJhbGciOiJIUzI1NiIs...",
  "refresh_token": "eyJhbGciOiJIUzI1NiIs...",
  "expires_in": 3600,
  "token_type": "Bearer",
  "user": { "id": "6f1c...", "username": "admin", "roles": ["admin"] }
}
```

口令使用 **Argon2** 校验（`argon2::Argon2::default()`），口令明文不落库。

### 刷新令牌

```http
POST /api/v1/auth/refresh

{ "refresh_token": "eyJhbGciOiJIUzI1NiIs..." }
```

返回结构与登录一致（同时下发新的 access 与 refresh 令牌）。刷新令牌对应用户必须仍然存在。

### 当前用户

```http
GET /api/v1/auth/me
```

### 令牌有效期与密钥

| 配置项 | 来源 | 默认值 |
|--------|------|--------|
| 签名密钥 | `config.toml` 的 `[jwt].secret`；若该段缺省则读环境变量 `JWT_SECRET` | `dev-secret-change-in-production`（**生产环境必须覆盖**） |
| access 有效期 | `[jwt].access_token_expire_minutes` | 60 分钟 |
| refresh 有效期 | `[jwt].refresh_token_expire_days` | 30 天 |

### 关于 RBAC

项目使用 **Casbin** 做权限建模（模型见 `casbin_model.conf`），用户 / 角色 / 权限的数据模型与增删改查接口均已落库到 PostgreSQL。
Casbin 只负责 matcher 与 effect；**策略（角色 → 权限）从数据库加载**，由 `CasbinManager::reload_from_db()` 在角色 / 权限变更后原子重载。
仓库根目录的 `casbin_policy.csv` 只是空占位（`p, _, _, _`），不是生效来源。

权限点对象（`obj`）与生效范围：

| 对象 | 校验位置 | 覆盖接口 |
|---|---|---|
| `user` / `role` | `auth/handlers.rs` 的 `require_permission` | `/users/*`、`/roles/*`、`/permissions/*` |
| `drone` | `drone_gateway/auth.rs` 的 `authorize` 中间件 | 全部 `/api/v1/drone/*` |
| `vision` | `vision/permissions.rs` 的 `vision_permission_layer` | 全部 `/api/v1/vision/*` |
| `tour` | `tour_handler.rs` 的 `require_tour_permission` | 全部 `/api/v1/tour-schemes/*` |
| `system` | `system_handler.rs` 的 `require_system_permission` | `/api/v1/system/config*` |

标记为超级用户的账号直接放行，不逐条查策略。

> ⚠️ **权限校验尚未覆盖全部受保护接口**：设备、通道、流、录像、报警、媒体服务器等业务域目前只校验 JWT，
> 不校验 Casbin 权限点——持有合法 access token 即可访问。详见[已知问题](#已知问题与注意事项)。

---

## 统一响应格式

除少数例外，所有接口都返回统一封装：

```json
{ "code": 200, "message": "success", "data": { } }
```

| 字段 | 类型 | 说明 |
|------|------|------|
| `code` | number | 业务码，成功固定为 `200` |
| `message` | string | 成功为 `"success"`，失败为中文错误描述 |
| `data` | any | 业务数据，失败时为 `null` |

### 错误码

| HTTP | `code` | 典型场景 |
|------|--------|----------|
| 400 | 400 | 参数非法（缺少必填字段、枚举值非法、分页越界） |
| 401 | 401 | 缺少 / 无效 / 过期的 Authorization 头，口令错误 |
| 403 | 403 | 权限不足（RBAC 已对 `user` / `role`、`drone`、`vision`、`tour`、`system` 生效） |
| 404 | 404 | 设备、通道、流、录像、角色等资源不存在 |
| 500 | 500 | 内部错误、数据库错误 |
| 502 | 502 | 媒体服务器（ZLMediaKit / SRS / XIU）调用失败 |
| 503 | 503 | 设备离线（例如 GB28181 云台控制） |

### 不遵循统一封装的端点

| 端点 | 实际返回 |
|------|----------|
| `GET /` | 纯文本 `RustCam-Media API v2.0` |
| `GET /api/v1/metrics` | `text/plain` Prometheus 指标 |
| `GET /api/v1/stats` | 裸 JSON `{ "devices": {...}, "streams": {...} }`（无 `code`/`message` 包装） |
| `GET /api/v1/proxy/wfs` | 透传的原始字节（GeoServer WFS 响应） |
| `/hook/*`、`POST /alarm/{stream_key}` | `{"code": 0, "msg": "ok"}` —— **注意 `code` 为 `0`，字段名是 `msg` 而非 `message`** |
| `POST /api/v1/admin/reload-cache` | 失败时 HTTP 仍为 200，错误体现在响应体 `code: 500` |

---

## 分页与筛选约定

列表接口目前存在 **三套并存的**分页风格，调用时需按接口区分：

### 风格 A — `limit` / `offset`（最常见）

默认值 `limit=50`，上限 `500`（超出后静默截断，不报错）。

| 接口 | 筛选参数 |
|------|----------|
| `GET /api/v1/devices` | `search`、`region_code`、`protocol`、`status`、`device_type`、`group_id`、`limit`、`offset` |
| `GET /api/v1/devices/online` | `limit`、`offset` |
| `GET /api/v1/channels` | `device_tag`、`search`、`status`、`limit`、`offset` |
| `GET /api/v1/streams` | `search`、`state`、`limit`、`offset` |
| `GET /api/v1/sessions` | `search`、`state`、`limit`、`offset` |
| `GET /api/v1/recordings` | `device_tag`、`channel_tag`、`state`、`search`、`limit`、`offset` |
| `GET /api/v1/recording-policies` | `device_tag`、`policy_type`、`limit`、`offset` |

响应：

```json
{ "items": [], "total": 123, "limit": 50, "offset": 0 }
```

### 风格 B — `page` / `page_size`（仅报警）

`page` 默认 `1`，`page_size` 默认 `20`、上限 `100`。

```http
GET /api/v1/alarms?device_tag=xxx&page=1&page_size=20
```

```json
{ "items": [], "total": 62, "page": 1, "page_size": 20 }
```

### 风格 C — `page` / `limit`（仅录像文件）

`page` 必须 ≥ 1，`limit` 取值 1–500，**越界返回 HTTP 400**。

```json
{ "files": [], "total": 0, "page": 1, "limit": 50, "has_more": false }
```

### 通用约定

- 文本搜索参数统一叫 **`search`**（不是 `keyword`）
- 设备列表用 `status`，流 / 会话 / 录像列表用 `state`
- 时间参数为 RFC3339，例如 `2026-10-29T12:00:00Z`
- 空字符串筛选值视为未传
- 设备协议枚举：`Gb28181` / `Onvif` / `Rtsp` / `Rtmp` / `Hls` / `WebRTC` / `Custom`
- 播放协议枚举（小写）：`rtsp` / `rtmp` / `hls` / `http` / `webrtc` / `flv` / `ws_flv`

---

## 接口清单

下表中 **鉴权** 列：🔒 = 需要 JWT，🔓 = 公开。

### 系统与监控

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/` | 服务标识，返回纯文本 `RustCam-Media API v2.0` | 🔓 |
| GET | `/api/v1/health` | 健康检查，`data` 为 `{"status":"ok"}` | 🔓 |
| GET | `/api/v1/metrics` | Prometheus 指标（text/plain） | 🔓 |
| GET | `/api/v1/stats` | 设备 / 流统计（裸 JSON） | 🔓 |
| GET | `/api/v1/dashboard` | 仪表盘汇总数据 | 🔒 |
| POST | `/api/v1/admin/reload-cache` | 重载设备 / 通道缓存 | 🔒 |

### 认证与用户权限

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| POST | `/api/v1/auth/login` | 登录，下发 access / refresh 令牌 | 🔓 |
| POST | `/api/v1/auth/refresh` | 刷新令牌 | 🔓 |
| GET | `/api/v1/auth/me` | 当前登录用户信息 | 🔒 |
| GET | `/api/v1/users` | 用户列表（`password_hash` 已被掩码为 `***`） | 🔒 |
| POST | `/api/v1/users` | 创建用户，请求体 `{username, password, role_ids?}` | 🔒 |
| GET | `/api/v1/users/{id}` | 用户详情（`{id}` 为 UUID），返回 `UserWithRoles` | 🔒 |
| PUT | `/api/v1/users/{id}` | 更新用户，请求体 `{username?, password?}` | 🔒 |
| DELETE | `/api/v1/users/{id}` | 删除用户 | 🔒 |
| PUT | `/api/v1/users/{id}/roles` | 分配角色，请求体 `{role_ids: [uuid]}` | 🔒 |
| PUT | `/api/v1/users/{id}/super` | 设置超级用户标志，请求体 `{is_super: bool}`。仅超级用户可改；变更后吊销目标用户全部会话 | 🔒 |
| GET | `/api/v1/roles` | 角色列表 | 🔒 |
| POST | `/api/v1/roles` | 创建角色，请求体 `{name, description?, permission_ids?}` | 🔒 |
| GET | `/api/v1/roles/{id}` | 角色详情 | 🔒 |
| PUT | `/api/v1/roles/{id}` | 更新角色 | 🔒 |
| DELETE | `/api/v1/roles/{id}` | 删除角色 | 🔒 |
| PUT | `/api/v1/roles/{id}/permissions` | 设置角色权限，请求体 `{permission_ids: [uuid]}` | 🔒 |
| PUT | `/api/v1/roles/{id}/parents` | 设置角色继承（父角色），请求体 `{parent_role_ids: [uuid]}`。成环时返回 400 | 🔒 |
| GET | `/api/v1/permissions` | 权限列表 | 🔒 |
| POST | `/api/v1/permissions` | 创建权限，请求体 `{name, description?}` | 🔒 |
| PUT | `/api/v1/permissions/{id}` | 更新权限 | 🔒 |
| DELETE | `/api/v1/permissions/{id}` | 删除权限 | 🔒 |

角色 / 权限 / 角色继承变更后会立即触发 `CasbinManager::reload_from_db()` 原子重载策略，改动无需重启即生效。

### 登录会话管理

会话存于数据库；JWT 载荷带 `sid`，中间件据此校验会话是否仍有效（被吊销或过期返回 401）。

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| POST | `/api/v1/auth/logout` | 注销当前会话（吊销 `sid`） | 🔒 |
| GET | `/api/v1/auth/sessions` | 当前登录用户的会话列表，`?limit?`、`?offset?` | 🔒 |
| GET | `/api/v1/auth/sessions/all` | 全部用户的活跃会话列表。**仅超级用户** | 🔒 |
| DELETE | `/api/v1/auth/sessions/{id}` | 吊销指定会话 | 🔒 |
| POST | `/api/v1/ws/ticket` | 签发一次性 WebSocket 票据，供无 `Authorization` 头的 WS 连接使用 | 🔒 |

`GET /api/v1/auth/sessions` 的归属一律取自令牌，不接受调用方指定用户；`GET /api/v1/auth/sessions/all` 例外，仅超级用户可查。

`/api/v1/ws/ticket` 返回 `{ticket, expires_in_secs}`，票据一次性、默认 60 秒过期，绑定签发时的权限范围。

### 设备管理

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/devices` | 设备列表（分页） | 🔒 |
| GET | `/api/v1/devices/online` | 在线设备列表（分页） | 🔒 |
| POST | `/api/v1/devices` | 创建设备 | 🔒 |
| GET | `/api/v1/devices/{id}` | 设备详情。**`{id}` 为 device_tag 字符串** | 🔒 |
| PUT | `/api/v1/devices/{id}` | 更新设备。**`{id}` 为数字数据库 ID** | 🔒 |
| PUT | `/api/v1/devices/by-tag/{device_tag}` | 按 tag 更新设备（tag 版别名） | 🔒 |
| DELETE | `/api/v1/devices/{id}` | 删除设备（`{id}` 为 device_tag），同时停止流并清理录像 | 🔒 |
| POST | `/api/v1/devices/{id}/play` | 播放设备，查询参数 `?protocol=`，返回 `StreamInfo` | 🔒 |
| POST | `/api/v1/devices/{id}/playback` | 设备回放，请求体 `{start_time, end_time}`（RFC3339），仅 GB28181 | 🔒 |
| GET | `/api/v1/devices/{id}/config` | 获取设备配置，查询参数 `?type=`（默认 `BasicParam`），返回原始 XML | 🔒 |
| POST | `/api/v1/devices/{id}/stop` | 停止该设备上的活动会话 | 🔒 |
| POST | `/api/v1/devices/{id}/start` | 启动设备，查询参数 `?channel_tag=` | 🔒 |
| GET | `/api/v1/devices/{id}/channels` | 设备下的通道列表（`?status=` 暂未生效） | 🔒 |

### 通道管理

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/channels` | 通道列表（分页） | 🔒 |
| POST | `/api/v1/channels` | 创建通道 | 🔒 |
| GET | `/api/v1/channels/{device_tag}/{channel_tag}` | 通道详情 | 🔒 |
| PUT | `/api/v1/channels/{device_tag}/{channel_tag}` | 更新通道（经纬度等字段在通道上） | 🔒 |
| GET | `/api/v1/channels/{device_tag}/{channel_tag}/play-links` | 播放地址集合，查询参数 `?stream_key=` | 🔒 |
| GET | `/api/v1/channels/{device_tag}/{channel_tag}/status` | 通道状态 `{channel_tag, device_tag, name, status, has_stream, stream_count}` | 🔒 |
| POST | `/api/v1/channels/{device_tag}/{channel_tag}/start` | 启动通道拉流，仅 GB28181 | 🔒 |

### 云台控制（PTZ）

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| POST | `/api/v1/channels/{device_tag}/{channel_tag}/ptz` | 云台控制，返回 `PtzControlResult` | 🔒 |
| GET | `/api/v1/channels/{device_tag}/{channel_tag}/ptz/presets` | 预置位列表 | 🔒 |
| POST | `/api/v1/channels/{device_tag}/{channel_tag}/ptz/presets` | 新建预置位，请求体 `{name}` | 🔒 |
| PUT | `/api/v1/channels/{device_tag}/{channel_tag}/ptz/presets/{token}` | 重命名预置位，请求体 `{name}` | 🔒 |
| DELETE | `/api/v1/channels/{device_tag}/{channel_tag}/ptz/presets/{token}` | 删除预置位 | 🔒 |
| GET | `/api/v1/channels/{device_tag}/{channel_tag}/ptz/status` | 云台状态 `{position_pan, position_tilt, position_zoom, moving}` | 🔒 |

PTZ 请求体：

```json
{
  "move_type": "continuous",
  "command": "up",
  "speed": 50,
  "pan": 0.0, "tilt": 0.0, "zoom": 0.0,
  "preset_token": null, "preset_name": null, "channel": 8
}
```

- `move_type`：`continuous` / `absolute` / `relative` / `goto_preset` / `set_preset` / `remove_preset` / `stop`
- `command`：`up` / `down` / `left` / `right` / `zoom_in` / `zoom_out` / `focus_in` / `focus_out` / `iris_in` / `iris_out` / `stop`
- `move_type` 与 `command` 至少提供一个；`goto_preset` / `remove_preset` 必须带 `preset_token`
- `speed` 取值 0–100，默认 50
- 设备离线时返回 **503**

> 仅提供**通道级** PTZ 接口；设备级（`/api/v1/devices/{id}/ptz`）的处理器已实现但未注册路由。

### 流与播放

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/streams` | 流列表（分页） | 🔒 |
| POST | `/api/v1/streams` | 启动拉流，请求体 `{device_tag, channel_tag?, rtsp_url?}` | 🔒 |
| GET | `/api/v1/streams/{id}` | 流详情（`{id}` 为数字 ID） | 🔒 |
| DELETE | `/api/v1/streams/{id}` | 停止流 | 🔒 |
| GET | `/api/v1/streams/{id}/play` | 播放地址，`?protocol=` **必填**，返回 URL 字符串 | 🔒 |
| GET | `/api/v1/streams/{id}/play-links` | 完整播放地址集合 `PlayLinks` | 🔒 |
| GET | `/api/v1/streams/{id}/online` | 流是否在线，返回布尔值 | 🔒 |
| POST | `/api/v1/streams/{id}/restart` | 重启流 | 🔒 |
| GET | `/api/v1/streams/by-device/{device_id}` | 按设备查询流。**路径参数名为 `device_id`，实际是 device_tag 字符串** | 🔒 |

`StreamInfo` 字段：`stream_key`、`play_url`、`rtsp_url`、`rtmp_url`、`hls_url`、`webrtc_url`、`flv_url?`、`web_flv_url?`、`media_server_id`、`media_server_name`。

### 会话

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/sessions` | 会话列表（分页） | 🔒 |

> 会话由 `POST /api/v1/devices/{id}/play` 等操作隐式创建，没有独立的创建 / 关闭 / 刷新接口。

### 录像管理

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/recordings` | 录像任务列表（分页） | 🔒 |
| POST | `/api/v1/recordings` | 创建录像任务，请求体 `{device_tag, channel_tag?, format?, duration_secs?, max_file_size_mb?, output_path?, labels?, pre_record_secs?}` | 🔒 |
| GET | `/api/v1/recordings/stats` | 录像统计 | 🔒 |
| GET | `/api/v1/recordings/{id}` | 录像任务详情 | 🔒 |
| POST | `/api/v1/recordings/{id}/start` | 开始录像 | 🔒 |
| POST | `/api/v1/recordings/{id}/stop` | 停止录像 | 🔒 |
| POST | `/api/v1/recordings/{id}/pause` | 暂停录像 | 🔒 |
| POST | `/api/v1/recordings/{id}/resume` | 恢复录像 | 🔒 |
| DELETE | `/api/v1/recordings/{id}` | 删除录像任务 | 🔒 |
| GET | `/api/v1/recordings/{id}/files` | 该任务下的录像文件 | 🔒 |

枚举值：`RecordingFormat` = `Hls` / `Mp4` / `Flv` / `Ts`；`RecordingState` = `Pending` / `Starting` / `Recording` / `Paused` / `Stopping` / `Completed` / `Error`；`RecordingType` = `timed` / `alarm` / `manual`。

### 录像策略

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/recording-policies` | 策略列表（分页，`?device_tag`、`?policy_type`） | 🔒 |
| POST | `/api/v1/recording-policies` | 创建策略 | 🔒 |
| GET | `/api/v1/recording-policies/{id}` | 策略详情 | 🔒 |
| PUT | `/api/v1/recording-policies/{id}` | 更新策略 | 🔒 |
| DELETE | `/api/v1/recording-policies/{id}` | 删除策略 | 🔒 |

`PolicyType` = `Timed` / `AlarmTriggered`；`ScheduleType` = `Cron` / `TimeWindows`。策略字段包含 `cron_expr`、`alarm_type`、`pre_record_secs`、`post_record_secs`、`format`、`max_duration_secs`、`max_file_size_mb`、`output_path`、`time_windows[]`。

### 录像文件与回放

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/recordings/files` | 录像文件检索，参数 `device_tag?`、`channel_tag?`、`start_time?`、`end_time?`、`segment_type?`、`limit?`、`page?` | 🔒 |
| GET | `/api/v1/recordings/files/{id}/play-url` | 录像文件播放地址，`{id}` 为字符串文件 ID | 🔒 |

`SegmentType` = `normal` / `alarm` / `prebuffer`（也接受 `pre-buffer`）。

### 报警

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/alarms` | 报警记录，参数 `device_id?`、`device_tag?`、`channel_tag?`、`alarm_type?`、`start_time?`、`end_time?`、`page?`、`page_size?` | 🔒 |
| PUT | `/api/v1/alarms/{id}/processed` | 标记处理状态，请求体 `{processed: bool}` | 🔒 |

### 媒体服务器

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/servers` | 媒体服务器列表（含实时状态） | 🔒 |
| POST | `/api/v1/servers` | 添加服务器，请求体 `{name, url, api_key, server_type, weight?, server_tag, protocol_ports?}` | 🔒 |
| GET | `/api/v1/servers/{tag}` | 服务器详情，`{tag}` 为 server_tag | 🔒 |
| PUT | `/api/v1/servers/{tag}` | 更新服务器 | 🔒 |
| DELETE | `/api/v1/servers/{tag}` | 删除服务器 | 🔒 |
| GET | `/api/v1/servers/{tag}/status` | 运行状态 `{online, session_count, cpu_usage, memory_usage}` | 🔒 |
| POST | `/api/v1/servers/{tag}/refresh` | 刷新状态，返回 `{online, session_count}` | 🔒 |
| POST | `/api/v1/servers/{tag}/enable` | 启用服务器 | 🔒 |
| POST | `/api/v1/servers/{tag}/disable` | 禁用服务器 | 🔒 |
| GET | `/api/v1/servers/{tag}/sessions` | 服务器上的会话列表 | 🔒 |

`server_type`：`zlmediakit` / `srs` / `xiu`。`protocol_ports` 含 `rtsp`、`rtmp`、`hls`、`http`、`https`、`webrtc`、`rtp_tcp`、`http_flv`、`ws_flv`。

### 监控墙布局

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/layouts` | 布局列表 | 🔒 |
| POST | `/api/v1/layouts` | 创建布局，请求体 `{name, rows, cols, layout_json[], is_default}` | 🔒 |
| GET | `/api/v1/layouts/{id}` | 布局详情（`{id}` 为 i32） | 🔒 |
| PUT | `/api/v1/layouts/{id}` | 更新布局 | 🔒 |
| DELETE | `/api/v1/layouts/{id}` | 删除布局 | 🔒 |
| PUT | `/api/v1/layouts/{id}/default` | 设为默认布局 | 🔒 |

`LayoutItem` = `{id, row, col, row_span, col_span, label?}`。

### 视频轮巡方案

视频轮巡（tour）方案由桌面客户端「视频轮询」插件使用，后端负责存储与权限校验。

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/tour-schemes` | 轮巡方案列表 | 🔒 |
| POST | `/api/v1/tour-schemes` | 新建轮询方案 | 🔒 |
| GET | `/api/v1/tour-schemes/{id}` | 轮询方案详情（`{id}` 为数字 ID） | 🔒 |
| PUT | `/api/v1/tour-schemes/{id}` | 更新轮询方案 | 🔒 |
| DELETE | `/api/v1/tour-schemes/{id}` | 删除轮询方案 | 🔒 |

全部接口校验 `tour:view` / `tour:manage` 权限点（对象 `tour`），权限不足返回 403。
数据落库表 `video_tour_schemes`（`sql/migrate_video_tour.sql`），权限点由 `sql/migrate_tour_permissions.py` 播种。

### 设备分组与设备树

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/groups/tree` | 分组树 | 🔒 |
| GET | `/api/v1/device-tree` | 设备树（分组与设备合并的层级视图） | 🔒 |
| GET | `/api/v1/groups` | 分组列表 | 🔒 |
| POST | `/api/v1/groups` | 创建分组，请求体 `{name, parent_id?, sort_order?}` | 🔒 |
| PUT | `/api/v1/groups/{id}` | 更新分组 | 🔒 |
| DELETE | `/api/v1/groups/{id}` | 删除分组 | 🔒 |
| PUT | `/api/v1/devices/{id}/group` | 分配设备分组，请求体 `{group_id}`。**`{id}` 为数字设备 ID** | 🔒 |

### 行政区划

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/regions` | 行政区划列表，`?parent=` 指定父级编码（缺省返回根节点） | 🔒 |
| GET | `/api/v1/regions/tree` | 行政区划树 | 🔒 |
| GET | `/api/v1/regions/unassigned-count` | 未分配到任何行政区划的设备数量 | 🔒 |

`Region` = `{code, name, level, parent_code?, province_name?, city_name?, district_name?, device_count}`。

### GB28181 参考数据

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/gb28181/ref-data` | 返回 `{device_types[], industry_codes[], network_codes[]}` | 🔒 |

### 地图设置

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/settings/map` | 读取地图配置 | 🔒 |
| PUT | `/api/v1/settings/map` | 更新地图配置（字段均可选） | 🔒 |

`MapSettings` = `{browser_tms_url, client_tms_url, wfs_url, browser_min_zoom, browser_max_zoom, client_min_zoom, client_max_zoom, updated_at}`。

### 系统配置

运行时配置只读接口。默认脱敏返回连接串中的密码；明文需要 `system:config` 权限（对象 `system`）。

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/system/config` | 数据库与 Redis 连接串，密码默认打码 | 🔒 |
| GET | `/api/v1/system/config/secret` | 同上，但返回未打码的明文 | 🔒 |

### ONVIF

| 方法 | 路径 | 请求体 | 说明 | 鉴权 |
|------|------|--------|------|:----:|
| POST | `/api/v1/onvif/discover` | — | WS-Discovery 组播探测 | 🔒 |
| POST | `/api/v1/onvif/probe` | `{host, port}` | 探测设备 | 🔒 |
| POST | `/api/v1/onvif/capabilities` | `{x_addr, username, password}` | 查询设备能力 | 🔒 |
| POST | `/api/v1/onvif/stream-uris` | `{x_addr, media_x_addr?, username, password, profiles[]}` | 获取取流地址 | 🔒 |
| POST | `/api/v1/onvif/devices` | `{urn?, x_addr, name?, manufacturer?, model?, username, password, capabilities{...}, types[], scopes[], streams[]}` | 创建设备 | 🔒 |
| POST | `/api/v1/onvif/check-online` | `{x_addr, username, password}` | 在线检测，返回 `{online: bool}` | 🔒 |

### 公开直播

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET | `/api/v1/public/streams` | 公开设备（`is_public = true`）的流列表 | 🔓 |

### WebSocket

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET (WS) | `/ws` | 服务端事件广播（报警、流状态变化等） | 🔓 |
| GET (WS) | `/ws/audio-talk/{device_id}/{channel_id}` | 语音对讲通道，路径参数为 device_tag + channel_id | 🔓 |
| GET (WS) | `/ws/drone/{kind}` | 移动眼事件流，`kind` ∈ `telemetry` / `alerts` / `commands` / `control` / `events` | 🎫 |

**事件推送 `/ws`**：服务端主动推送 JSON 文本帧。

**语音对讲 `/ws/audio-talk/...`**：

- 客户端发送 JSON 文本帧 `{"action":"start_talk"}` / `{"action":"stop_talk"}`
- 服务端回复 `{"status":"ready"|"error","message":"..."}`
- 随后二进制帧承载线性 PCM（16 kHz），服务端转 G711 PCMA 经 GB28181 / ONVIF 反向通道下发
- 仅支持 **GB28181** 与 **ONVIF** 两种协议，其他协议会返回错误 JSON 后关闭连接

**移动眼事件流 `/ws/drone/{kind}`**：

- 不读 `Authorization` 头，用一次性票据鉴权：先 `POST /api/v1/drone/ws-ticket` 取票据，再 `?ticket=` 升级
- 票据在签发时绑定了可订阅的消息类型，越权订阅返回 403，票据过期或已核销返回 401

### 媒体服务器回调（Hook）

媒体服务器（ZLMediaKit 等）向本服务推送事件的入口。

| 方法 | 路径 | 说明 | 鉴权 |
|------|------|------|:----:|
| GET, POST | `/hook/{server_type}/{event_name}` | 标准形式，`server_type` ∈ `zlmediakit` / `srs` / `xiu` | 🔓 |
| GET, POST | `/hook/{event_name}` | 旧版单段形式，按 ZLMediaKit 事件解析 | 🔓 |
| GET, POST | `/hook` | 不带事件名 | 🔓 |
| POST | `/alarm/{stream_key}` | 外部告警上报，`stream_key` 形如 `deviceTag_channelTag` | 🔓 |
| GET | `/api/v1/proxy/wfs` | GeoServer WFS 透传代理，`?url=` **必填**，10 秒超时 | 🔓 |

所有 Hook 端点固定返回 `{"code": 0, "msg": "ok"}`。

ZLMediaKit 的 Hook 地址需要在 `conf/config.ini` 中配置，例如：

```ini
[hook]
enable = yes
on_stream_publish = http://127.0.0.1:8081/hook/zlmediakit/on_stream_publish
on_play = http://127.0.0.1:8081/hook/zlmediakit/on_play
on_stream_none_reader = http://127.0.0.1:8081/hook/zlmediakit/on_stream_none_reader
```

---

## 调用示例

### 1. 登录并保存令牌

```bash
BASE=http://127.0.0.1:8081

TOKEN=$(curl -s -X POST "$BASE/api/v1/auth/login" \
  -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"admin123"}' \
  | sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p')
```

### 2. 拉取设备列表

```bash
curl -s "$BASE/api/v1/devices?limit=20&offset=0&status=online" \
  -H "Authorization: Bearer $TOKEN"
```

```json
{
  "code": 200,
  "message": "success",
  "data": {
    "items": [
      {
        "id": 1,
        "device_id": "34020000001320000001",
        "device_tag": "onvif-test",
        "name": "onvif-test",
        "protocol": "Onvif",
        "status": "online"
      }
    ],
    "total": 1,
    "limit": 20,
    "offset": 0
  }
}
```

### 3. 启动拉流并取播放地址

```bash
STREAM=$(curl -s -X POST "$BASE/api/v1/streams" \
  -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"device_tag":"onvif-test","channel_tag":"ch1"}')

curl -s "$BASE/api/v1/streams/1/play?protocol=webrtc" \
  -H "Authorization: Bearer $TOKEN"
```

### 4. 云台控制

```bash
curl -s -X POST "$BASE/api/v1/channels/onvif-test/ch1/ptz" \
  -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"command":"up","speed":50}'
```

### 5. 订阅事件（WebSocket）

```javascript
const ws = new WebSocket('ws://127.0.0.1:8081/ws')
ws.onmessage = (e) => console.log(JSON.parse(e.data))
```

---

## 移动眼（drone）接口

移动眼接口统一前缀 `/api/v1/drone`，需要 JWT；服务端转 gRPC 调用 `rustcam-drone-service`。
未配置 drone-service 时返回 `503`。

鉴权说明：

- 全部路由需要有效 JWT：无 token 返回 `401`。
- 每个路由绑定一个无人机权限点，权限不足返回 `403`；权限点来自数据库 `permissions` /
  `role_permissions`（种子脚本 `sql/migrate_drone_permissions.py`）。
- 权限点与路由的映射见 `crates/rustcam-media/src/drone_gateway/permissions.rs`。

错误状态码（真实 HTTP 状态码，body 仍是 `{code, message, data}`）：

| 状态 | 含义 |
|---|---|
| `400` | 参数非法（参数范围越界、指令被拒绝） |
| `401` | 未认证（缺 token / token 过期） |
| `403` | 权限不足，或指令被业务规则拒绝（无控制权、目标点落在禁飞区） |
| `404` | 设备 / 指令不存在 |
| `409` | 控制权冲突（已被他人持有，message 里带当前持有人与到期时间） |
| `503` | drone-service 不可用或设备离线 |

| 权限点 | 覆盖的路由 |
|---|---|
| `drone:view` | 设备列表/详情、遥测之外的只读接口、控制权查询、告警、审计 |
| `drone:telemetry:read` | `GET /api/v1/drone/{drone_tag}/telemetry` |
| `drone:control:acquire` | `POST /api/v1/drone/control/acquire`、`POST /api/v1/drone/control/renew` |
| `drone:control:preempt` | `POST /api/v1/drone/control/preempt` |
| `drone:control:release` | `POST /api/v1/drone/control/release` |
| `drone:control:force_release` | `POST /api/v1/drone/control/force_release` |
| `drone:control:takeover` | `POST /api/v1/drone/control/takeover/respond` |
| `drone:command:send` | `POST /api/v1/drone/{drone_tag}/command`、`POST /api/v1/drone/routes/{id}/execute` |
| `drone:manage` | 无人机档案、航线、围栏的增删改 |

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/v1/drone/ping` | 控制面探活，未就绪返回 503 |
| GET | `/api/v1/drone/drones` | 无人机列表（含在线状态、最新遥测、业务档案） |
| POST | `/api/v1/drone/drones` | 新增/更新无人机档案 |
| GET/PUT/DELETE | `/api/v1/drone/drones/{drone_tag}` | 无人机详情 / 更新档案 / 删除档案（同时删除其航线） |
| GET/POST | `/api/v1/drone/drones/{drone_tag}/cameras` | 关联相机列表 / 新增关联 |
| DELETE | `/api/v1/drone/drones/{drone_tag}/cameras/{camera_device_tag}` | 删除相机关联 |
| GET | `/api/v1/drone/devices` | 无人机列表别名（`/drones` 的同义路径） |
| GET | `/api/v1/drone/devices/{drone_tag}` | 无人机详情别名 |
| GET | `/api/v1/drone/adapters` | 接入适配器列表（`?include_disabled?` 决定是否含已停用项） |
| POST | `/api/v1/drone/adapters` | 新建接入适配器，`adapter_id` 已存在返回 409 |
| GET/PUT/DELETE | `/api/v1/drone/adapters/{adapter_id}` | 适配器详情 / 更新 / 停用（软删除） |
| POST | `/api/v1/drone/adapters/{adapter_id}/restore` | 恢复已停用的适配器 |
| GET | `/api/v1/drone/{drone_tag}/telemetry` | 最新遥测 |
| GET | `/api/v1/drone/devices/{drone_tag}/telemetry` | 最新遥测（`/devices` 前缀别名） |
| POST | `/api/v1/drone/{drone_tag}/command` | 下发飞行/云台/相机指令（见下方「指令参数」） |
| GET | `/api/v1/drone/commands/{cmd_id}` | 指令状态 |
| GET | `/api/v1/drone/{drone_tag}/commands/{cmd_id}` | 指令状态（带 `drone_tag` 前缀的别名） |
| GET/POST | `/api/v1/drone/routes` | 航线列表 / 新建（`drone_tag?` 过滤） |
| PUT/DELETE | `/api/v1/drone/routes/{id}` | 更新 / 删除航线 |
| POST | `/api/v1/drone/routes/{id}/execute` | 执行航线（顺序下发 goto，`drone_tag?`） |
| GET/POST | `/api/v1/drone/fences` | 围栏列表 / 新建 |
| PUT/DELETE | `/api/v1/drone/fences/{id}` | 更新 / 删除围栏 |
| GET/POST | `/api/v1/drone/geofences` | 围栏列表 / 新建（`/fences` 的同义别名） |
| PUT/DELETE | `/api/v1/drone/geofences/{id}` | 更新 / 删除围栏（`/fences` 的同义别名） |
| GET | `/api/v1/drone/alerts` | 告警记录（`drone_tag?`、`limit?`） |
| GET | `/api/v1/drone/audits` | 审计记录（`drone_tag?`、`limit?`） |
| GET | `/api/v1/drone/replay` | 轨迹回放（`drone_tag`、`start_ms?`、`end_ms?`、`limit?`） |
| POST | `/api/v1/drone/control/acquire` | 申请控制权（**不抢占**：仅无人持有或已过期时成功） |
| POST | `/api/v1/drone/control/preempt` | 抢占控制权（需**严格更高**优先级，成功时返回被抢占者） |
| POST | `/api/v1/drone/control/release` | 释放控制权（仅持有人） |
| POST | `/api/v1/drone/control/renew` | 续约（仅持有人） |
| POST | `/api/v1/drone/control/force_release` | 强制释放控制权（管理员，不受持有人限制） |
| POST | `/api/v1/drone/control/takeover/respond` | 应答控制权交接请求（仅持有人，`yield` / `reject`） |
| GET | `/api/v1/drone/control/{drone_tag}/{control_type}` | 查询控制权 |
| POST | `/api/v1/drone/ws-ticket` | 签发 60s 一次性 WS ticket |

> WS 票据在签发时绑定可订阅的消息类型（`drone:view` → 告警/控制权/指令回执，
> `drone:telemetry:read` → 遥测）；`/ws/drone/*` 升级时按路径校验，越权订阅返回 `403`，
> 票据过期或已核销返回 `401`。

### 控制权接管与交接

`acquire` 支持可选参数 `allow_takeover`（默认 `true`，即允许他人自动接管）：

```json
{ "drone_tag": "drone-001", "control_type": "flight", "allow_takeover": false }
```

持有者设置 `allow_takeover = false` 后，他人申请会被拒绝并转入**交接协商**：
平台创建交接请求并通知持有者，持有者可通过
`POST /api/v1/drone/control/takeover/respond` 应答：

```json
{ "drone_tag": "drone-001", "control_type": "flight", "decision": "yield" }
```

`decision` 取 `yield`（让出控制权）或 `reject`（维持原状）。
未在窗口内应答则请求自动作废。

> **`allow_takeover = false` 不是锁。**
> 优先级抢占（`POST /api/v1/drone/control/preempt`，需更高 priority）
> 无视该标志直接接管。两者并存是有意为之：抢占是安全应急通道。

控制权查询额外返回 `device_exclusive`（设备层是否仍被本平台独占）
与 `pending`（待应答的交接请求）。

> **平台层租约不构成设备级排他。**
> 平台层只保证「本平台内，控制权归 X」；
> 设备层是否有其它 GCS 接入是独立事实，由 `device_exclusive` 呈现。
> 检测到外部 GCS 时该标志为 `false`，并产生告警。

### 指令参数

请求体：

```json
{
  "kind": "goto",
  "params": { "lat": "31.2304", "lon": "121.4737", "alt": "50" },
  "deadline_ms": 1730000000000,
  "cmd_id": "可选；客户端自带时按该 id 幂等"
}
```

- `kind`：`rtl` / `takeoff` / `land` / `goto` / `gimbal` / `camera`。
- 参数范围由服务端强校验，越界返回 `400`：
  - `goto`：`lat` ∈ [-90, 90]、`lon` ∈ [-180, 180]（**必填**）、`alt` ∈ [0, 500] 米；
  - `takeoff`：`alt` ∈ [0, 500] 米；
  - `gimbal`：`pitch` ∈ [-90, 90]、`yaw` ∈ [-180, 180]、`zoom` ∈ [1, 30]；
  - `camera`：`action` ∈ `start` / `stop` / `photo` / `video_start` / `video_stop`。
- `goto` 的目标点会做**围栏预检**，落在禁飞区内返回 `403`；坐标缺失同样拒绝。
- 幂等：`cmd_id` 由服务端以 `cmd:idem:{cmd_id}`（24h）去重，重复提交不会二次下发。

### 无人机档案

```json
{
  "drone_tag": "drone-3f2a5c1e-8b4d-4a6f-9e2c-1d7b0a9f6e33",
  "name": "东区巡检机",
  "model": "S500",
  "autopilot": "auto",
  "device_tag": "camera-device-001",
  "channel_tag": "camera-channel-001",
  "video_stream": "",
  "notes": "",
  "enabled": true,
  "adapter_id": "adapter-mavlink-1",
  "unique_id": "0123456789abcdef",
  "mavlink_addr": "udpin:10.88.0.2:14540",
  "mavlink_version": 2,
  "mavlink_sysid": 1,
  "mavlink_compid": 1,
  "mavlink_components": { "camera": 100, "gimbal": 154 },
  "signing_link_id": 0,
  "signing_secret": "",
  "signing_allow_unsigned": true
}
```

- `drone_tag`：平台唯一标识，格式 `drone-<uuid4>`。新增档案时留空由服务端生成；一旦创建不可修改（更新时忽略该字段）。REST 路径/查询、前端 key、Redis 键、审计表统一使用它。
- `device_tag` / `channel_tag`：**摄像机域**的业务关联字段，与 `drone_tag` 无关，只用于视频播放链路。

机载链路身份字段：

| 字段 | 说明 |
|---|---|
| `drone_tag` | 平台唯一标识（主键）；新增时留空自动生成，不可修改 |
| `adapter_id` | 该机归属的 adapter；服务端按它把设备分配给对应 adapter。留空 = 未归属，不会被分配 |
| `mavlink_sysid` / `mavlink_compid` | 该机在归属 adapter 链路上的 system/component id（1–255）；`(adapter_id, mavlink_sysid)` 唯一。`mavlink_compid` 是飞控自身的组件 id |
| `mavlink_components` | 各角色（`camera` / `gimbal` 等）的组件 id（1–255）。命令按种类寻址到对应组件（导航类→飞控、`camera`→相机、`gimbal`→云台），未登记的用 MAVLink 标准常量（相机 100、云台 154）。飞控组件 id 用 `mavlink_compid` 登记，**不接受 `autopilot` 键** |
| `unique_id` | 登记的无人机唯一标识（`AUTOPILOT_VERSION.uid`），小写十六进制。登记后 adapter 实测值必须一致，否则该机不被分配、指令下发返回 `409` |
| `mavlink_addr` | 该机的 MAVLink 端点（**隧道内地址**，如 `udpin:10.88.0.2:14540`）。生产禁止 `0.0.0.0`；同一 adapter 下各机端点必须唯一 |
| `mavlink_version` | MAVLink 协议版本：`1` / `2`（默认 `2`）。版本 1 没有签名字段，不能配签名密钥 |
| `signing_secret` | MAVLink 2 消息签名密钥（32 字节 hex）。**留空表示该机不需要签名**；服务端加密存储，接口只返回密文 |
| `signing_link_id` | MAVLink 2 签名链路号（`0`–`2`，默认 `0`）。参与签名哈希，两端必须一致；一条链路可在运行时切换 |
| `signing_allow_unsigned` | 是否放行未签名帧（含 MAVLink 1 帧）。仅在有密钥时生效；混发 v1/v2 的机体必须为 `true` |

> 密钥落库需配置 `DRONE_SIGNING_MASTER_KEY`（64 位十六进制）；未配置时录入签名密钥会被拒绝，
> 服务端不会保存明文密钥。

### 指令

```json
{ "kind": "goto", "params": { "lat": "31.2304", "lon": "121.4737", "alt": "30" } }
```

`kind`：`takeoff` / `land` / `rtl` / `goto` / `gimbal` / `camera`。
飞行指令要求先持有 `flight` 控制权（`require_control = true` 时）；
`goto` 会做围栏预检，命中禁飞区返回 `rejected`。
状态：`sent` → `accepted` / `failed` / `timeout`，service 侧拒单为 `rejected`。

### 围栏

```json
{
  "name": "机场禁飞区",
  "type": "no_fly",
  "shape": "polygon",
  "geojson": "{\"type\":\"Polygon\",\"coordinates\":[[[121.46,31.22],[121.49,31.22],[121.49,31.25],[121.46,31.25],[121.46,31.22]]]}",
  "min_alt": 0,
  "max_alt": 120,
  "drone_tag": "",
  "enabled": true
}
```

`type`：`no_fly`（进入即违规）/ `allowed`（离开即违规）；`shape`：`polygon` / `circle`
（圆形填 `center_lat`、`center_lon`、`radius_m`）。

### 控制权

```json
{ "drone_tag": "drone-3f2a5c1e-8b4d-4a6f-9e2c-1d7b0a9f6e33", "control_type": "flight", "priority": 10, "lease_seconds": 180 }
```

返回 `granted=false` 时表示控制权被更高优先级占用。

### 遥测 WebSocket

```javascript
const ticket = await fetch('/api/v1/drone/ws-ticket', {
  method: 'POST',
  headers: { Authorization: `Bearer ${token}` },
}).then(r => r.json()).then(r => r.data.ticket)

const ws = new WebSocket(`ws://127.0.0.1:8081/ws/drone/events?ticket=${ticket}`)
// 也支持 /ws/drone/telemetry、/alerts、/commands、/control 按类型过滤
ws.onmessage = (e) => {
  const { msg_type, data, timestamp } = JSON.parse(e.data)
  console.log(msg_type, data, timestamp)
}
```

Ticket 一次性，断开重连需重新申请。

---

## 已知问题与注意事项

1. **RBAC 仅覆盖部分业务域**：`CasbinManager::enforce()` 已在 `user` / `role`、`drone`、`vision`、`tour`、`system` 五个对象上生效，越权返回 403；但**设备、通道、流、录像、报警、媒体服务器、监控墙等业务域仍只校验 JWT**，持有合法 access token 即可访问。策略来源是数据库（`CasbinManager::reload_from_db()`），仓库根目录的 `casbin_policy.csv` 只是空占位，不是生效来源。

2. **`/api/v1/devices/{id}` 的路径参数语义不一致**：
   - `GET` / `DELETE` / `play` / `playback` / `config` / `stop` / `start` / `channels` 使用 **device_tag 字符串**
   - `PUT` 与 `PUT /api/v1/devices/{id}/group` 使用 **数字数据库 ID**
   - `GET /api/v1/streams/by-device/{device_id}` 的参数名是 `device_id`，实际也是 **device_tag 字符串**

3. **分页风格三套并存**：多数列表用 `limit`/`offset`，报警用 `page`/`page_size`，录像文件用 `page`/`limit`（且越界返回 400）。详见[分页与筛选约定](#分页与筛选约定)。

4. **Hook 端点响应格式不同**：返回 `{"code": 0, "msg": "ok"}`，`code` 为 `0` 且字段名是 `msg`，不能按统一封装解析。

5. **CORS 未启用**：后端未挂载 `CorsLayer`（虽然 `tower-http` 的 `cors` feature 已在依赖中）。浏览器跨域直连后端会被拦截，开发时依赖前端 Vite 代理（`/api`、`/ws` → `http://localhost:8081`）。

6. **请求链路追踪未生效**：`trace_layer` 计算了耗时与状态码但直接丢弃，`tower-http` 的 `TraceLayer` / `TimeoutLayer` 均未挂载。

7. **WebSocket 语音对讲未鉴权**：`/ws/audio-talk/...` 属于公开路由。

8. **未注册的处理器**：`src/api/http/handlers/` 下已实现但未挂载路由的接口包括设备级 PTZ 全套（`ptz_control`、`ptz_presets` 增删改查、`ptz_status`）、`GET /api/v1/devices/{id}/play-links`、`GET /api/v1/channels/by-device/{device_tag}` 等。

9. **前端字段名与后端已对齐**：`PUT /api/v1/users/{id}/roles` 发送 `{role_ids: [uuid]}`、`PUT /api/v1/roles/{id}/permissions` 发送 `{permission_ids: [uuid]}`、`PUT /api/v1/roles/{id}/parents` 发送 `{parent_role_ids: [uuid]}`，均与后端请求体一致。

10. **无 OpenAPI 描述文件**：仓库中没有 `utoipa` / `paperclip` / `swagger.json`，接口契约仅由 `src/api/http/routes.rs` 的路由表与本文档维护。新增或修改接口时请同步更新本文档。

## 视觉分析（vision）

视觉分析服务的上报/注册/心跳通过共享令牌 `X-Vision-Token` 与平台通信，不参与 JWT 鉴权；查询与转发接口使用平台 JWT，并按 `vision:view` / `vision:manage` 授权。

| 方法 | 路径 | 说明 |
|------|------|------|
| POST | `/api/v1/vision/ingest` | 视觉节点上报指标、检测与事件；事件同时落 `alarms` |
| POST | `/api/v1/vision/nodes` | 视觉节点注册，返回心跳间隔 |
| POST | `/api/v1/vision/nodes/{node_id}/heartbeat` | 节点心跳，返回平台分配的任务清单（M1 为空） |
| GET | `/api/v1/vision/nodes` | 节点列表（JWT + vision:view） |
| GET | `/api/v1/vision/results` | 分析结果查询（JWT + vision:view），支持 `task_id`、`device_tag`、`channel_tag`、`start`、`end`、`limit`、`offset` |
| GET | `/api/v1/vision/servers/{node_id}/health` | 转发健康检查到已注册视觉节点的 `/api/v1/health`（JWT + vision:view） |
| GET | `/api/v1/vision/servers/{node_id}/tasks` | 转发查询该视觉节点的任务列表（JWT + vision:view） |
| POST | `/api/v1/vision/servers/{node_id}/tasks` | 转发提交任务，请求体原样透传（JWT + vision:manage） |
| DELETE | `/api/v1/vision/servers/{node_id}/tasks/{task_id}` | 转发删除该视觉节点的任务（JWT + vision:manage） |

转发路由仅接受注册表中的 `{node_id}` 与 `base_url`，不接受调用方传入的上游地址；`X-Vision-Token` 由节点存储密文解密得到。节点未注册返回 404，密钥未配置或令牌解密失败返回 503，均不会向上游发起未鉴权请求；上游不可达或读取响应体失败返回 502。

上报示例：

```json
{
  "task_id": "t-1",
  "node_id": "node-a",
  "kind": "live",
  "target": { "device_tag": "dev-1", "channel_tag": "ch-1" },
  "ts": "2026-11-28T00:00:00Z",
  "metrics": { "width": 1280, "height": 720, "sharpness": 120.5 },
  "detections": [],
  "events": [{ "type": "vision_motion", "message": "motion 0.5" }]
}
```

`ingest_token` 未配置时，上述三个写入接口一律返回 401。
