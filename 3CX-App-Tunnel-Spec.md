# 3CX App Tunnel 独立接入规范

面向持有分机配置、需要在 macOS 上实现 SIP 客户端的开发者。本文描述仓库 `12e74e0` 的 IPv4 客户端行为。`946ae65` 的提交说明记录了 App Tunnel 实机互通，仓库中的[历史注册报文](examples/3cxsbc/mvp/README.md)来自 SBC 实验。这里的帧示例均为合成数据。

首次运行请按[联调指南](3CX-Integration-Guide.md)准备身份文件。需要独立桥接配置时看 [SBC 规范](3CX-SBC-Interop-Spec.md)。两个适配器共用 [Session](crates/core-transport/src/sbc.rs) 和 [网络运行时](crates/net-runtime/src/lib.rs)。

## 1. 选择模式

| 决策点 | App Tunnel | SBC Tunnel |
|---|---|---|
| 探针入口 | 账户文件加四份 TLS 材料 | 额外指定 `--sbc` |
| 连接端点 | PBXPublicAddr，缺失才用 PBXLocalAddr | TunnelAddr |
| 首包桥接字段 | 常量 `123456` | Bridge 段号 |
| 随机字段的密码输入 | TunnelPass | Bridge 段的 Password |
| 首包尾部 | localhost 和本次 client_id | ProvLink 路径末段的 MD5 十六进制 |
| UDP 挑战标识 | `clnt.<client_id>` | `sbc.<device_id 的八位小写十六进制>` |
| REGISTER 域和本地 Contact 端口 | 选中的 PBX 主机、PBXSipPort | PbxSipIP、LocalSipPort |
| SIP 认证 | 分机 AuthID 和 AuthPass | 同左 |

“独立”指无需 SBC 配置。两种模式都要求部署 TLS 身份。运行时一次只启动一个适配器，连接失败不会切换模式。App 首包中的固定数字不能用分机号替换。

## 2. 从开通信息到 AppTunnelConfig

### 2.1 导入入口

- 桌面端可导入文件或开通链接。扫码得到的链接仍需通过 HTTPS 下载配置。[桌面下载逻辑](crates/net-runtime/src/myphone.rs)的路径检查包括 `/provisioning/`、`/p/`、`/p1/` 或以 `.3cxconfig` 结尾的路径。下载使用系统信任根，限制跨源跳转。
- [core-account 的二维码分类器](crates/core-account/src/qr.rs)有独立的、更窄的匹配规则。排查时先确认入口。CLI 直接读取本地 XML，不接收二维码图片或 URL。
- HTTPS 下载、网页登录和 Tunnel mTLS 各有自己的认证步骤。当前导入逻辑没有从分机二维码生成 `pin.sha256`。本仓库没有证据能确定官方移动端的首次信任机制。

### 2.2 配置字段

[账户解析](crates/core-account/src/lib.rs)先产生 `StagedImport`，随后 `AppTunnelConfig::try_from` 检查独立接入要求。第一步成功时，第二步仍可能缺少字段。

| XML 项 | 当前行为 |
|---|---|
| ConfigVersion、PbxVersion、CryptoVersion | 必填，仅支持 CryptoVersion 为 0 的配置 |
| Extension | 纯数字字符串，保留前导零，不能混入空白 |
| AuthID、AuthPass | 非空，供 SIP Digest 使用 |
| PBXPublicAddr、PBXLocalAddr | 至少一个可用主机名或地址。两者都有时首选公网字段，连接失败不会自动改用内网字段 |
| PBXSipPort | 1–65535，不能拿 TunnelPort 替代 |
| UseTunnel、TunnelPass | 使用隧道时设 UseTunnel 为 1 并提供密码。关闭后导入结果不保留 TunnelPass |
| TunnelPort | App 探针仅在字段缺失时补 5090。显式给 0 或空值会失败。SBC 探针解析账户时不传这个默认值 |
| EXTGUID | App 要求 1–244 字节，仅 ASCII 字母、数字和连字符。保持原始大小写 |
| RegistrationTime | 可选，探针缺省请求 120 秒，实际期限由注册响应决定 |

