import AppKit
import WebKit
import CoreImage

// A fresh, single-origin WebKit session owns the password and any 2FA challenge.
// Only a user-approved device provisioning URL may leave this process.
struct Server {
    let origin: URL

    init?(_ input: String) {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, text.count < 512,
              text.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              !text.contains("\\"), !text.contains("@"), !text.contains("%"),
              let parts = URLComponents(string: text.contains("://") ? text : "https://" + text),
              parts.scheme?.lowercased() == "https", let host = parts.host, !host.isEmpty,
              parts.path.isEmpty || parts.path == "/", parts.query == nil,
              parts.fragment == nil || parts.fragment?.hasPrefix("/") == true,
              (1...65535).contains(parts.port ?? 443),
              var base = parts.url else { return nil }
        base = base.absoluteURL
        guard var clean = URLComponents(url: base, resolvingAgainstBaseURL: false) else { return nil }
        clean.fragment = nil
        clean.path = "/"
        guard let url = clean.url else { return nil }
        origin = url
    }

    func matches(_ url: URL) -> Bool {
        url.scheme?.lowercased() == "https" && url.host?.lowercased() == origin.host?.lowercased()
            && (url.port ?? 443) == (origin.port ?? 443) && url.user == nil && url.password == nil
    }

    func provisioningURL(_ payload: String) -> String? {
        let value = payload.trimmingCharacters(in: .whitespacesAndNewlines)
        var raw = value
        if value.hasPrefix("{") {
            guard let json = try? JSONSerialization.jsonObject(with: Data(value.utf8)) as? [String: Any],
                  let link = json["url"] as? String else { return nil }
            raw = link
        }
        guard raw.utf8.count <= 4096, !raw.contains("\\"), !raw.contains("#"),
              raw.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              let url = URL(string: raw), matches(url),
              !url.pathComponents.contains("..") else { return nil }
        let path = url.path.lowercased()
        guard path.hasPrefix("/provisioning/") || path.hasPrefix("/p/") ||
              path.hasPrefix("/p1/") || path.hasSuffix(".3cxconfig") else { return nil }
        return url.absoluteString
    }
}

@MainActor
final class LoginWindow: NSObject, NSWindowDelegate, WKNavigationDelegate {
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 700),
                                  styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
    private let address = NSTextField()
    private let message = NSTextField(wrappingLabelWithString: "")
    private let connect = NSButton(title: "继续", target: nil, action: nil)
    private let apps = NSButton(title: "打开应用页", target: nil, action: nil)
    private let finish = NSButton(title: "导入分机", target: nil, action: nil)
    private var server: Server?
    private let browser: WKWebView = {
        let settings = WKWebViewConfiguration()
        settings.websiteDataStore = .nonPersistent()
        settings.preferences.javaScriptCanOpenWindowsAutomatically = false
        return WKWebView(frame: .zero, configuration: settings)
    }()

    func open() {
        window.title = "登录 3CX"
        window.minSize = NSSize(width: 780, height: 600)
        window.isReleasedWhenClosed = false
        window.delegate = self
        browser.navigationDelegate = self
        address.placeholderString = "3CX 服务器地址，例如 pbx.example.com"
        address.cell?.usesSingleLineMode = true
        address.target = self
        address.action = #selector(start)
        address.setContentHuggingPriority(.defaultLow, for: .horizontal)
        connect.target = self
        connect.action = #selector(start)
        apps.target = self
        apps.action = #selector(openApps)
        finish.target = self
        finish.action = #selector(scan)
        apps.isEnabled = false
        finish.isEnabled = false
        let bar = NSStackView(views: [address, connect, apps, finish])
        bar.spacing = 10
        let content = window.contentView!
        for view in [bar, message, browser] {
            view.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(view)
        }
        message.textColor = .secondaryLabelColor
        message.stringValue = "输入公司 3CX 服务器地址。请仅在确认地址后，在下方 3CX 页面输入邮箱或分机号、密码和验证码。"
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 16),
            bar.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -16),
            bar.topAnchor.constraint(equalTo: content.topAnchor, constant: 14),
            message.leadingAnchor.constraint(equalTo: bar.leadingAnchor),
            message.trailingAnchor.constraint(equalTo: bar.trailingAnchor),
            message.topAnchor.constraint(equalTo: bar.bottomAnchor, constant: 10),
            browser.topAnchor.constraint(equalTo: message.bottomAnchor, constant: 12),
            browser.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            browser.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            browser.bottomAnchor.constraint(equalTo: content.bottomAnchor)
        ])
        window.center()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(address)
        NSApp.activate(ignoringOtherApps: true)
    }

    @objc private func start() {
        guard let target = Server(address.stringValue) else {
            message.stringValue = "请输入有效的 HTTPS 服务器地址，可包含端口。"
            return
        }
        server = target
        address.stringValue = target.origin.absoluteString
        address.isEditable = false
        connect.title = "重新加载"
        window.title = "登录 3CX · " + target.origin.absoluteString
        message.stringValue = "使用邮箱或分机号和密码登录，按提示完成两步验证。登录后打开应用页，显示手机应用的配置二维码，再点「导入分机」。"
        browser.load(URLRequest(url: target.origin))
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url, server?.matches(url) == true else {
            if action.targetFrame?.isMainFrame == true {
                message.stringValue = "已阻止跳转到其他服务器，请使用本机 3CX 账号登录。"
            }
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        apps.isEnabled = true
        finish.isEnabled = true
    }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        guard (error as NSError).code != NSURLErrorCancelled else { return }
        message.stringValue = "无法打开登录页。请检查服务器地址、网络和证书，或关闭窗口后重试。"
    }
    @objc private func openApps() {
        guard let base = server?.origin, let url = URL(string: "#/apps", relativeTo: base) else { return }
        browser.load(URLRequest(url: url.absoluteURL))
        message.stringValue = "选择手机应用并显示分机配置二维码。请勿使用双重验证绑定二维码。"
    }

    @objc private func scan() {
        guard let server, let current = browser.url, server.matches(current),
              current.fragment?.split(separator: "/").first == "apps" else {
            message.stringValue = "请先完成登录，再点「打开应用页」显示手机应用的分机二维码。"
            return
        }
        finish.isEnabled = false
        // Snapshot only this app's device setup view. Never capture the desktop or login form.
        browser.takeSnapshot(with: nil) { [weak self] image, _ in
            guard let self else { return }
            defer { self.finish.isEnabled = true }
            guard self.browser.url == current, let data = image?.tiffRepresentation,
                  let input = CIImage(data: data),
                  let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil,
                                            options: [CIDetectorAccuracy: CIDetectorAccuracyHigh]) else {
                self.message.stringValue = "页面已变化，请重新显示分机二维码后再试。"
                return
            }
            let links = Set(detector.features(in: input).compactMap { feature -> String? in
                guard let text = (feature as? CIQRCodeFeature)?.messageString else { return nil }
                return server.provisioningURL(text)
            })
            guard links.count == 1, let url = links.first else {
                self.message.stringValue = "未找到唯一且同源的分机二维码。请打开手机应用的配置页，确保二维码完整可见。"
                return
            }
            FileHandle.standardOutput.write(Data(url.utf8))
            NSApp.terminate(nil)
        }
    }
    func windowWillClose(_ notification: Notification) { NSApp.terminate(nil) }
}

