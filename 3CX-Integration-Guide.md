# macOS 3CX 客户端联调指南

**先用离线探针确认账户，再核实目标 Tunnel 证书，最后在测试分机上注册。** 本文按仓库 `12e74e0` 的 [CLI](crates/probe-cli/src/main.rs) 编写。第 1 节不访问 PBX。第 3 节起会改变 PBX 注册状态，第 4 节会发起或接听真实呼叫。请使用获授权的测试分机及内部测试号码。

| 已有材料 | 应走的路径 |
|---|---|
| 分机配置或开通二维码 | [App Tunnel](3CX-App-Tunnel-Spec.md)，无需 SBC 配置 |
| 另有独立下发的 Bridge 配置 | [SBC Tunnel](3CX-SBC-Interop-Spec.md)，显式指定 `--sbc` |
| 只有客户端证书、私钥、CA 和分机配置 | 可以完成离线解析，联网前还要核实服务端叶证书或可信指纹 |
| 想核对历史注册和注销 | [MVP 与测试记录](examples/3cxsbc/mvp/README.md) |

## 1. 离线准备

使用已安装 Rust/Cargo、Python 3、OpenSSL 和 macOS 编译工具的开发机。在仓库根目录的同一个 zsh 或 bash 会话执行。首次编译可能需要下载依赖，已有缓存时可给 Cargo 增加 `--offline`。

```sh
umask 077
lab="$HOME/.3cx-lab"
mkdir -p "$lab"
chmod 700 "$lab"
cargo run --locked -p probe-cli -- --help
cargo test --locked -p core-account -p core-transport -p core-sip -p core-media -p audio-engine -p net-runtime -p probe-cli
```

将本人获授权的分机配置放到 `$lab/account.3cxconfig`。二维码请通过可信的开通入口获取文件，CLI 不会下载链接。配置、二维码、开通链接和原始日志均可能包含凭据。保持在仓库外，每个输入文件最多 1 MiB。

```sh
cargo run --locked -p probe-cli -- "$lab/account.3cxconfig"
```

以下是合成账户的**离线预期输出**。

```text
mode=app_tunnel extra_sbc=false independent=verified configured=true network=false
```

- `configured=true` 说明能构造 AppTunnelConfig。`independent=verified` 是程序固定标签。本次是否联网看 `network=false`。
- `configured=false` 也可能返回退出码 0。先核对 EXTGUID、UseTunnel 和 TunnelPass。`error=account` 则先核对 XML、CryptoVersion、必填字段和端口。
- 没有真实账户时运行 `cargo test --locked -p probe-cli --test redaction`。它使用合成配置覆盖两个 configured 分支以及非法端口，不读取本机账户。

<a id="trust"></a>
## 2. 建立 Tunnel 服务端信任

### 2.1 先确认来源

从 PBX 管理员或已认证的部署渠道取得**目标隧道实际使用的服务端叶证书**，或由管理员独立确认的完整叶证书 SHA-256。核对环境、主机、TunnelPort 和当前证书有效期。请勿索取服务端私钥。Web 管理站的 HTTPS 证书不一定与 Tunnel 相同。

如果只拿到网络握手中展示的证书，可把它当作候选值交由管理员通过独立渠道核对。仅靠同一次连接不能确认首次信任。没有可信来源时停在离线阶段。端口 5090 需要先完成协议前导，直接用普通 TLS 工具连接该端口不能代替前导。

历史 Python 脚本没有验证服务端。未找到当年首次生成部署 pin 的完整操作记录。下面给出可复核的部署流程。当前项目没有从二维码取得可信 pin 的步骤，也没有可以跨 PBX 默认复用的指纹。

### 2.2 文件清单

| 放在 `$lab` 下的文件 | 内容 | CLI 参数 |
|---|---|---|
| `ca.pem` | 可验证 Tunnel 服务端的信任锚，至少一张 | `--ca` |
| `chain.pem` | 客户端叶证书在前，随后是签发链，至少两张 | `--chain` |
| `key.pem` | 匹配客户端叶证书的未加密 PEM 私钥，限制当前用户读取 | `--key` |
| `pin.sha256` | 服务端叶证书完整 DER 的 SHA-256，64 个十六进制字符，无冒号、前缀或内部空格 | `--pin-file` |
| `sbc.conf` | 仅 SBC 使用的完整配置，含结束标记 | `--sbc` |

`ca.pem` 和 `chain.pem` 的用途不同。即使客户端链中包含 CA，也需核实该 CA 是否被授权验证目标 Tunnel。客户端证书、私钥、CA 和分机密码不能推导出服务端叶证书摘要。

### 2.3 从已核验的单张 PEM 生成 pin

