# 3CX SBC 隧道协议规范

本文描述 SBC 20.0.176 与 PBX 20.0.10.1785 互通实验中的配置、帧格式和信令流程。构建字、端口及定时器取值需按目标版本复核。

有独立 Bridge 配置和分机凭据时使用 SBC Tunnel。仅有分机配置时参阅 [App Tunnel 规范](3CX-App-Tunnel-Spec.md)。两者共用帧头、TLS 和 SIP 状态机，首包身份和 UDP 挑战不能混用。

[历史实验记录](examples/3cxsbc/mvp/README.md)包含 SBC 注册、认证失败和注销。早期实验未验证服务端证书。可信指纹的来源和逐阶段判读见[联调指南](3CX-Integration-Guide.md)。

> **证据等级**　**实测验证**指有 PBX 通信记录的行为。**静态确认**指客户端样本 `20.0.1284.0` 可见的参数或分支。**互通实现**指本文采用的报文构造与处理策略。**待验证**指仍需运行记录确认的行为。未单独标注的规则按**互通实现**理解。

**静态确认**　客户端样本展示的是分机线路配置。它可以佐证隧道密码和 SIP 密码分开传递。样本还提供了主通道帧、UDP 和媒体处理分支的静态证据。它们不能替代独立 SBC 的通信记录。下列 SBC 结论按各自证据判读。

| 证据等级 | 证据与范围 |
|---|---|
| 实测验证 | [01](examples/3cxsbc/mvp/logs/01-prelude-tls-auth.log.txt)记录前导、TLS 协商和 AUTH，[02](examples/3cxsbc/mvp/logs/02-udp-activation.log.txt)记录 APDU 回显 |
| 实测验证 | [03](examples/3cxsbc/mvp/logs/03-register-403.log.txt)与[04](examples/3cxsbc/mvp/logs/04-register-200ok.log.txt)分别记录 SIP 认证失败和成功，[05](examples/3cxsbc/mvp/logs/05-unregister-200ok.log.txt)记录独立注销 |
| 互通实现 | 第 3–5 节的逐字节构造、第 6 节的证书策略、第 9 节的 TLS 媒体封装及第 15–16 节的测试向量和常量 |
| 待验证 | 其他版本对构建字和定时器的要求、官方隧道首次信任方式、实际通话采用的媒体路径 |

