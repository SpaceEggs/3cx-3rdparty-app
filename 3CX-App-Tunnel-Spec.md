# 3CX App Tunnel 独立接入规范

App Tunnel 使用分机配置中的隧道身份与 PBX 建立连接。下文按 IPv4、TLS 1.3、Sip0 和 RTP0 的报文顺序说明字段、验证条件和状态变化。示例数据均为合成值。

两种隧道共用帧头、TLS 和 SIP 事务规则。桥接身份详见 [SBC 规范](3CX-SBC-Interop-Spec.md)，跨阶段问题见[联调指南](3CX-Integration-Guide.md)。

## 1. 选择模式

| 决策点 | App Tunnel | SBC Tunnel |
|---|---|---|
| 身份来源 | 分机配置 | 独立 Bridge 配置与分机凭据 |
| 连接端点 | PBXPublicAddr，缺失才用 PBXLocalAddr | TunnelAddr |
| 首包桥接字段 | 常量 `123456` | Bridge 段号 |
| 随机字段的密码输入 | TunnelPass | Bridge 段的 Password |
| 首包尾部 | localhost 和本次 client_id | ProvLink 路径末段的 MD5 十六进制 |
| UDP 挑战标识 | `clnt.<client_id>` | `sbc.<device_id 的八位小写十六进制>` |
| REGISTER 域和本地 Contact 端口 | 选中的 PBX 主机、PBXSipPort | PbxSipIP、LocalSipPort |
| SIP 认证 | 分机 AuthID 和 AuthPass | 同左 |

“独立”指无需 SBC 配置。两种模式都要求部署 TLS 身份。一次连接只使用一种隧道身份，失败后不可混用另一种首包。App 首包中的固定数字不能用分机号替换。

## 2. 开通与隧道身份

### 2.1 分机配置的来源

分机配置可由 `.3cxconfig` 文件提供，也可以通过二维码中的 HTTPS 开通链接取得。已见的链接路径形式包括 `/provisioning/`、`/p/`、`/p1/` 和以 `.3cxconfig` 结尾的路径。下载时验证 HTTPS 服务端身份，限制跨源跳转，避免开通令牌泄露。