#if LOGIN_TEST
let example = Server("pbx.example:5001")!
precondition(Server("http://pbx.example") == nil)
precondition(Server("https://someone@pbx.example") == nil)
precondition(Server("https://pbx.example:99999") == nil)
precondition(example.provisioningURL("otpauth://totp/Example") == nil)
precondition(example.provisioningURL("https://pbx.example/p/token") == nil)
precondition(example.provisioningURL("https://other.example:5001/p/token") == nil)
precondition(example.provisioningURL("https://pbx.example:5001/user") == nil)
precondition(example.provisioningURL("https://pbx.example:5001/p/token") != nil)
precondition(example.provisioningURL(#"{"url":"https://pbx.example:5001/p1/demo"}"#) != nil)
// Exercise the same Core Image path as a WebKit snapshot using a synthetic QR.
let generator = CIFilter(name: "CIQRCodeGenerator")!
let fixture = "https://pbx.example:5001/p1/device"
generator.setValue(Data(fixture.utf8), forKey: "inputMessage")
let code = generator.outputImage!.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
let canvas = CIImage(color: .white).cropped(to: code.extent.insetBy(dx: -48, dy: -48))
let raster = CIContext().createCGImage(code.composited(over: canvas), from: canvas.extent)!
let tiff = NSBitmapImageRep(cgImage: raster).tiffRepresentation!
let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil,
                          options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])!
let results = detector.features(in: CIImage(data: tiff)!).compactMap { feature -> String? in
    guard let text = (feature as? CIQRCodeFeature)?.messageString else { return nil }
    return example.provisioningURL(text)
}
precondition(results == [fixture])
#else
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let edit = NSMenu(title: "Edit")
for (title, selector, key) in [("剪切","cut:","x"),("复制","copy:","c"),("粘贴","paste:","v"),("全选","selectAll:","a")] {
    edit.addItem(withTitle: title, action: NSSelectorFromString(selector), keyEquivalent: key)
}
let menu = NSMenu()
let appItem = menu.addItem(withTitle: "Softphone", action: nil, keyEquivalent: "")
let appMenu = NSMenu()
appMenu.addItem(withTitle: "关闭登录", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "w")
appItem.submenu = appMenu
menu.addItem(withTitle: "Edit", action: nil, keyEquivalent: "").submenu = edit
app.mainMenu = menu
let controller = LoginWindow()
controller.open()
app.run()
#endif
