# 3CX SBC 隧道接口规范（对接实现版）

本文对应 Rust 参考客户端 `12e74e0`。历史实验使用 SBC 20.0.176 和 PBX 20.0.10.1785。文中的固定值描述这个仓库支持的组合，其他版本需要单独验证。

**先选入口。** 有独立 SBC 配置和分机凭据时按本文操作。只有分机二维码或 `.3cxconfig` 时请读 [App Tunnel 规范](3CX-App-Tunnel-Spec.md)。两者共用帧头、TLS 和 SIP 状态机，首包身份和 UDP 挑战不能混用。操作命令、证书准备和验收表见[联调指南](3CX-Integration-Guide.md)。

[历史 MVP 与日志](examples/3cxsbc/mvp/README.md)记录了 SBC 注册、认证失败和注销。历史脚本未验证服务端证书。当前探针要求可信 CA、独立核验的叶证书指纹和客户端身份。仅在获授权管理的部署中测试。

**代码索引** · [配置和会话](crates/core-transport/src/sbc.rs) · [帧编解码](crates/core-transport/src/framing.rs) · [网络事件循环](crates/net-runtime/src/lib.rs) · [注册状态机](crates/core-sip/src/registration.rs)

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
| 媒体/认证通道 | UDP，同一 IPv4 和 TunnelPort，用于 APDU。当前探针的通话媒体走 TLS |
| 配置下发 | `ProvLink`（HTTPS，PBX 的 provisioning 端口，示例 `5001`） |
| 隧道内 SIP | `Sip0` 载荷（标准 SIP 文本） |
| TLS | 1.3，双向证书 |
| 传输编码 | 4 字节帧头（见第 3 节） |

---

## 2. 输入参数

实现需要以下输入（密钥类数据不要写进代码仓库）：

```text
PROV_URL         例: https://<pbx-host>:5001/sbc/<token>
SBC_CERT_PEM     SBC 客户端证书（叶子）
SBC_KEY_PEM      SBC 客户端私钥
SBC_CA_PEM       SBC 客户端证书链的签发 CA（随客户端叶证书组成 chain.pem）
SERVER_CA_PEM    Tunnel 服务端信任锚（ca.pem）
SERVER_PIN       经独立确认的服务端叶证书 SHA-256（pin.sha256）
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

### 2.1 Rust 探针读取的配置

`--sbc` 接受已经通过可信渠道下载的 UTF-8 文件。探针不访问 `ProvLink`。文件最多 1 MiB，不能有 NUL。下面是仅供检查字段的合成示例。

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

- 仅允许一个 `[Bridge/<u32>]`，`ID` 必须与段名一致。仅 `LocalSipPort` 和 `ProvLink` 可以从段外读取。已收集字段不能重名。
- 端口取 1–65535，`SecurityMode` 只接受 `1`。解析器去除值中 `#` 起的注释并去首尾空白，不负责去引号。末行标记必须完整且唯一。
- `ProvLink` 必须是无用户信息的 HTTPS URL，最后一个路径段不能为空。计算 token 摘要时不包含查询串。不要在日志中记录 URL 或 token 摘要。
- `PbxSipIP` 提供注册域，出站 IPv4 和 `LocalSipPort` 组成 Contact。`PbxSipPort` 虽然必填，当前 `run_with_action` 的 SBC 分支没有把它用作本地端口。分机认证信息另从账户文件读取。

---

## 3. 通用帧格式

TCP 上的明文 prelude 与 TLS 内的应用帧使用同一外层，UDP APDU 不带该头：

```text
offset  size  meaning
0x00    2     payload_len           (uint16, little-endian)
0x02    2     payload_len 的按位取反 (uint16, little-endian)
0x04    N     payload
```

```python
def encode_frame(payload: bytes) -> bytes:
    n = len(payload)
    return struct.pack("<HH", n, (~n) & 0xFFFF) + payload

def recv_frame(sock) -> bytes:
    hdr = recv_exact(sock, 4)
    n, inv = struct.unpack("<HH", hdr)
    if ((~n) & 0xFFFF) != inv:
        raise ProtocolError("bad frame header")
    return recv_exact(sock, n)
```