HTTPS 下载、网页登录和 Tunnel mTLS 的认证对象不同。已核对的分机配置未提供可信 Tunnel 叶证书指纹。指纹来源与校验步骤见[证书信任](3CX-Integration-Guide.md#trust)。

### 2.2 配置字段

分两步检查。先验证 XML 中的分机身份和 PBX 地址，再核对 App Tunnel 所需的 EXTGUID、TunnelPass 与端口。分机认证字段齐全时，仍有可能缺少隧道身份。

| XML 项 | 字段约束 |
|---|---|
| ConfigVersion、PbxVersion、CryptoVersion | 必填，仅支持 CryptoVersion 为 0 的配置 |
| Extension | 纯数字字符串，保留前导零，不能混入空白 |
| AuthID、AuthPass | 非空，供 SIP Digest 使用 |
| PBXPublicAddr、PBXLocalAddr | 至少一个可用主机名或地址。两者都有时首选公网字段，连接失败不会自动改用内网字段 |
| PBXSipPort | 1–65535，不能拿 TunnelPort 替代 |
| UseTunnel、TunnelPass | 使用隧道时设 UseTunnel 为 1 并提供密码。关闭时不能建立 App Tunnel |
| TunnelPort | App 模式仅在字段缺失时采用 5090。显式给 0 或空值无效。SBC 模式从 Bridge 配置读取端口 |
| EXTGUID | App 要求 1–244 字节，仅 ASCII 字母、数字和连字符。保持原始大小写 |
| RegistrationTime | 可选，缺省请求 120 秒，实际期限由注册响应决定 |

## 3. 连接与首包

参考连接策略选取 DNS 返回的第一个 IPv4，TCP 连接超时设为 10 秒。取已连接 socket 的本机 IPv4，绑定同一出站地址和临时 UDP 端口，UDP 对端与 TCP 一致。UDP 初始化失败时仍可继续控制通道。

TCP 每帧的外层帧头为 `u16le(N) | u16le(!N)`，N 包含四字节标签，不含外层帧头。以下偏移从载荷第一个字节计。每次连接生成 16 字节随机值，依次用于设备 ID、两个随机输入和 client_id 后缀，每组按小端 u32 解释。

| 偏移（十进制） | 长度 | 值 |
|---|---:|---|
| 0 | 4 | ASCII `YSMA` |
| 4 | 4 | 123456，小端 `40 e2 01 00` |
| 8 | 8 | 由两个随机数和 `ysma_arg(TunnelPass)` 组合生成，算法和测试向量见 [SBC 规范](3CX-SBC-Interop-Spec.md)第 4、15 节 |
| 16 | 4 | 本次随机 device_id，小端 |
| 20 | 4 | 本机 IPv4 的四个网络序字节 |
| 24 | 8 | `64 00 00 94 00 00 00 00` |
| 32 | 11 | `09`、9 字节 ASCII `localhost`、`00` |
| 43 | 1 | client_id 字节数 L，不含结尾 0 |
| 44 | L | `0-<EXTGUID>_<八位十进制数>`，随机值对 100000000 取余，左侧补零 |
| 44 + L | 1 | `00` |

**长度自检。** 当 EXTGUID 为 `guid-a`、后缀为 `00000007` 时，`0-guid-a_00000007` 长 17，N 为 62，帧头为 `3e 00 c1 ff`，总计 66 字节。SBC 固定 66 字节指的是载荷长度。两者相差一个外层帧头，抓包时要区分。首包在 TLS 前发送，保存时也要遮盖 GUID 和地址。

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
2. 保存早期挑战。收到 SSA0 01 后在原 TCP 连接上执行 TLS 握手。需要 pin、链验证和客户端认证。旧版 v1 证书的限定条件见 [SBC 规范](3CX-SBC-Interop-Spec.md)第 6 节。
3. TLS 双向认证完成后先尝试发送缓存的 UDP 挑战，再写 TLS 内的 LAPK 和 AUTH。收到 12 字节 AUTH 才进入 Ready。APDU 也可能在此时才到。
4. 挑战载荷由 `APDUclnt.`、本次完整 client_id、`$`、非空十进制计数和一个 NUL 组成。合成例为 `APDUclnt.0-guid-a_00000007$7` 后接 `00` 字节。UDP 原样发送整个载荷，不带 TCP 长度头。逐字节比较回显，包括末尾 NUL。
5. 新挑战会重置激活状态。Ready 后等待激活最多约 3 秒。`UdpActive` 可能早于 Ready，`UdpBlocked` 后仍可注册。空闲 4500 ms 后发 LAPK，收到 PING 在对应通道回 PONG。不要把事件顺序写成只能接受一种排列。

## 5. 分机注册与长期会话

`Sip0` 后紧接完整 SIP 消息。注册 URI 为 `sip:<domain>`，From 和 To 使用 `sip:<Extension>@<domain>`，Contact 使用 `sip:<Extension>@<出站 IPv4>:<PBXSipPort>`。Via 中的 UDP 标记与承载该报文的 TLS 隧道属于不同层次。

- 收到认证挑战后，下一次 REGISTER 使用新 branch 并递增 CSeq。401 与 407 使用各自的认证头。403 或再次挑战触发重新配置。桥接密码、TunnelPass 和网页登录密码均不能替代 AuthPass。
- 200 对应本机绑定且期限为正时进入 Registered。按有效期的 80% 续订。423 的单次调整、多 Contact 选择和注销规则见 SBC 规范第 10 节。
- 长期会话在处理来电和媒体时仍需维护注册期限和隧道保活。退出时将本机 Contact 的有效期设为 0，等待对应 REGISTER 的最终响应。

<a id="media"></a>
## 6. 呼叫与媒体帧

外呼时发送 INVITE，区分 180 振铃、183 会话进度和最终应答。收到成功应答后发送 ACK。来电时可发送 100、180，再以 200 接听或用 486、603 拒接。已建立的对话通过 BYE 结束。

从协商后的 SDP 中取得媒体 IPv4 和端口。会话级连接地址可由媒体级地址覆盖。保持与恢复使用 re-INVITE 更新媒体方向，新的协商结果生效后重新核对目的地址、端口和方向。

TLS 内的 RTP0 载荷包含标签、地址头和完整 RTP 包。下列偏移不含四字节外层帧头。

| 载荷偏移 | 长度 | 字段 |
|---|---:|---|
| 0 | 4 | ASCII `RTP0` |
| 4 | 2 | 小端，值为 8 + 完整 RTP 包字节数 R |
| 6 | 2 | 大端，目标媒体端口 |
| 8 | 4 | 目标 IPv4 网络序 |
| 12 | R | 原始 RTP v2 包，含 RTP 头 |

例如 R=172，目标为 `192.0.2.10:4000`，内层长度 180，外层载荷长度 184。包含外层帧头的前 16 字节应为 `b8 00 47 ff 52 54 50 30 b4 00 0f a0 c0 00 02 0a`。解包时先验证外层帧头，再检查内层长度是否恰好等于标签后的实际字节数。避免重复添加 RTP0 标签。

应分别记录发送包数、接收包数、丢包、抖动和解码后有声帧数。是否真正播放、对端能否听见和 DTMF 是否触发预期动作，需按[联调指南](3CX-Integration-Guide.md)分别验收。

## 7. 异常报文与状态处理

| 输入或事件 | 预期处理 |
|---|---|
| 长度与反码不匹配、载荷不足四字节 | 停止解析，关闭当前连接 |
| LAPK 后收到匹配的早期 APDU | 缓存挑战，继续等待 SSA0，不预读 TLS 字节 |
| APDU 的 client_id 不属于本次连接或缺少 NUL | 拒绝挑战，不能以其激活 UDP |
| 叶证书指纹、签名或有效期校验失败 | 终止握手，不发送 TLS 内的隧道控制帧 |
| UDP 回显不匹配 | 保持未激活状态，控制通道独立处理 |
| RTP0 内层声明长度与实际长度不一致 | 丢弃该媒体帧，不交给 RTP 解码 |
| 续订未确认且原有效期已过 | 清除在线状态，重新建立有效绑定 |