如果管理员已通过可信渠道给出符合格式的 pin，可直接保存到上述文件并跳过生成。否则将已核验的单张服务端叶证书保存为 `$lab/tunnel-server-leaf.pem`，执行以下命令。

```sh
openssl x509 -in "$lab/tunnel-server-leaf.pem" -noout -subject -issuer -dates
python3 scripts/pin_from_leaf.py "$lab/tunnel-server-leaf.pem" -o "$lab/pin.sha256"
openssl x509 -in "$lab/tunnel-server-leaf.pem" -noout -fingerprint -sha256
cat "$lab/pin.sha256"
chmod 600 "$lab"/{account.3cxconfig,ca.pem,chain.pem,key.pem,pin.sha256}
```

对照最后两项输出时去掉 OpenSSL 的算法前缀和冒号，忽略大小写。[生成工具](scripts/pin_from_leaf.py)只转换、计算和写入摘要，不能确认来源、名称、签发关系或证书角色。它拒绝覆盖现有文件。不要对 PEM 文件文本直接运行 shasum。

**轮换。** 先确认 PBX 的换证计划和新证书来源，用 `-o "$lab/next.sha256"` 单独生成新值。到切换窗口后用新值作为 `--pin-file` 单独测试，确认 `TlsVerified`、`Registered` 和 `Offline` 后再更新部署文件并重启客户端。如果 CA 同时变更，独立核验新信任锚。当前每个 Identity 只接受一个 pin，指纹不匹配时不要自动学习或覆盖。

### 2.4 macOS 桌面端

[桌面壳](hosts/desktop/macos/shell/src/main.rs)从以下目录一次读取四份身份材料，CLI 的 `$lab` 与桌面目录相互独立。

```text
`/Library/Application Support/com.thirdparty.softphone/tunnel-identity/
    ca.pem
    chain.pem
    key.pem
    pin.sha256
```

目录不存在时桌面端可以离线运行。目录存在但缺文件、使用符号链接或 pin 格式错误时，身份读取会失败。先在私有目录准备完整文件，再部署到上述位置。建议目录权限 700、文件 600。当前桌面配置共用一个 server_pin，切换到其他 PBX 前需核对其证书身份。账户配置通过桌面导入流程加载。

## 3. 注册、续订和注销

以下函数定义只准备参数，调用时才联网。首次编译设备版使用 `device-audio`，普通注册探针不要求音频设备。

```sh
probe_3cx_lab() {
  cargo run --locked -p probe-cli -- "$lab/account.3cxconfig" \
    --ca "$lab/ca.pem" --chain "$lab/chain.pem" \
    --key "$lab/key.pem" --pin-file "$lab/pin.sha256" "$@"
}
```

按实际模式**选一条**。`--renewals 0` 在首次注册确认后即发起注销，适合先查证书与认证。

```sh
# App Tunnel
probe_3cx_lab --renewals 0
```

```sh
# SBC Tunnel
probe_3cx_lab --sbc "$lab/sbc.conf" --renewals 0
```

典型成功顺序如下，属于判读示例。UDP 激活与 Ready 的先后次序可变。

```text
Connected → PreludeAccepted → TlsVerified → Ready → UdpActive
→ Registering → Registered → Deregistering → Offline
```

实际输出每行带 `event=`。`UdpBlocked` 允许继续尝试注册。核对 PBX 上本机 Contact 已移除，其他终端不受影响。若要测试续订，将同一条命令的 0 改为 2，确认两次 `Renewed`。默认也为 2。若 PBX 授予 3600 秒有效期，第一次续订约在 48 分钟后，避免误判为卡住。

正常完成返回 0。一般错误返回 1。中断后若正常收尾且停止标志已置位则返回 130。强制退出或网络中断后须单独核对残留绑定。

## 4. 呼叫和双向媒体

先确认测试目的地。设置 `peer` 为另一台受控测试终端的内部分机号，避免外呼。以下示例使用 App Tunnel。外呼也可追加 `--sbc "$lab/sbc.conf"`。当前来电分支固定调用 `probe_incoming_app_tunnel`，不要将 `--sbc` 和 `--wait-incoming` 混用。

```sh
# 设置为已确认的内部测试号码后再运行
probe_3cx_lab --dial "${peer:?请先设置测试分机 peer}" --duration 12 --hold-after 5
```

默认使用测试音频输入，不读麦克风。第一次先验证 `Calling`、`Answered`、`Held`、`Resumed`、`CallEnded` 和 `Offline`，再启用真实设备。需要验证电话菜单时可另对获授权的测试 IVR 使用 `--dtmf '12#'`。

```sh
cargo run --locked -p probe-cli --features device-audio -- --list-audio-devices
probe_3cx_audio() {
  cargo run --locked -p probe-cli --features device-audio -- "$lab/account.3cxconfig" \
    --ca "$lab/ca.pem" --chain "$lab/chain.pem" --key "$lab/key.pem" \
    --pin-file "$lab/pin.sha256" --live-audio "$@"
}
probe_3cx_audio --dial "${peer:?请先设置测试分机 peer}" --duration 30
```

macOS 需允许运行探针的应用使用麦克风。核对默认输入与输出设备，双方使用耳机分别读出不同短句，再请对方复述。下一轮换方向，从另一分机发起呼叫。

```sh
# 出现 WaitingIncoming 后拨入，探针会自动接听
probe_3cx_audio --wait-incoming 60 --duration 30
```

```sh
# 单独验证拒接
probe_3cx_lab --wait-incoming 60 --reject 486
```

| 参数 | 范围与含义 |
|---|---|
| `--dial` | 1–64 个 ASCII 字母、数字或 `*#+.-_`，与等待来电互斥 |
| `--duration` | 1–60 秒，外呼默认 3，来电接听默认 5 |
| `--hold-after` | 外呼接通后第几秒保持，至少 1 且小于通话时长，保持 1 秒 |
| `--wait-incoming` | 1–120 秒，等待一次 INVITE |
| `--reject` | 486 或 603，拒接不产生通话媒体摘要 |
| `--live-audio` | 需编译 device-audio，使用默认硬件。单独编译功能不会开启麦克风输入 |