`payload` 的前 4 字节是消息类型（ASCII 标签），其后是消息体。TCP 读操作可能只返回半帧，也可能返回多帧。先验证长度及反码，再读足载荷。Rust 前导读取限制为 4–512 字节，TLS 流解码器允许的最大载荷为 65535 字节。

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

```python
def compute_ysma_arg(password: str) -> int:
    state = [0xB8, 0x2E, 0x09, 0x2C]
    for b in password.encode("utf-8"):
        state[3] = T[state[3] ^ b]
        state[2] = T[state[2] ^ b]
        state[1] = T[state[1] ^ b]
        state[0] = T[state[0] ^ b]
    return state[0] | state[1] << 8 | state[2] << 16 | state[3] << 24
```

`T` 为 256 字节常量表（附录 A）。测试向量见第 15 节。

### 4.3 8 字节随机字段

输入两个 32 位随机数 `rand1`、`rand2`（每次连接新生成）与 `ysma_arg`：

```python
def build_random_field(rand1: int, rand2: int, ysma_arg: int) -> bytes:
    words = list(struct.unpack("<II", bytes.fromhex("0110000040800000")))
    low = (rand1 >> 2) & 0xFFFFFFFF
    popmix = ((ysma_arg.bit_count()) << 3) & 0xFF if ysma_arg else 0
    low &= 0xFF
    if low:
        popmix |= low.bit_count() & 0x7
    mixed = (((~low) & 0xFFFFFFFF) << 24) & 0xFFFFFFFF
    mixed |= low
    mixed |= (popmix << 8) & 0xFFFFFFFF
    mixed |= ((((~popmix) & 0xFFFFFFFF) << 16) & 0x00FF0000)
    mixed ^= ysma_arg & 0xFFFFFFFF
    selector = (rand2 >> 4) & 0xFFFFFFFF

    def set_bit(pos: int) -> None:
        words[pos >> 5] |= 1 << (pos & 31)

    off = (selector & 7) * 32
    bit = 0x80000000
    for i in range(32):
        if mixed & bit:
            set_bit(BIG[off + i])
        bit >>= 1

    off = (selector & 7) * 8
    bit = 0x80
    for i in range(8):
        if popmix & bit:
            set_bit(SMALL_B[off + i])
        if low & bit:
            set_bit(SMALL_A[off + i])
        bit >>= 1

    w0, w1 = words
    parity = 0
    if selector & 1:
        w0 |= 0x00100000; parity = 1
    else:
        w1 |= 0x00000080
    out_w1 = w1 | 0x00100000
    if selector & 2:
        out_w1 = w1 | 0x00002000; parity += 1
    out_w0 = w0 | 0x00010000
    if selector & 4:
        out_w0 = w0 | 0x00000400; parity += 1
    if parity & 1:
        out_w1 |= 0x80000000
    return struct.pack("<II", out_w0 & 0xFFFFFFFF, out_w1 & 0xFFFFFFFF)
```

`SMALL_A`/`SMALL_B`/`BIG` 见附录 A。

### 4.4 两个易错字段

**`device_id`**：32 位，客户端自选。PBX 用它标识隧道实例（后续 `tnlid=sbc.<device_id>`、`APDU` 令牌都会引用它）。
**每次连接尝试必须使用新的随机值**。实测同一 `device_id` 在失败/断开后复用，会被 PBX 在 `LAPK` 之后直接断开；换新值可恢复。

**构建/能力字**：8 字节。已知取值：

| 值（hex，按内存顺序） | 说明 |
|---|---|
| `64 00 00 94 00 00 00 00` | 已在 PBX 20.0.10.1785 上验证通过 |
| `B0 00 00 94 00 00 00 00` | SBC 20.0.176 使用；同一 PBX 会拒绝（`LAPK` 后断开） |

当前探针固定使用 `DEFAULT_BUILD`（上表第一行），没有覆盖构建字的命令行选项。表中现象只适用于历史实验。

### 4.5 组包示例

```python
def build_ysma(bridge_id, password, device_id, local_ip, prov_token, rand1, rand2):
    arg = compute_ysma_arg(password)
    p = bytearray(b"YSMA")
    p += struct.pack("<I", bridge_id)
    p += build_random_field(rand1, rand2, arg)
    p += struct.pack("<I", device_id)
    p += socket.inet_aton(local_ip)
    p += BUILD_WORD            # 8 字节，见 4.4
    p += b"\x20"
    p += hashlib.md5(prov_token.encode()).hexdigest().encode()
    p += b"\x00"
    assert len(p) == 66
    return encode_frame(bytes(p))
```

