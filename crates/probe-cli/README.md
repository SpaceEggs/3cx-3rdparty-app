# 3cx-probe · Block 9

用于《3CX-App-Spec.zh-CN.md》§1 和 T01 的单次 IPv4 控制面实验。只在已授权的实验部署上运行。一次进程只尝试一个连接，不自动重连。配置、证书、私钥和指纹文件请放在仓库外的私有目录。不要将文件内容作为命令行参数。

## 仅分机配置

```sh
cargo run --locked -p probe-cli -- "$HOME/.3cx-lab/account.3cxconfig"
```

退出码 2 表示导入成功，但当前 APP 适配器没有经过验证的独立握手方式。此时不联网，不从分机号、EXTGUID、AuthID 或 APP 配置链接猜测 SBC 身份。这个结果也不能证明 PBX 拒绝独立接入。

## 额外 SBC 配置

```sh
lab="$HOME/.3cx-lab"
cargo run --locked -p probe-cli -- "$lab/account.3cxconfig" \
  --sbc "$lab/sbc.conf" --ca "$lab/server-ca.pem" \
  --chain "$lab/client-chain.pem" --key "$lab/client-key.pem" \
  --pin-file "$lab/server.sha256" --renewals 2
```

- 使用同一实验部署独立签发的 SBC 配置，格式见《3CX-SBC-Interop-Spec.md》§2。TunnelAddr 必须匹配服务器证书的 DNS 名或 IP。TCP 和 UDP 使用同一 IPv4 地址和 TunnelPort（通常为 5090）。PbxSipIP 用作 SIP 域，Contact 使用出站本机 IP 和 LocalSipPort。请为探针分配独立的本地 SIP 端口，避免与其他实例共用 Contact。
- 仅支持 TLS 1.3。通过受信渠道取得服务端 CA 和叶证书 DER 的 SHA-256 指纹文件（64 位十六进制，无冒号）。客户端 PEM 链按叶证书、签发 CA 顺序排列，密钥为匹配的未加密 PEM。服务器必须请求客户端证书。证书错误时检查名称、信任链、指纹和时钟。
- 默认请求注册 120 秒，有 RegistrationTime 时采用配置值。根据 200 响应中本机有效期的 80% 续订，默认成功续订两次后注销。指定 0 次可测试立即注销。Ctrl-C 会请求退出，已发起注册时尝试注销本机 Contact。断线或强制结束时无法保证 PBX 已清除绑定。
- 退出码 0 表示注册、指定次数的续订和注销均获确认。还需单独检查 UdpActive 和 UdpBlocked。UDP 不通时继续验证 SIP，不能据此认定媒体可用。退出码 1 表示失败，正常响应中断并完成注销后返回 130。
- 记录网络类型、是否使用额外 SBC 配置、事件顺序和退出码。成功仅证明该 SBC 组合可用。此工具不接听来电，不处理音频或推送。

## 本机验证

`cargo test --locked -p net-runtime -p probe-cli` 使用临时生成的证书和环回随机端口，无需部署文件。覆盖 TLS 双向认证、错误信任链、名称和指纹、APDU、407、两次续订及多 Contact 响应下的本机注销。