## 3. 连接与首包

`connect` 选 DNS 结果中第一个 IPv4，TCP 连接超时 10 秒。取已连接 socket 的本机 IPv4，绑定同一出站地址和临时 UDP 端口，UDP 对端与 TCP 一致。UDP 初始化失败时仍可继续控制通道。

TCP 每帧的外头为 `u16le(N) | u16le(!N)`，N 包含四字节标签，不含外头。以下偏移从载荷第一个字节计。`AppYsma::fresh` 每次从系统取得 16 字节随机值，依次用于设备 ID、两个随机输入和 client_id 后缀，每组按小端 u32 解释。

| 偏移（十进制） | 长度 | 值 |
|---|---:|---|
| 0 | 4 | ASCII `YSMA` |
| 4 | 4 | 123456，小端 `40 e2 01 00` |
| 8 | 8 | `random_field(rand1, rand2, ysma_arg(TunnelPass))`，算法和测试向量见 [SBC 规范](3CX-SBC-Interop-Spec.md)第 4、15 节 |
| 16 | 4 | 本次随机 device_id，小端 |
| 20 | 4 | 本机 IPv4 的四个网络序字节 |
| 24 | 8 | `64 00 00 94 00 00 00 00` |
| 32 | 11 | `09`、9 字节 ASCII `localhost`、`00` |
| 43 | 1 | client_id 字节数 L，不含结尾 0 |
| 44 | L | `0-<EXTGUID>_<八位十进制数>`，随机值对 100000000 取余，左侧补零 |
| 44 + L | 1 | `00` |

**长度自检。** 当 EXTGUID 为 `guid-a`、后缀为 `00000007` 时，`0-guid-a_00000007` 长 17，N 为 62，帧头为 `3e 00 c1 ff`，总计 66 字节。SBC 固定 66 字节指的是载荷长度。两者相差一个外头，抓包时要区分。首包在 TLS 前发送，保存时也要遮盖 GUID 和地址。

## 4. 前导、TLS 与激活

```text
客户端                                           PBX
  |---- YSMA, CSR0 01 --------------------------->|
  |<--- LAPK -------------------------------------|
  |<--- [可选的早期 APDU] -------------------------|
  |<--- SSA0 01 ----------------------------------|
  |<=== 原 TCP 连接上的 TLS 1.3 双向认证 ==========>|
  |---- LAPK, AUTH(flags=0) --------------------->|
  |<--- AUTH 及可能的 APDU，次序可变 --------------|
  |<--> UDP 上回送 APDU 并核对回显                 |
  |<==> TLS 内 Sip0 REGISTER、续订与注销           |
```

1. 两个明文请求分别成帧。CSR0 完整字节为 `05 00 fa ff 43 53 52 30 01`。先等 LAPK，再等 SSA0 01，中间允许一个属于本会话的挑战。按帧精确读取，不能把 TLS 记录读进前导缓冲区。
2. 保存早期挑战。`PreludeAccepted` 后在原 socket 上执行 [TLS 验证](crates/net-runtime/src/tls.rs)。需要 pin、链验证和客户端认证。旧版 v1 证书的限定条件见 [SBC 规范](3CX-SBC-Interop-Spec.md)第 6 节。
3. `TlsVerified` 后先尝试发送缓存的 UDP 挑战，再写 TLS 内的 LAPK 和 AUTH。收到 12 字节 AUTH 才进入 Ready。APDU 也可能在此时才到。
4. 挑战载荷由 `APDUclnt.`、本次完整 client_id、`$`、非空十进制计数和一个 NUL 组成。合成例为 `APDUclnt.0-guid-a_00000007$7` 后接 `00` 字节。UDP 原样发送整个载荷，不带 TCP 长度头。逐字节比较回显，包括末尾 NUL。
5. 新挑战会重置激活状态。Ready 后等待激活最多约 3 秒。`UdpActive` 可能早于 Ready，`UdpBlocked` 后仍可注册。空闲 4500 ms 后发 LAPK，收到 PING 在对应通道回 PONG。不要把事件顺序写成只能接受一种排列。