---

## 5. Prelude 交换（明文）

连接建立后立即发送，顺序固定：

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

### 6.1 从前导升级到 mTLS

在同一 TCP 连接上进入 TLS 1.3。历史协商套件为 `TLS_AES_256_GCM_SHA384`。直接向 5090 发送普通 TLS ClientHello 会跳过第 5 节。Rust 用 `TunnelAddr` 构建 `ServerName`，采用 rustls 默认 SNI 行为，不手工设置 ALPN。会话最多轮询 5 次，每次约 1 秒。错误后关闭连接。

[Identity::from_pem 和 PinnedServerVerifier](crates/net-runtime/src/tls.rs) 区分以下输入。

| 文件 | 读取与校验 |
|---|---|
| `ca.pem` | 至少一个服务端信任锚，必须可加载进 RootCertStore |
| `chain.pem` | 客户端叶证书在前，随后是签发链。代码要求至少两张证书 |
| `key.pem` | 与客户端叶证书配对、可被密钥提供方加载的 PEM 私钥 |
| `pin.sha256` | 完整服务端叶证书 DER 的 SHA-256，去首尾空白后恰好 64 个十六进制字符 |

服务端必须请求客户端身份。`TlsVerified` 表示握手和本地身份检查完成，隧道仍要收到 `AUTH` 才能进入 `Ready`。

### 6.2 服务端身份和旧证书

1. 对服务端发送的第一张证书的原始 DER 求 SHA-256，按 32 字节比较 pin。不匹配立即失败。PEM 文本、公钥 SPKI、客户端叶证书及 CA 都不是这里的摘要输入。
2. pin 匹配后调用标准 WebPKI 验证器检查证书链、时间和服务器名称。普通证书名称错误不能仅凭 pin 放行。
3. 标准证书验证失败时，兼容路径只接受严格解析的 X.509 v1 叶证书，无扩展和唯一 ID，并校验签名算法标识。要求部署的信任锚直接签发该叶证书，签发者名称相符，双方均在有效期内，CA 资格和密钥用途符合代码条件，并验证证书签名。该分支依赖预先核验的 pin 绑定身份，不依赖 DNS SAN。
4. TLS 1.3 的握手签名仍须验证。旧证书适配不允许未知根、过期证书或错误的握手签名。

