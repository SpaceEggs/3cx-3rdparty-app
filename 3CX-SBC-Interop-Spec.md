# 3CX SBC 隧道接口规范（对接实现版）

> 版本：1.0（基于 SBC 20.0.176 与 PBX 20.0.10.1785 的互通验证）
> 适用对象：需要与 3CX PBX 建立 SBC 隧道、并在隧道内收发 SIP 的客户端实现（自研 SBC、测试工具、协议仿真器）。
> 前提：你方拥有或获授权管理目标 PBX，并持有该 SBC 的 provisioning 链接与目标分机的 SIP 凭据。

本文只描述**对外可观察的协议行为与必要常量**，目标是让实现者按本文即可完成：

1. 拉取并解析 SBC 配置；
2. 建立 TCP+TLS 隧道并通过首包校验；
3. 完成隧道级认证与 UDP 媒体通道激活；
4. 在隧道内以 `Sip0` 承载标准 SIP，完成分机 REGISTER（含 Digest 认证）。

---

## 1. 系统组成与端点

```text
+-------------+        TCP/5090 (prelude -> TLS1.3)        +-------------+
|   SBC 客户端 | -----------------------------------------> |   3CX PBX   |
|             | <----------------------------------------- |             |
|             |        UDP/5090 (APDU 认证 / RTP)          |             |
+-------------+ <----------------------------------------> +-------------+
        |  HTTPS/5001 拉取配置
        v
   provisioning 服务
```

| 项 | 取值 |
|---|---|
| 控制通道 | TCP，默认 `5090` |
| 媒体/认证通道 | UDP，同主机同端口 `5090` |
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
SBC_CA_PEM       SBC 客户端证书链的签发 CA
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
| `TunnelAddr` / `TunnelPort` | 隧道目标（默认 5090） |
| `SecurityMode` | `1` 表示要求 TLS |
| `PbxSipIP` / `PbxSipPort` | SIP 域与端口 |
| `LocalSipPort` | 本地 SIP 端口（默认 5060） |
| `ProvLink` | 其路径末段即 `provisioning token` |

配置以 `# End of 3CX SBC config file` 结尾；缺少该行视为无效配置。

---

## 3. 通用帧格式

所有隧道帧（明文 prelude 与 TLS 内数据）使用同一外层：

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

`payload` 的前 4 字节是消息类型（ASCII 标签），其后是消息体。**注意：TLS 建立后不再有额外的加密层**，帧直接写入 TLS 记录。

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

实现中请把它做成可配置项，并以实际 PBX 接受的值为准。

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

- 第 3 步拿到 `LAPK`、第 4 步拿到 `SSA0\x01` 才可开始 TLS。
- 若在 `LAPK` 后直接 EOF：`device_id` 复用或构建字不被接受（见 4.4、第 12 节）。
- 若收到其它载荷：关闭连接并重来。

---

## 6. TLS 通道

- 协议：TLS 1.3；服务端选择套件（实测 `TLS_AES_256_GCM_SHA384`）。
- 客户端认证：发送 **叶子证书 + 签发 CA 链**。证书/私钥随 SBC 安装包提供（也可从已部署 SBC 导出为 PEM），加载时按“叶子在前、CA 在后”的顺序拼接。
- 服务端校验：使用部署的 CA 链校验；生产环境应同时校验服务端证书指纹（pin）。**不要关闭证书校验**。
- 不需要 SNI，也不需要 ALPN。
- 握手超时重试：约 1 s 轮询、最多 5 次。

握手成功后，导出会话密钥材料：

```c
SSL_export_keying_material(ssl, out, 86, "3CXTunnelProtocol", 18, NULL, 0, 1);
```

该 86 字节材料用于隧道内的媒体加密（第 9 节，可选）。控制面与 SIP 不需要它。

---

## 7. 隧道建立后的控制消息

### 7.1 立即发送

```text
C→S  "LAPK"                                  （保活）
C→S  "AUTH" + uint64 LE flags                 （flags & 1 = 支持 SRTP）
```

`AUTH` 帧常量：`0c 00 f3 ff 41 55 54 48 01 00 00 00 00 00 00 00`。
服务端会回 `AUTH`（同样格式）；`flags & 1` 表示对端是否启用 SRTP。

### 7.2 APDU 与 UDP 通道

服务端随后在 TCP 内下发挑战：

```text
payload = "APDU" + "sbc.<device_id 的 8 位小写hex>$<n>" + 0x00
```

`n` 是服务端侧激活计数，客户端不解析、不修改。客户端动作：

1. 创建 UDP socket，`connect()` 到同一 `(主机, 5090)`；
2. 把收到的 **整个 payload 原样** 作为 UDP 数据报发出；
3. 等待回显：必须与发出的 payload 逐字节相同；
4. 回显验证通过后，UDP 通道即可用于媒体（可选）。

