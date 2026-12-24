# 3cx-probe

一次运行只尝试一个 IPv4 连接。只传分机文件时进行离线检查，返回码 0 时仍需检查 `configured`。提供CA、客户端证书链及私钥后默认使用 App Tunnel。追加 `--sbc` 可用独立 SBC 配置测试注册或外呼。失败时不会切换模式。

[隧道联调与报文判读](../../3CX-Integration-Guide.md) · [App Tunnel](../../3CX-App-Tunnel-Spec.md) · [SBC Tunnel](../../3CX-SBC-Interop-Spec.md) · [历史实验](../../examples/3cxsbc/mvp/README.md)

[离线测试摘录](../../examples/3cxsbc/mvp/logs/rust-offline.txt)

从仓库根目录执行。第一个命令只显示帮助，第二个不连接 PBX。

```sh
lab="$HOME/.3cx-lab"
cargo run --locked -p probe-cli -- --help
cargo run --locked -p probe-cli -- "$lab/account.3cxconfig"
```

准备好已核验的 TLS 身份后，下列命令会在测试 PBX 实际注册并立即注销。续订测试将 0 改为 2。不要把机密值放在命令行，参数传文件路径。

```sh
cargo run --locked -p probe-cli -- "$lab/account.3cxconfig" \
  --ca "$lab/ca.pem" --chain "$lab/chain.pem" \
  --key "$lab/key.pem" --renewals 0
```

可选参数 `--pin-file "$lab/pin.sha256"` 启用服务端叶证书固定。探针只读取显式指定的指纹文件。指定后文件缺失、格式错误或不匹配均会失败。普通证书仍校验主机名。无 pin 的 X.509 v1 兼容路径要求受信 CA 直接签发并验证有效期和签名，但不能区分同一 CA 签发的不同 PBX 身份。已有可信指纹时建议继续使用。

外呼用 `--dial`，来电测试用 `--wait-incoming`，后者只走 App Tunnel。使用设备音频需要在 Cargo 参数分隔符前指定 `--features device-audio`，在探针参数中加 `--live-audio`。未启用硬件时使用测试音频。`Registered` 只确认信令，请另外核对媒体统计和两端听感。