[首次部署与轮换](3CX-Integration-Guide.md#trust)说明如何取得和复核指纹。早期 Python 日志中的 `TLS OK` 仅表示协商成功，不能用作本节的验证证据。

---

## 7. 隧道建立后的控制消息

### 7.1 立即发送

```text
C→S  "LAPK"                                  （保活）
C→S  "AUTH" + uint64 LE flags                 （flags & 1 = 支持 SRTP）
```

当前 Rust 客户端发送 flags=0，完整帧为 `0c 00 f3 ff 41 55 54 48 00 00 00 00 00 00 00 00`。历史 Python 客户端发送 flags=1。收到 12 字节 `AUTH` 后保存对端能力位并转入 `Ready`。`peer_srtp()` 只读取 bit 0，不代表本地实现了对应媒体模式。

### 7.2 APDU 与 UDP 通道

服务端可在前导阶段或 TLS 控制帧中下发挑战：

```text
payload = "APDU" + "sbc.<device_id 的 8 位小写hex>$<n>" + 0x00
```

`n` 必须是非空 ASCII 十进制数字串。检查本次 device_id、分隔符和末尾 NUL，保留原始字节。客户端动作：

1. 创建 UDP socket，`connect()` 到TCP 选中的同一 IPv4 和 TunnelPort；
2. 把收到的 **整个 payload 原样** 作为 UDP 数据报发出；
3. 等待回显：必须与发出的 payload 逐字节相同；
4. 收到正确回显记 `UdpActive`。进入 Ready 后激活等待窗口为 3 秒，超时记 `UdpBlocked`，仍尝试注册。错误回显不能作为激活成功。

历史样本中 APDU 先于 AUTH 到达。UDP 回显和 AUTH 分别更新状态。只有收到有效 AUTH 才会进入 Ready。

### 7.3 保活

- 当前实现空闲 4500 ms 后发送 LAPK。TLS 或 UDP 收到 `PING` 时在对应通道返回四字节 `PONG`。
- 服务端约 15 s 无数据会断开；客户端应在此前保活。

---

## 8. 消息类型

| 类型（4 字节） | 方向 | 说明 |
|---|---|---|
| `YSMA` | C→S | 首包（明文） |
| `CSR0` | C→S | 请求加密（明文） |
| `SSA0` | S→C | 同意加密，带 1 字节模式（1=TLS） |
| `AUTH` | 双向 | 12 字节：`"AUTH"` + uint64 能力位 |
| `LAPK` | 双向 | 保活 |
| `APDU` | S→C | UDP 通道挑战 |
| `PING` | S→C | TLS 或 UDP 保活 |
| `Sip0` | 双向 | 标准 SIP 文本 |
| `RTP0` | 双向 | TLS 中的带地址头 RTP |
| `SRTP` | 双向 | 加密 RTP（见第 9 节） |
| `SALT` | 双向 | 媒体密钥轮换 |
| `CONF` / `UPDT` | S→C | 配置下发 / 升级指令（控制面客户端可忽略并记录） |

---

## 9. 媒体与控制通道

当前 `probe_call_sbc` 和 `probe_call_app_tunnel` 共用 [call.rs](crates/net-runtime/src/call.rs) 的呼叫逻辑。`RTP0` 作为应用帧在 TLS 内复用，标签与 RTP 包之间还有 8 字节地址头。具体长度、字节序和示例见 [App Tunnel 媒体格式](3CX-App-Tunnel-Spec.md#media)。

历史资料中的 UDP 加密媒体、TLS exporter 和 `SALT` 属于另一条路径。当前客户端不靠它们完成探针通话。不要将 UDP 回显、对端 AUTH 能力位或 SIP 注册成功当作双向通话证据。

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

```python
ha1 = md5(f"{EXT_AUTH_ID}:{realm}:{EXT_PASSWORD}")
ha2 = md5(f"REGISTER:sip:{domain}")
response = md5(f"{ha1}:{nonce}:{ha2}")
```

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

- 探针首次请求 `RegistrationTime` 指定的秒数，缺省 120。以响应中本机 Contact 的 expires 为准，缺少该参数或整份响应没有 Contact 时读取 Expires。存在 Contact 却没有匹配项时返回错误。有效期为 0 视为过期。
- 续订点为确认时间加有效期的 80%。423 只有在 Min-Expires 大于当前请求值时才允许调整一次。
- 第一次 401 或 407 分别按相应挑战生成认证头。第 10.2 节例子仅适用于无 qop 的 407。带 qop 时见 [Digest 实现](crates/core-sip/src/digest.rs) 的 auth 分支。认证后再次挑战或 403 进入 Reconfigure。

### 10.5 身份区分（关键）

- `From/To/Contact` 的用户部分 = **分机号**（`EXT_NUMBER`）。
- Digest 的 `username` = **身份验证 ID**（`EXT_AUTH_ID`），与分机号通常不同。
- 隧道密码（配置里的 `Password`）只用于 `ysma_arg`，**不能**用于 SIP Digest。

---

## 11. 状态机与重试

```text
INIT -> TCP_CONNECTED -> PRELUDE_OK -> TLS_OK -> TUNNEL_READY
     -> UDP_ACTIVE(可选) -> REGISTERING -> REGISTERED -> (保持 LAPK/PING)
任意状态失败 -> CLOSE -> 退避重连
```

探针一次进程仅尝试一个连接。以下退避时间属于上层建议。

1. 每次连接生成新的 `rand1/rand2` 与**新的 `device_id`**。
2. prelude 失败（尤其 `LAPK` 后 EOF）后，至少间隔 **60 s** 再试。
3. TLS 失败按第 6 节逐项检查。
4. 同一实验实例先关闭旧连接再重连，避免测试间互相干扰。
5. 重连间隔建议 5 s，连续失败指数退避；`FailoverInterval`/`GiveupTimeout` 可参考配置（120 s / 300 s）。

---

## 12. 故障排查表

| 现象 | 原因 | 处理 |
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

## 14. 参考实现入口

按以下顺序跟踪 Rust 的一次注册。每步失败时停止当前尝试，不回退到明文或其他模式。

| 步骤 | 实现 | 核对点 |
|---|---|---|
| 1 | [CLI run](crates/probe-cli/src/main.rs) | 解析账户、SBC 配置、指纹与 PEM |
| 2 | [run_with_action / connect](crates/net-runtime/src/lib.rs) | 选择 SBC 适配器，解析 IPv4，取得出站本地地址 |
| 3 | [Session::start / prelude](crates/core-transport/src/sbc.rs) | 构造新首包，接收 LAPK、可选 APDU 和 SSA0 |
| 4 | [Identity::connect](crates/net-runtime/src/tls.rs) | 验证 mTLS，处理已缓存的挑战，发 LAPK 和 AUTH |
| 5 | [Tunnel::run](crates/net-runtime/src/lib.rs) | 分别跟踪 Ready、UDP 状态和注册事务 |
| 6 | [RegistrationMachine](crates/core-sip/src/registration.rs) | 挑战、续订、注销，检查 Offline |

端到端本地回归可运行 `cargo test --locked -p net-runtime mutual_tls_udp_digest_two_renewals_and_local_logout`。历史对照见[成功注册摘录](examples/3cxsbc/mvp/logs/04-register-200ok.log.txt)。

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

```python
T = bytes.fromhex(
    "2c092eb8151e5ce74f07a6edad485b7bd4b71063552dbe82766ba97764b3fbb1"
    "177d0c6579f63d269c729f39b591c6b63ad7aee152b296a13f6720cb44978b37"
    "8f02246ed19acc593e11bbe21f69c3d03138eeac2503eace86e9139440040ae0"
    "90585dbf14838ac7f3f42732d6570654b970ab4bc0c1ef456a2bc2014e4374c8"
    "5346d5193b89340d992ae80085d24c21ffec7c6841c9359b8cfe36c47892d81d"
    "1c56f55a621a5173b4426688a7336d844daf0ecade30dfbc28f29d0580e5477f"
    "a4cff70850955ea02f7587b0818ebd610bfaddda60dc23c5987edb4aaafca329"
    "5f1b2216cde6f1baa8e4fdf9716c6fd3ebd9a57a0f8d9e93f018a2123c49e3f8"
)
```

`SMALL_A`（64 字节）：

```python
SMALL_A = bytes.fromhex(
    "2a22320b0f1d11200b063112333b3e0219362b1f2309240f3d162437332a1808"
    "0109152b212a23291238032520290233052906220d1a2a111b111f222a280e39"
)
```

`SMALL_B`（64 字节）：

```python
SMALL_B = bytes.fromhex(
    "1c0824370409150216193a1d3d390838062c1b0e29322e02253b09212c1c1d05"
    "03111b2c3a1c200e361f0d081c3009372c3937211c1f172320213d301d150304"
)
```

`BIG`（256 字节，8 组 × 32 项）：

```python
BIG = bytes.fromhex(
    "282c2e383606123d1a031721313b0e1816010d291b23333e192b251f303a0539"
    "2521203718220d2a0e24031a0f0915301c1b17013204231f2b2c05292e362811"
    "17031c31301d080b3e012a110d04223d3921203a251516183b3738330512281a"
    "1911060b360f223a30011f382b04201223173e2e0d393229021b311a0e280315"
    "363e122439193208330d1a020625043705180f221d173b38301f2e0b1628313d"
    "39242c3a2305183d28061932150e2a171d043e2e161a220b2b0f3b011131211b"
    "0f1638252408333d1532302002030b040e2b09193e3a3b18121d1b362e280131"
    "33240d0636322c081918380f1a3b3a1601123e2b3705293117250b021c092e23"
)
```

---

## 17. 合规与安全

- 仅对已获授权的 PBX 使用；`PROV_URL` 与分机凭据按密钥管理，不入库、不打印。
- 客户端证书/私钥属于部署凭据，需限制文件权限。
- 生产环境保持服务端证书校验（CA + 指纹）；不要用“跳过校验”的方式排障。