呼叫分支不使用注册探测的续订次数。检查 `call_summary` 的 codec、tx_packets、rx_packets、rx_lost、rx_jitter_ms、rx_audible_frames、rx_status、dtmf_sent 和 hold_cycles。两端有包却无声时检查静音、设备路由、SDP 方向和解码。只有对端实际听见并复述，才能确认该方向的人声通过。

## 5. 按最后一个成功事件定位

| 停止位置或报错 | 下一步 |
|---|---|
| `file_read`、`file_size`、`pin`、`identity` | 检查路径、1 MiB 上限、pin 格式、客户端链顺序和私钥格式。输入错误可能发生在联网前 |
| `Endpoint`、`Connect` | 确认第一个 IPv4 解析结果、路由、TCP 端口和防火墙 |
| Connected 后 `Prelude` | 检查模式、首包长度、设备 ID、密码字段和可选早期 APDU。此时还没完成 TLS |
| PreludeAccepted 后 `Certificate` | 核对 Tunnel 叶证书与 pin、服务端 CA、系统时间、名称和服务端是否请求客户端证书。v1 直接签发条件见 SBC 规范第 6 节 |
| `Tls` | 检查是否在正确边界升级、TLS 版本、握手超时、客户端密钥与证书是否匹配 |
| TlsVerified 后未 Ready | 检查 AUTH 长度、APDU 标识和对端是否已关闭。禁止回退明文 |
| `UdpBlocked` | 检查同一 IPv4 和端口、NAT、回显字节及尾 NUL。另看是否 Registered |
| Registering 后 `Reconfigure` | 对照 PBX 的认证结果。407 是挑战，认证后 403 时核对分机 AuthID 和 AuthPass。不要反复重试错误凭据 |
| Registered 后无声 | 确认已实际接通，区分测试音与硬件输入，比较两端计数和人声听感 |
| `Control` 或 `Timeout` | 记录最后事件，检查对端断开、设备打开错误和响应期限。单一错误名不足以定位根因 |

## 6. 可共享的验收记录

使用下表为每次测试单独留档。只保存事件、计数和匿名代号。不要上传原始帧、开通链接、域名、真实号码、认证头、密钥、令牌或带账户信息的截图。

| 项目 | 填写内容 |
|---|---|
| 环境 | UTC 时间、Git 提交、客户端构建、macOS 和 PBX 精确版本、内网或外网 |
| 配置 | App 或 SBC、文件或扫码、证书核验来源类别、是否发生轮换 |
| 注册 | 事件顺序、授予时长、续订次数、注销结果、其他 Contact 是否保留 |
| 通话 | A→B 或 B→A、应答及挂断方、编解码、设备或测试音、保持及 DTMF 结果 |
| 媒体 | 两端分别记录收发、丢包、抖动、有声帧，分别确认 A 听见 B 和 B 听见 A |
| 结论 | 已验证范围、未验证项、最后事件、错误类别、退出码和清理结果 |

[已有证据](examples/3cxsbc/mvp/README.md)区分了历史 PBX 实验、Git 提交说明和本地环回测试。请为新的实机结果创建独立记录，保留原始证据的归属。
