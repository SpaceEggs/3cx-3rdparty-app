# SBC MVP 源码与注册证据

这组实验针对 PBX 20.0.10.1785，使用独立 SBC 开通配置和分机 SIP 身份。最直接的成功证据是 [04 的 L19–L23](logs/04-register-200ok.log.txt) 和 [05 的 L19–L22](logs/05-unregister-200ok.log.txt)。04 和 05 是两次运行，不能把它们拼成一条连续连接的日志。

## 实验记录

| 文件 | 关键观察 | 能支持的结论 |
|---|---|---|
| [01 前导与 TLS](logs/01-prelude-tls-auth.log.txt) | LAPK、SSA0 01、TLS 1.3、APDU、AUTH | 协议切换及控制消息收发成功 |
| [02 UDP 激活](logs/02-udp-activation.log.txt) | L15 发出挑战，L16 原始字节与发送值相同 | 本次 UDP 回显通过 |
| [03 认证失败](logs/03-register-403.log.txt) | 407，第二次 REGISTER 后 403 | 隧道已通，SIP 身份仍可能失败 |
| [04 注册成功](logs/04-register-200ok.log.txt) | 407，携带 Digest 的第二次 REGISTER 收到 200，有效期 3600 秒，随后出现 message-summary | 分机绑定成功 |
| [05 注销成功](logs/05-unregister-200ok.log.txt) | Expires 为 0，挑战后收到 200，未见 Contact | 本次注销事务成功 |

按原实验笔记，03 使用桥接身份，04 换为分机 AuthID 和密码。脱敏摘录本身只保留认证头是否存在，不包含可用于重复认证的数据。多设备情况下，其他 Contact 可能出现在注销响应中。

每行 L 编号对应原日志行。同一行可能拆成多个字段。摘录按白名单从前导、TLS 状态、UDP 比较结果及 Sip0 载荷中提取，保留协议标签、状态码、CSeq、有效期和 PBX 版本。`Contact absent` 和 `matches TX` 是解析结论。未收录真实端点、号码、GUID、口令、令牌、认证头、原始帧、配置、证书或私钥。

## 历史源码怎么读

- [probe_link.py.txt](probe_link.py.txt) 的 `parse_conf` 读取 Bridge 和 ProvLink，`main` 组织激活、分机认证及注销参数。
- [minimal_3cx_tunnel_client.py.txt](minimal_3cx_tunnel_client.py.txt) 的 `build_ysma_packet` 生成 SBC 首包，`maybe_send_udp_activation` 处理挑战，`build_register` 和 `maybe_send_digest_register` 构造两次 REGISTER。对照 04 和 05 查看有效期差异。

两份源码按文本归档，替换了部署默认值、本机路径及固定设备标识，并在文件开头阻止直接执行。保留历史逻辑用于审阅。旧版使用 `CERT_NONE`，可能通过命令行暴露凭据并输出完整帧。**请勿用它处理真实凭据。** 联调使用[当前 Rust 探针](../../../3CX-Integration-Guide.md)。

## 当前实现的证据范围

| 证据 | 可核实的范围 |
|---|---|
| `946ae65` | 提交说明记录 App Tunnel、v1 证书及 SIP 互通。此目录没有该次实机原始日志 |
| `c3f8d07`、`18b04ae`、`2352b13` | 实现呼叫、TLS RTP0、设备音频、呼入与保持等功能 |
| [本轮离线测试摘录](logs/rust-offline.txt) | Rust 基线 `12e74e0`，共 95 项通过，含 2 项编译失败预期测试。没有连接真实 PBX 或调用麦克风 |

以上证据不能确认两台真机双向人声已验收。新增实测请按[指南第 6 节](../../../3CX-Integration-Guide.md)记录独立结果。

```sh
# 从仓库根目录复跑
cargo test --offline --locked -p core-account -p core-transport -p core-sip -p core-media -p audio-engine -p net-runtime -p probe-cli
cargo check --offline --locked -p probe-cli --features device-audio
```

[App Tunnel 规范](../../../3CX-App-Tunnel-Spec.md) · [SBC 规范](../../../3CX-SBC-Interop-Spec.md)