## 5. 分机注册与长期会话

`Sip0` 后紧接完整 SIP 消息。注册 URI 为 `sip:<domain>`，From 和 To 使用 `sip:<Extension>@<domain>`，Contact 使用 `sip:<Extension>@<出站 IPv4>:<PBXSipPort>`。Via 中的 UDP 标记与承载该报文的 TLS 隧道属于不同层次。

- [RegistrationMachine](crates/core-sip/src/registration.rs)为重发生成新 branch 并递增 CSeq。401 与 407 使用各自的认证头。403 或再次挑战触发重新配置。桥接密码、TunnelPass 和网页登录密码均不能替代 AuthPass。
- 200 对应本机绑定且期限为正时进入 Registered。按有效期的 80% 续订。423 的单次调整、多 Contact 选择和注销规则见 SBC 规范第 10 节。
- [桌面连接](crates/softphone-desktop-runtime/src/module/live.rs)使用 [LiveSession](crates/net-runtime/src/session.rs)接收呼叫命令和注册更新。CLI 的短期探测由 [Tunnel::run](crates/net-runtime/src/lib.rs)驱动。注册测试结束后探针主动注销，桌面会话则保持在线。

<a id="media"></a>
## 6. 呼叫与媒体帧

[单通话探针](crates/net-runtime/src/call.rs)处理外呼 INVITE、临时响应、最终应答、ACK 和 BYE。来电探针可接听或拒接。协商成功后从对端 SDP 提取媒体 IPv4 和端口。保持与恢复通过 re-INVITE 更新方向，转接相关信令另见 [call_control.rs](crates/net-runtime/src/call_control.rs)。

TLS 内的 RTP0 结构由 `wrap_tunnel_rtp0` 和 `unwrap_tunnel_rtp0` 定义。下表不含四字节 TCP 外头。

| 载荷偏移 | 长度 | 字段 |
|---|---:|---|
| 0 | 4 | ASCII `RTP0` |
| 4 | 2 | 小端，值为 8 + 完整 RTP 包字节数 R |
| 6 | 2 | 大端，目标媒体端口 |
| 8 | 4 | 目标 IPv4 网络序 |
| 12 | R | 原始 RTP v2 包，含 RTP 头 |

例如 R=172，目标为 `192.0.2.10:4000`，内层长度 180，外层载荷长度 184。包含外头的前 16 字节应为 `b8 00 47 ff 52 54 50 30 b4 00 0f a0 c0 00 02 0a`。解包时先验证外头，再检查内层长度是否恰好等于标签后的实际字节数。避免重复添加 RTP0 标签。

`tx_packets` 是本端发送量，`rx_packets` 是本端接收量。`rx_audible_frames` 或 `MediaAudible` 反映本端接收音频的检测结果。是否真正播放、对端能否听见和 DTMF 是否触发预期动作，需按[联调指南](3CX-Integration-Guide.md)分别验收。

## 7. 回归定位

| 需要确认的行为 | [环回测试](crates/net-runtime/src/loopback.rs) |
|---|---|
| 错误帧头被拒绝，TLS 起始字节未被预读 | `prelude_stops_at_tls_and_rejects_bad_headers` |
| 早到的 APDU 和正常注销 | `app_early_activation_and_logout` |
| 错误 pin、错误签名、失效证书、缺少客户端认证 | `rejects_certificate_errors_before_control` |
| UDP 回显错误时控制通道仍能注销 | `invalid_udp_echo_preserves_control_and_stop_logs_out` |
| 长连接对话与本地 Contact 注销 | `live_session_duplex_dialog_and_contact_logout` |

这些测试使用临时证书和本地对端。真机验收记录应另附 PBX 版本、网络、适配器、关键事件与两端听感。