实测：仅做第 1–3 步，后续 SIP REGISTER 已可正常工作；服务端还会额外发送一个 `AUTH` 与 `LAPK`。

### 7.3 保活

- 空闲约 4–5 s 发送一次 `LAPK`。
- 收到 `PING`（4 字节）回复 `PONG`（可附加 12 字节 0 + 16 字节统计块，内容不参与校验）。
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
| `PING` | S→C | UDP 保活 |
| `Sip0` | 双向 | 标准 SIP 文本 |
| `RTP0` | 双向 | 明文 RTP |
| `SRTP` | 双向 | 加密 RTP（见第 9 节） |
| `SALT` | 双向 | 媒体密钥轮换 |
| `CONF` / `UPDT` | S→C | 配置下发 / 升级指令（控制面客户端可忽略并记录） |

---

## 9. 媒体帧（可选）

若实现语音转发：

```text
"RTP0" + RTP 包                      明文
"SRTP" + AES-128-CTR(密文) + uint64 seq + uint32 HMAC 截断   加密
```

- 算法：AES-128-CTR；完整性：HMAC-SHA256 取前 4 字节。
- 密钥材料来自第 6 节的 86 字节导出（按方向拆分，具体切分与 SBC 实现一致）。
- 接收侧有重放/乱序检查（序号窗口）。
- 不实现媒体时，`AUTH` 的 bit0 置 0，服务端会以 `RTP0` 明文传输或不下发媒体。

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
Contact: <sip:<EXT_NUMBER>@<本地IP>:<本地端口>>
User-Agent: <客户端标识，例如 3CXSBC/20.0.176>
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

发送同样的 REGISTER，加 `Expires: 0`，完成 Digest 后收到 `200 OK`（响应中不再带 Contact）。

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

规则：

1. 每次连接生成新的 `rand1/rand2` 与**新的 `device_id`**。
2. prelude 失败（尤其 `LAPK` 后 EOF）后，至少间隔 **60 s** 再试。
3. TLS 失败：检查客户端证书链与 `SecurityMode`。
4. 同一 PBX 同一时刻只保持一条隧道；先关闭旧连接再重连。
5. 重连间隔建议 5 s，连续失败指数退避；`FailoverInterval`/`GiveupTimeout` 可参考配置（120 s / 300 s）。

---

## 12. 故障排查表

| 现象 | 原因 | 处理 |
|---|---|---|
| 直接 TLS 握手报 `wrong version number` | 未先走 prelude | 先发 `YSMA`+`CSR0`，等 `SSA0` |
| `LAPK` 后 EOF | `device_id` 被复用/被占用；或构建字不被接受 | 换新 `device_id`；改构建字（4.4） |
| 407 后 403 Invalid credentials | Digest 用了隧道密码或分机号 | 用 `EXT_AUTH_ID` + 分机密码 |
| 200 后收不到后续消息 | 未回 `NOTIFY`/`OPTIONS` 的 200 | 补响应 |
| UDP 无回显 | 未 `connect()` 到 5090 或未原样回发 | 按 7.2 原样回发 |

---

## 13. 验收清单

- [ ] 能从 `PROV_URL` 解析出 `bridge_id`、隧道密码、`token`。
- [ ] `YSMA` 被接受，依次收到 `LAPK`、`SSA0 01`。
- [ ] TLS 1.3 双向认证成功。
- [ ] 收到 `AUTH` 回应，`APDU` 挑战可经 UDP 原样回显。
- [ ] `REGISTER` 完成 `407 -> 200 OK`，`Contact` 带 `expires`。
- [ ] `Expires: 0` 注销返回 `200 OK` 且无 `Contact`。

---

## 14. 参考实现骨架

```python
sock = socket.create_connection((host, port), timeout=8)
sock.sendall(build_ysma(...))
sock.sendall(bytes.fromhex("0500faff4353523001"))
assert recv_frame(sock) == b"LAPK"
assert recv_frame(sock) == b"SSA0\x01"

tls = ssl_context(min_version=TLSv1_3, cert=SBC_CERT, key=SBC_KEY, cafile=SBC_CA).wrap_socket(sock)
tls.sendall(encode_frame(b"LAPK"))
tls.sendall(encode_frame(b"AUTH" + struct.pack("<Q", 1)))

while True:
    pl = recv_frame(tls)
    if pl.startswith(b"APDU"):
        udp = socket.socket(AF_INET, SOCK_DGRAM)
        udp.connect((host, 5090))
        udp.send(pl)
        assert udp.recv(2048) == pl
    elif pl.startswith(b"AUTH"):
        break

tls.sendall(encode_frame(b"Sip0" + register_request))
# 处理 407 -> 第二个 REGISTER -> 200
```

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