完整的[协议差异对照表](3CX-App-Tunnel-Spec.md#comparison)按来源区分 App 样本、App 互通实现和 SBC 实验。下表区分两类传输的封装边界。

| 承载 | 帧起点 | 长度含义 | 证据等级 |
|---|---|---|---|
| 主通道 TCP 或 TLS 解密后的字节流 | 长度、反码、四字节标签、消息体 | N 为标签与消息体长度之和，整帧为 N+4 | 静态确认、互通实现 |
| UDP 数据报 | 四字节标签、消息体 | 由数据报边界确定，不带主通道四字节帧头 | 静态确认。SBC 实测验证限于 APDU 回显 |

## 1. 系统组成与端点

```text
+-------------+        TCP/5090 (prelude -> TLS1.3)        +-------------+
|   SBC 客户端 | -----------------------------------------> |   3CX PBX   |
|             | <----------------------------------------- |             |
|             |        UDP/5090 (APDU 激活)                |             |
+-------------+ <----------------------------------------> +-------------+
        |  HTTPS/5001 拉取配置
        v
   provisioning 服务
```

| 项 | 取值 |
|---|---|
| 控制通道 | TCP，按 TunnelPort，常见 `5090` |
| 媒体/认证通道 | UDP，同一 IPv4 和 TunnelPort，用于 APDU。本节所述通话媒体走 TLS |
| 配置下发 | `ProvLink`（HTTPS，PBX 的 provisioning 端口，示例 `5001`） |
| 隧道内 SIP | `Sip0` 载荷（标准 SIP 文本） |
| TLS | 1.3，双向证书 |
| 传输编码 | 4 字节帧头（见第 3 节） |

---

## 2. 输入参数

隧道身份、证书材料和分机身份分别使用以下输入。

```text
PROV_URL         例: https://<pbx-host>:5001/sbc/<token>
SBC_CERT_PEM     SBC 客户端证书（叶子）
SBC_KEY_PEM      SBC 客户端私钥
SBC_CA_PEM       SBC 客户端证书链的签发 CA（随客户端叶证书组成 chain.pem）
SERVER_CA_PEM    Tunnel 服务端信任锚（ca.pem）
SERVER_PIN       可选，经独立确认的服务端叶证书 SHA-256（pin.sha256）
EXT_NUMBER       分机号码（例: 1004）
EXT_AUTH_ID      分机“身份验证 ID”（Digest username，注意不等于分机号）
EXT_PASSWORD     分机“身份验证密码”
```

从 `PROV_URL` 拉取的配置中读取：

| 配置键 | 用途 |
|---|---|
| `[Bridge/<ID>]` 段名 | `bridge_id`（整数） |
| `ID` | 同上，用于首包 |
| `Password` | 隧道密码，用于 `ysma_arg` 派生 |
| `TunnelAddr` / `TunnelPort` | 隧道目标，显式填写端口，常见 5090 |
| `SecurityMode` | `1` 表示要求 TLS |
| `PbxSipIP` / `PbxSipPort` | SIP 域与端口 |
| `LocalSipPort` | 本地 Contact 使用的端口，必须提供 |
| `ProvLink` | 其路径末段即 `provisioning token` |

### 2.1 同名字段的作用域

| 参数 | SBC 互通实现 | 分机线路的静态确认 |
|---|---|---|
| `ProvLink` | Bridge 开通 URL 的末段参与首包构造 | 分机重新下发地址，与 `ProvLinkExternal` 组成候选集合 |
| 隧道密码 | Bridge 的 `Password` | `TunnelPass` 传给线路的隧道密码参数 |
| SIP 认证 | 分机 AuthID、AuthPass | 线路单独接收认证用户名和密码 |
| 远端端点 | `TunnelAddr` 与 `TunnelPort` | 去重后的内外网 PBX 地址分别与 `TunnelPort` 配对 |
| 本地 SIP 端口 | 使用 `LocalSipPort` 构造 Contact | 样本中语音引擎的本地 SIP 端口设为 5060，无法仅凭该值确定线上 Contact |

分机开通链接不能代替 Bridge 配置。分机侧的候选地址和 `EXTGUID` 也不能推导出桥接段号。两种身份的完整对照见 [App Tunnel 第 2 节](3CX-App-Tunnel-Spec.md)。

### 2.2 Bridge 配置约束

通过可信渠道取得 UTF-8 配置。以下解析约束限定文件最多 1 MiB，不能有 NUL。下面是仅供检查字段的合成示例。

```ini
LocalSipPort=5060
ProvLink=https://pbx.invalid/sbc/example-token
[Bridge/42]
ID=42
Password=example-only
TunnelAddr=pbx.invalid
TunnelPort=5090
SecurityMode=1
PbxSipIP=pbx.invalid
PbxSipPort=5060
# End of 3CX SBC config file
```

- 仅允许一个 `[Bridge/<无符号32位整数>]`，`ID` 必须与段名一致。仅 `LocalSipPort` 和 `ProvLink` 可以从段外读取。已收集字段不能重名。
- 端口取 1–65535，`SecurityMode` 只接受 `1`。解析器去除值中 `#` 起的注释并去首尾空白，不负责去引号。末行标记必须完整且唯一。
- `ProvLink` 必须是无用户信息的 HTTPS URL，最后一个路径段不能为空。计算 token 摘要时不包含查询串。不要在日志中记录 URL 或 token 摘要。
- `PbxSipIP` 提供注册域，出站 IPv4 和 `LocalSipPort` 组成 Contact。`PbxSipPort` 标识 PBX 的 SIP 端口，不能替代 `LocalSipPort`。分机认证信息另从账户文件读取。

---

## 3. 通用帧格式

TCP 上的明文 prelude 与 TLS 内的应用帧使用同一外层，UDP APDU 不带该头：

```text
offset  size  meaning
0x00    2     payload_len           (uint16, little-endian)
0x02    2     payload_len 的按位取反 (uint16, little-endian)
0x04    N     payload
```

接收时先读足 4 字节，将低两字节解为长度 N，高两字节解为反码 M。要求 `N XOR M = 0xffff` 且 N 至少为 4。通过后精确读取 N 字节，剩余数据留给下一帧或后续 TLS 握手。

`payload` 的前 4 字节是消息类型（ASCII 标签），其后是消息体。TCP 读操作可能只返回半帧，也可能返回多帧。先验证长度及反码，再读足载荷。本互通方案将前导载荷限制为 4–512 字节，TLS 流解码器允许的最大载荷为 65535 字节。

---

## 4. 连接首包（YSMA）

### 4.1 帧内容

首包为**明文**，payload 固定 66 字节：

| 偏移 | 长度 | 内容 |
|---|---|---|
| 0x00 | 4 | `"YSMA"` |
| 0x04 | 4 | `bridge_id`（uint32 LE） |
| 0x08 | 8 | 随机字段（见 4.3） |
| 0x10 | 4 | `device_id`（uint32 LE，见 4.4） |
| 0x14 | 4 | 本机 IPv4（4 字节网络序） |
| 0x18 | 8 | 构建/能力字（见 4.4） |
| 0x20 | 1 | 固定 `0x20`（后续 token 长度） |
| 0x21 | 32 | `md5(PROV_TOKEN)` 的 ASCII 十六进制（小写） |
| 0x41 | 1 | `0x00` |

`PROV_TOKEN` = `ProvLink` 路径最后一段（例：`https://host:5001/sbc/<token>` → `<token>`）。

### 4.2 密码派生值 `ysma_arg`

隧道密码先经固定表派生为 32 位值，参与随机字段构造：

1. 初始化四个状态字节，依次为 `b8 2e 09 2c`。
2. 按 UTF-8 顺序取密码的每个字节 b。对四个状态字节分别执行 `s[i] ← T[s[i] XOR b]`，索引从 0 开始。
3. 处理完全部字节后，将四个状态字节按小端组合成无符号 32 位整数，首字节为最低有效字节。

`T` 为 256 字节常量表（附录 A）。测试向量见第 15 节。

### 4.3 8 字节随机字段

输入两个 32 位随机数 `rand1`、`rand2`（每次连接新生成）与 `ysma_arg`：

以下位号从 0 开始，最低有效位为第 0 位。popcount 表示二进制中值为 1 的位数。所有字节运算保留低 8 位。

1. 取 `low = (rand1 >> 2) AND 0xff`，`selector = (rand2 >> 4) AND 7`。
2. 取 `mix = ((popcount(ysma_arg) << 3) OR (popcount(low) AND 7)) AND 0xff`。
3. 将 `low、mix、NOT mix、NOT low` 四个字节按小端组合，再与 `ysma_arg` 异或得到 32 位 `mixed`。
4. 将 64 位输出初始化为 `0x0000804000001001`。按下表将三个输入逐位写入。对于宽度 W 的输入，从最高位向最低位枚举 i=0 到 W−1。若第 W−1−i 位为 1，则将输出的第 `表[selector × W + i]` 位置 1。零位不清除已写入的位。

| 输入 | W | 表 |
|---|---:|---|
| mixed | 32 | BIG |
| mix | 8 | SMALL_B |
| low | 8 | SMALL_A |

5. 根据 selector 的第 0、1、2 位分别选择下表中的输出位并置 1。若 selector 中 1 的个数为奇数，再将输出第 63 位置 1。
6. 将最终 64 位值按小端写为 8 个字节。

| selector 位号 | 值为 0 时置位 | 值为 1 时置位 |
|---|---:|---:|
| 0 | 39 | 20 |
| 1 | 52 | 45 |
| 2 | 16 | 10 |

`SMALL_A`/`SMALL_B`/`BIG` 见附录 A。

### 4.4 两个易错字段

**`device_id`**：32 位，客户端自选。PBX 用它标识隧道实例（后续 `tnlid=sbc.<device_id>`、`APDU` 令牌都会引用它）。
每次连接尝试使用新的随机值。

**待验证**　历史实验曾在复用标识时观察到 LAPK 后断开，现有摘录无法单独判定原因。

**构建/能力字**：8 字节。已知取值：

| 值（hex，按内存顺序） | 说明 |
|---|---|
| `64 00 00 94 00 00 00 00` | 互通实现采用的构建字 |
| `B0 00 00 94 00 00 00 00` | 历史样本中的另一取值。是否会单独导致 LAPK 后断开待验证 |

**互通实现**　首包使用第一行的构建字，SIP User-Agent 中的版本字符串与该字段独立。

### 4.5 首包长度校验

固定字段共 32 字节，后接 1 字节摘要长度、32 字节 ASCII 摘要和 1 字节 NUL。载荷长度为 66，反码为 `0xffbd`，线上前八字节为 `42 00 bd ff 59 53 4d 41`。总帧长 70 字节。不要将 16 字节二进制摘要直接写入 ASCII 字段。

---

## 5. Prelude 交换（明文）

**实测验证**　[01 的 L7–L11](examples/3cxsbc/mvp/logs/01-prelude-tls-auth.log.txt)记录了下列标签顺序。十六进制列按互通实现展开。App 样本另有收到 APDU 才请求切换的分支，不能将本表的顺序推广到所有连接。

| 步骤 | 方向 | 帧（hex） | 说明 |
|---|---|---|---|
| 1 | C→S | YSMA | 见第 4 节 |
| 2 | C→S | `05 00 fa ff 43 53 52 30 01` | `"CSR0"`，请求进入加密模式 |
| 3 | S→C | `04 00 fb ff 4c 41 50 4b` | `"LAPK"`（保活/确认） |
| 4 | S→C | `05 00 fa ff 53 53 41 30 01` | `"SSA0"` + `0x01`（同意 TLS） |

判定：

- 收到 `LAPK` 后允许插入一次匹配本会话的 `APDU`。保存挑战，仍须等 `SSA0\x01`。在该帧边界立即切换到原 socket 上的 TLS，避免多读握手数据。
- 若在 `LAPK` 后直接 EOF，检查 `device_id` 是否复用、构建字是否被接受（见 4.4、第 12 节）。
- 若收到其它载荷：关闭连接并重来。

---

## 6. TLS 通道

**实测验证**　[01 的 L11](examples/3cxsbc/mvp/logs/01-prelude-tls-auth.log.txt)记录 TLS 1.3 和协商套件。该次实验没有执行服务端证书验证。

**静态确认**　App 样本的隧道初始化加载内置 CA、客户端证书和匹配的身份材料。将两张公开证书分别与历史 SBC 实验所用的 CA 和客户端证书做离线摘要比对，两项均相符。比对范围仅限这两份样本，未公开证书内容、摘要或私钥。

**待验证**　上述结果没有涉及服务端叶证书，无法据此推断服务端 pin 相同、所有版本共用身份或证书校验失败时的处置。第 6.1、6.2 节描述互通实现的信任策略，详见[证书判读](3CX-Integration-Guide.md#trust)。

### 6.1 从前导升级到 mTLS

在同一 TCP 连接上进入 TLS 1.3。历史协商套件为 `TLS_AES_256_GCM_SHA384`。直接向 5090 发送普通 TLS ClientHello 会跳过第 5 节。以 `TunnelAddr` 为目标身份。使用 DNS 名称时可发送 SNI，此路径未指定 ALPN。握手超时后关闭连接，不能降级到明文。

下表给出证书材料的常用文件名。文件名本身不在线上传输。

| 文件 | 读取与校验 |
|---|---|
| `ca.pem` | 至少一个独立核验的服务端信任锚 |
| `chain.pem` | 客户端叶证书在前，随后是签发链。该互通组合使用至少两张证书 |
| `key.pem` | 与客户端叶证书配对、可被密钥提供方加载的 PEM 私钥 |
| `pin.sha256` | 可选。完整服务端叶证书 DER 的 SHA-256，去首尾空白后恰好 64 个十六进制字符 |

服务端必须请求客户端身份。`TlsVerified` 表示握手和本地身份检查完成，隧道仍要收到 `AUTH` 才能进入 `Ready`。

### 6.2 服务端身份和旧证书

1. 若已配置 pin，比较服务端叶证书完整 DER 的 SHA-256。不匹配立即失败。无论是否配置 pin，均拒绝将本机客户端公钥用作服务端身份。
2. 调用标准 WebPKI 验证器检查证书链、时间和服务器名称。普通证书名称错误不能仅凭 pin 放行。
3. 标准证书验证失败时，兼容路径只接受严格解析的 X.509 v1 叶证书，无扩展和唯一 ID，并校验签名算法标识。要求部署的信任锚直接签发该叶证书，签发者名称相符，双方均在有效期内，非 v1 签发证书须具备 CA 资格，存在 KeyUsage 时须允许签发证书，并验证证书签名。该分支不校验主机名。缺少 pin 时无法独立确认具体 PBX 身份，建议保留已有可信指纹。
4. TLS 1.3 的握手签名仍须验证。旧证书适配不允许未知根、过期证书或错误的握手签名。

[首次部署与轮换](3CX-Integration-Guide.md#trust)说明如何取得和复核指纹。早期实验日志中的 `TLS OK` 仅表示协商成功，不能用作本节的验证证据。

---

## 7. 隧道建立后的控制消息

### 7.1 立即发送

```text
C→S  "LAPK"                                  （保活）
C→S  "AUTH" + uint64 LE flags                 （flags & 1 = 支持 SRTP）
```

**互通实现**　在 TLS 内复用 RTP0 时发送 flags=0，完整帧为 `0c 00 f3 ff 41 55 54 48 00 00 00 00 00 00 00 00`。历史实验客户端发送 flags=1。收到 12 字节 `AUTH` 后保存对端能力位并转入 `Ready`。对端 bit 0 仅表示其声明的能力，实际媒体承载方式需要从媒体帧确认。

### 7.2 APDU 与 UDP 通道

服务端可在前导阶段或 TLS 控制帧中下发挑战：

```text
payload = "APDU" + "sbc.<device_id 的 8 位小写hex>$<n>" + 0x00
```

`n` 必须是非空 ASCII 十进制数字串。检查本次 device_id、分隔符和末尾 NUL，保留原始字节。客户端动作：

1. UDP 对端使用 TCP 已选中的 IPv4 和 TunnelPort。
2. 把收到的 **整个 payload 原样** 作为 UDP 数据报发出；
3. 等待回显：必须与发出的 payload 逐字节相同；
4. 收到正确回显记 `UdpActive`。进入 Ready 后激活等待窗口为 3 秒，超时记 `UdpBlocked`，仍尝试注册。错误回显不能作为激活成功。

**实测验证**　[02 的 L14–L17](examples/3cxsbc/mvp/logs/02-udp-activation.log.txt)显示 APDU 及其 UDP 回显先于 AUTH 到达。

**互通实现**　UDP 回显和 AUTH 分别更新状态。只有收到有效 AUTH 才会进入 Ready。

### 7.3 保活

- **互通实现**　空闲 4500 ms 后发送 LAPK。TLS 或 UDP 收到 `PING` 时在对应通道返回四字节 `PONG`。
- **静态确认**　App 样本主通道存在约 10 秒空闲发送 LAPK、约 30 秒未获响应标记连接异常的分支。这是客户端计时，不代表 PBX 的断开阈值。
- **待验证**　历史观察的空闲断开时间约为 15 秒，不能作为所有 PBX 的固定超时。

---

<a id="control-tags"></a>
## 8. 消息类型

### 8.1 按线上标签识别

方向以客户端为 C、PBX 为 S。下表默认描述 SBC 互通实现，App 样本中的差异另标。

| 类型（4 字节） | 方向 | 说明 |
|---|---|---|
| `YSMA` | C→S | 首包（明文） |
| `CSR0` | C→S | 请求加密（明文） |
| `SSA0` | S→C | 同意加密，带 1 字节模式（1=TLS） |
| `AUTH` | 双向 | 标签加 8 字节模式值。App 样本有媒体安全协商分支，见第 8.2 节 |
| `LAPK` | 双向 | 保活 |
| `APDU` | 双向 | 主通道下发标识、UDP 探测与回显。App 样本还可在主通道回送状态确认 |
| `PING` | S→C | TLS 或 UDP 保活 |
| `Sip0` | 双向 | 标准 SIP 文本 |
| `RTP0` | 双向 | 互通实现使用 TLS 内带地址头的 RTP，App 样本还存在 UDP 路径 |
| `SRTP` | 双向 | 静态确认有受保护媒体的处理路径，具体协商结果待验证 |
| `SALT` | S→C | 静态确认接收侧有更新双向媒体保护状态的处理分支 |
| `CONF` / `UPDT` | S→C | 配置下发 / 升级指令（控制面客户端可忽略并记录） |

---

### 8.2 样本中的控制消息

**静态确认**　内部日志名可能与线上字节不同。按标签的原始大小写识别，尤其要保留 `Sip0` 的小写字母和末尾数字 0。

| 线上标签 | 日志名 | 判读 |
|---|---|---|
| `AUTH` | `AUTO` | 启用媒体安全模式时可发出提议，不能用作 REGISTER 成功标志 |
| `APDU` | `UDPA` | 主通道提议或确认，UDP 探测及回显 |
| `LAPK` | `KPAL` | 主通道保活 |
| `CSR0`、`SSA0` | `CSR`、`SSA` | 安全切换请求和确认 |
| `Sip0`、`RTP0` | `SIP`、`RTP` | 信令和媒体数据 |
| `MSC0`、`PLBK`、`DROP` | `MSC`、`LPBK`、`DROP` | 可识别对应标签。收到 DROP 时可见通知记录，是否立即关闭连接待验证 |

**静态确认**　`SALT` 的接收分支以已有媒体安全会话为前提。按标签之后的消息体起算，先读取两个 8 字节字段，再读取 4 字节上下文。该路径将上下文交给 TLS 会话的密钥导出机制，随后分别更新两个媒体方向。前 20 字节是该分支读取的范围，不能由此断定消息体恒为 20 字节。

**待验证**　两个 8 字节字段的协议含义、更新周期和具体会话是否完成更新仍需实测。仅记录更新事件、消息长度与方向，不记录上下文、会话标识或密钥材料。

## 9. 媒体与控制通道

**静态确认**　分机语音引擎包含 SIP、Tunnel、ICE、STUN 和 SRTP 相关组件。组件存在只能说明可见的能力范围。

**互通实现**　本方案在两种隧道中共用下述媒体格式。`RTP0` 作为应用帧在 TLS 内复用，标签与 RTP 包之间还有 8 字节地址头。具体长度、字节序和示例见 [App Tunnel 媒体格式](3CX-App-Tunnel-Spec.md#media)。

**静态确认**　App 样本将 `Sip0` 留在主通道，媒体发送还受 UDP 活跃状态和媒体安全协商状态影响。详见[媒体选路顺序](3CX-App-Tunnel-Spec.md#routing)。

**待验证**　现有 SBC 注册记录没有呼叫媒体，不能据此证明 SBC 采用上述发送优先级。UDP 回显、AUTH 和 SALT 分别对应不同事件，均不能替代双向人声验收。

---

## 10. 隧道内 SIP 与分机注册

### 10.1 封装

```text
Sip0 + <完整 SIP 消息字节>
```

去掉前 4 字节即得到标准 SIP，可直接交给任意 SIP 解析器。

### 10.2 REGISTER 流程

1. 发送 `REGISTER sip:<PBX域名> SIP/2.0`：

```text
Via: SIP/2.0/UDP <本地IP>:<本地端口>;branch=z9hG4bK-<随机>
Max-Forwards: 70
From: <sip:<EXT_NUMBER>@<PBX域名>>;tag=<随机>
To: <sip:<EXT_NUMBER>@<PBX域名>>
Call-ID: <随机>
CSeq: 1 REGISTER
Contact: <sip:<EXT_NUMBER>@<本地IP>:<本地端口>>;expires=120
Expires: 120
User-Agent: <客户端标识>
Content-Length: 0
```

2. 收到 `407 Proxy Authentication Required`，读取 `Proxy-Authenticate` 中的 `realm`、`nonce`（算法 MD5）。
3. 用 **`EXT_AUTH_ID`**（不是分机号）计算 Digest：

以下 H 表示 MD5 输出的小写十六进制文本，冒号为实际分隔符。URI 必须与本次请求行一致。

```text
HA1 = H(EXT_AUTH_ID ":" realm ":" EXT_PASSWORD)
HA2 = H("REGISTER:" URI)
无 qop        response = H(HA1 ":" nonce ":" HA2)
qop 为 auth   response = H(HA1 ":" nonce ":" nc ":" cnonce ":auth:" HA2)
```

选择 `qop=auth` 时，认证头还要携带 qop、八位十六进制 nonce 计数 nc 和客户端随机值 cnonce。以下头部示例使用无 qop 的挑战。

4. 发送第二个 REGISTER：`CSeq: 2`、新 branch、增加

```text
Proxy-Authorization: Digest username="<EXT_AUTH_ID>", realm="<realm>", nonce="<nonce>", uri="sip:<domain>", response="<response>", algorithm=MD5
```

5. 期望 `200 OK`，`Contact` 带 `expires=<n>`。

### 10.3 注册后的消息

- `NOTIFY`（`Event: message-summary` 等）：回复 `200 OK`（否则服务端会重传）。
- `OPTIONS`：回复 `200 OK`。

### 10.4 注销

发送指向本机 Contact 的 REGISTER，有效期设为 0。历史实验的 200 未带 Contact。多设备部署仍可能返回其他 Contact，当前注册状态机在匹配的注销事务收到 200 后进入 Offline。另查 PBX 绑定表，确认只删除本机绑定。

#### 10.4.1 续订和异常响应

- 首次注册请求使用 `RegistrationTime` 指定的秒数，缺省 120。以响应中本机 Contact 的 expires 为准，缺少该参数或整份响应没有 Contact 时读取 Expires。存在 Contact 却没有匹配项时返回错误。有效期为 0 视为过期。
- 续订点为确认时间加有效期的 80%。423 只有在 Min-Expires 大于当前请求值时才允许调整一次。
- 第一次 401 或 407 分别按相应挑战生成认证头。第 10.2 节例子仅适用于无 qop 的 407。带 qop 时按第 10.2 节的 auth 公式计算。认证后再次挑战或收到 403 时停止重复请求并核对凭据。

### 10.5 身份区分（关键）

- `From/To/Contact` 的用户部分 = **分机号**（`EXT_NUMBER`）。
- Digest 的 `username` = **身份验证 ID**（`EXT_AUTH_ID`），与分机号通常不同。
- 隧道密码（配置里的 `Password`）只用于 `ysma_arg`，**不能**用于 SIP Digest。

---

## 11. 状态机与重试

```text
主通道    TCP 已连接 → 前导完成 → TLS 已验证 → 控制就绪
UDP       未激活 → 探测中 → 已激活或超时
SIP       未注册 → 注册中 → 已注册 → 续订或注销
媒体保护  未协商 → 协商中 → 已启用 → 更新（仅适用于启用该模式的会话）
```

主通道失败时关闭本次会话。UDP 超时只更新 UDP 状态。控制就绪后可在激活成功或等待窗口届满时尝试注册。媒体保护状态单独记录。以下时间是互通测试使用的退避建议，不属于线上字段。

1. 每次连接生成新的 `rand1/rand2` 与**新的 `device_id`**。
2. prelude 失败（尤其 `LAPK` 后 EOF）后，至少间隔 **60 s** 再试。
3. TLS 失败按第 6 节逐项检查。
4. 同一实验实例先关闭旧连接再重连，避免测试间互相干扰。
5. 重连间隔建议 5 s，连续失败指数退避；`FailoverInterval`/`GiveupTimeout` 可参考配置（120 s / 300 s）。

---

## 12. 故障排查表

| 现象 | 候选原因 | 处理 |
|---|---|---|
| 直接 TLS 握手报 `wrong version number` | 未先走 prelude | 先发 `YSMA`+`CSR0`，等 `SSA0` |
| `LAPK` 后 EOF | `device_id` 被复用/被占用；或构建字不被接受 | 换新 `device_id`；改构建字（4.4） |
| 407 后 403 Invalid credentials | Digest 用了隧道密码或分机号 | 用 `EXT_AUTH_ID` + 分机密码 |
| 200 后收不到后续消息 | 未回 `NOTIFY`/`OPTIONS` 的 200 | 补响应 |
| UDP 无回显 | UDP 对端与 TCP 不一致或未原样回发 | 按 7.2 原样回发 |

---

## 13. 验收清单

- [ ] 能从 `PROV_URL` 解析出 `bridge_id`、隧道密码、`token`。
- [ ] `YSMA` 被接受，依次收到 `LAPK`、`SSA0 01`。
- [ ] TLS 1.3 双向认证成功，错误 pin 和不受信签发者在控制消息发送前被拒绝。
- [ ] 收到 `AUTH` 回应，`APDU` 挑战可经 UDP 原样回显。
- [ ] `REGISTER` 完成 `407 -> 200 OK`，`Contact` 带 `expires`。
- [ ] `Expires: 0` 注销返回 `200 OK` 且 PBX 中本机绑定已清除。

---

## 14. 注册事务的报文关联

| 阶段 | 应保持一致 | 应变化或重新核对 |
|---|---|---|
| 首次 REGISTER → 407 | Call-ID、CSeq、Via branch | 从挑战中读取 realm、nonce 及可选 qop |
| 407 → 带认证的 REGISTER | Call-ID、From tag、分机身份、请求 URI | 生成新 branch，CSeq 加一，填入 Proxy-Authorization |
| 带认证的 REGISTER → 200 | 匹配当前事务 | 从本机 Contact 确认有效期 |
| 续订 | 本机绑定地址 | 更新 CSeq、branch 和确认后的到期时间 |
| 注销 | 指定本机 Contact | 请求期限为 0，核对最终响应和绑定状态 |

[成功注册](examples/3cxsbc/mvp/logs/04-register-200ok.log.txt)与[注销](examples/3cxsbc/mvp/logs/05-unregister-200ok.log.txt)来自两次独立运行。不同运行之间不能靠 CSeq 串联事务。

---

## 15. 测试向量

`ysma_arg`（密码 → 32 位值）：

```text
"sbc-test"      -> 0xab2e069c
"test-123456"   -> 0x1c23f12b
"0123456789"    -> 0xfc1d25bd
```

8 字节随机字段：

```text
rand1=0x11223344 rand2=0x55667788 ysma_arg=0x413693d6  ->  733bc50ddfd4d86e
rand1=0x00000001 rand2=0x00000002 ysma_arg=0x00000001  ->  5950850dc2d1502b
rand1=0xdeadbeef rand2=0x0badf00d ysma_arg=0x9e6b75af  ->  13dae798d3975e45
```

---

## 16. 附录 A：常量表

`T`（256 字节，用于 `ysma_arg`）：

```text
2c092eb8151e5ce74f07a6edad485b7bd4b71063552dbe82766ba97764b3fbb1
177d0c6579f63d269c729f39b591c6b63ad7aee152b296a13f6720cb44978b37
8f02246ed19acc593e11bbe21f69c3d03138eeac2503eace86e9139440040ae0
90585dbf14838ac7f3f42732d6570654b970ab4bc0c1ef456a2bc2014e4374c8
5346d5193b89340d992ae80085d24c21ffec7c6841c9359b8cfe36c47892d81d
1c56f55a621a5173b4426688a7336d844daf0ecade30dfbc28f29d0580e5477f
a4cff70850955ea02f7587b0818ebd610bfaddda60dc23c5987edb4aaafca329
5f1b2216cde6f1baa8e4fdf9716c6fd3ebd9a57a0f8d9e93f018a2123c49e3f8
```

`SMALL_A`（64 字节）：

```text
2a22320b0f1d11200b063112333b3e0219362b1f2309240f3d162437332a1808
0109152b212a23291238032520290233052906220d1a2a111b111f222a280e39
```

`SMALL_B`（64 字节）：

```text
1c0824370409150216193a1d3d390838062c1b0e29322e02253b09212c1c1d05
03111b2c3a1c200e361f0d081c3009372c3937211c1f172320213d301d150304
```

`BIG`（256 字节，8 组 × 32 项）：

```text
282c2e383606123d1a031721313b0e1816010d291b23333e192b251f303a0539
2521203718220d2a0e24031a0f0915301c1b17013204231f2b2c05292e362811
17031c31301d080b3e012a110d04223d3921203a251516183b3738330512281a
1911060b360f223a30011f382b04201223173e2e0d393229021b311a0e280315
363e122439193208330d1a020625043705180f221d173b38301f2e0b1628313d
39242c3a2305183d28061932150e2a171d043e2e161a220b2b0f3b011131211b
0f1638252408333d1532302002030b040e2b09193e3a3b18121d1b362e280131
33240d0636322c081918380f1a3b3a1601123e2b3705293117250b021c092e23
```

---

## 17. 合规与安全

- 仅对已获授权的 PBX 使用；`PROV_URL` 与分机凭据按密钥管理，不入库、不打印。
- 客户端证书/私钥属于部署凭据，需限制文件权限。
- 生产环境保持服务端证书校验，建议对无名称的 v1 证书启用指纹固定；不要用“跳过校验”的方式排障。
