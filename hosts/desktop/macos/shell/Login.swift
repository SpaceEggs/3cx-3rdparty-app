import AppKit
import Foundation

// Passwords, second factors and session cookies stay inside this short-lived
// native process. The only output is the signed-in user's provisioning URL.
struct Server: Sendable {
    let origin: URL

    init?(_ input: String) {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, text.count < 512,
              text.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              !text.contains("\\"), !text.contains("@"), !text.contains("%"),
              var parts = URLComponents(string: text.contains("://") ? text : "https://" + text),
              parts.scheme?.lowercased() == "https", let host = parts.host, !host.isEmpty,
              parts.path.isEmpty || parts.path == "/", parts.query == nil,
              parts.fragment == nil || parts.fragment?.hasPrefix("/") == true,
              (1...65535).contains(parts.port ?? 443) else { return nil }
        parts.scheme = "https"
        parts.fragment = nil
        parts.path = "/"
        guard let url = parts.url else { return nil }
        origin = url
    }

    func provisioningURL(_ raw: String) -> URL? {
        guard raw.utf8.count <= 4000, !raw.contains("\\"), !raw.contains("#"),
              raw.rangeOfCharacter(from: .whitespacesAndNewlines) == nil,
              raw.hasPrefix("/") || raw.lowercased().hasPrefix("https://"),
              !raw.hasPrefix("//"),
              let url = URL(string: raw, relativeTo: origin)?.absoluteURL,
              url.absoluteString.utf8.count <= 4096,
              url.scheme?.lowercased() == "https", url.host?.lowercased() == origin.host?.lowercased(),
              (url.port ?? 443) == (origin.port ?? 443), url.user == nil, url.password == nil,
              !url.pathComponents.contains("..") else { return nil }
        let path = url.path.lowercased()
        guard path.hasPrefix("/provisioning/") || path.hasPrefix("/p/") ||
              path.hasPrefix("/p1/") || path.hasSuffix(".3cxconfig") else { return nil }
        return url
    }
}

enum LoginFailure: Error {
    case credentials, code, limited, unsupported, configuration, forbidden
    var message: String {
        switch self {
        case .credentials: return "登录失败，请检查用户名和密码。"
        case .code: return "验证码无效或已过期，请输入最新验证码。"
        case .limited: return "服务器限制了登录频率，请稍后再试。"
        case .unsupported: return "服务器没有返回有效的登录结果，请检查 3CX 地址和版本。"
        case .configuration: return "未能获取分机配置，请检查服务器版本和分机配置权限。"
        case .forbidden: return "此账号没有获取分机配置的权限，请联系管理员。"
        }
    }
}

enum LoginResult: Equatable, Sendable {
    case challenge
    case configured(URL)
}

final class NoRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

@MainActor struct PBXLogin {
    typealias Transport = @MainActor (URLRequest) async throws -> (Data, Int)
    let send: Transport

    static func session() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.urlCredentialStorage = nil
        config.timeoutIntervalForRequest = 20
        config.timeoutIntervalForResource = 35
        return URLSession(configuration: config, delegate: NoRedirect(), delegateQueue: nil)
    }

    func signIn(server: Server, username: String, password: String, code: String) async throws -> LoginResult {
        var login = URLRequest(url: server.origin.appendingPathComponent("webclient/api/Login/GetAccessToken"))
        login.httpMethod = "POST"
        login.setValue("application/json", forHTTPHeaderField: "Content-Type")
        login.setValue("application/json", forHTTPHeaderField: "Accept")
        login.httpBody = try JSONSerialization.data(withJSONObject: [
            "Username": username, "Password": password, "SecurityCode": code
        ])
        let (data, status) = try await send(login)
        if status == 429 { throw LoginFailure.limited }
        guard [200, 400, 401, 403].contains(status) else { throw LoginFailure.unsupported }
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        let result = (object?["Status"] as? String ?? "").lowercased()
        let requiresCode = ["twofactor", "2fa", "securitycode", "totp", "otp", "mfa"].contains { result.contains($0) }
        if requiresCode || (result != "authsuccess" && object?["TwoFactorAuth"] is [String: Any]) {
            if !code.isEmpty { throw LoginFailure.code }
            return .challenge
        }
        guard status == 200, result == "authsuccess" else {
            if status == 200 && result.isEmpty { throw LoginFailure.unsupported }
            throw code.isEmpty ? LoginFailure.credentials : LoginFailure.code
        }
        guard let token = (object?["Token"] as? [String: Any])?["access_token"] as? String,
              !token.isEmpty, token.rangeOfCharacter(from: .whitespacesAndNewlines) == nil else {
            throw LoginFailure.unsupported
        }
        try Task.checkCancellation()
        var request = URLRequest(url: server.origin.appendingPathComponent("xapi/v1/MyUser/Pbx.GenerateProvLink()"))
        request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let (payload, response) = try await send(request)
        if response == 403 { throw LoginFailure.forbidden }
        guard response == 200,
              let value = (try? JSONSerialization.jsonObject(with: payload)) as? [String: Any],
              let path = value["value"] as? String,
              let url = server.provisioningURL(path) else { throw LoginFailure.configuration }
        return .configured(url)
    }
}

#if LOGIN_TEST
@main struct Tests {
    static func main() async throws {
        let server = Server("pbx.example:5001")!
        precondition(Server("http://pbx.example") == nil)
        precondition(Server("https://someone@pbx.example") == nil)
        precondition(Server("https://pbx.example:99999") == nil)
        precondition(server.provisioningURL("https://pbx.example/p/token") == nil)
        precondition(server.provisioningURL("//other.example:5001/p/token") == nil)
        precondition(server.provisioningURL("https://other.example:5001/p/token") == nil)
        precondition(server.provisioningURL("/user") == nil)
        for challenge in [false, true] {
            var steps = 0
            let api = PBXLogin { request in
                steps += 1
                if request.httpMethod == "POST" {
                    precondition(request.url?.path == "/webclient/api/Login/GetAccessToken")
                    let form = try JSONSerialization.jsonObject(with: request.httpBody!) as! [String: String]
                    precondition(form["Password"] == " test " && form["Username"] == "100")
                    if challenge && steps == 1 {
                        precondition(form["SecurityCode"] == "")
                        return (Data(#"{"Status":"TwoFactorAuthRequired"}"#.utf8), 200)
                    }
                    precondition(form["SecurityCode"] == (challenge ? "012345" : ""))
                    return (Data(#"{"Status":"AuthSuccess","Token":{"access_token":"test"}}"#.utf8), 200)
                }
                precondition(request.url?.path == "/xapi/v1/MyUser/Pbx.GenerateProvLink()")
                precondition(request.value(forHTTPHeaderField:"Authorization") == "Bearer test")
                return (Data(#"{"value":"/p1/DeviceTest"}"#.utf8), 200)
            }
            var result = try await api.signIn(server: server, username: "100", password: " test ", code: "")
            if challenge {
                precondition(result == .challenge && steps == 1)
                result = try await api.signIn(server: server, username: "100", password: " test ", code: "012345")
            }
            precondition(result == .configured(URL(string: "https://pbx.example:5001/p1/DeviceTest")!))
            precondition(steps == (challenge ? 3 : 2))
        }
        for (status, body, code, expected) in [
            (401, "AuthFailed", "", LoginFailure.credentials),
            (200, "TwoFactorAuthRequired", "000000", .code),
            (429, "AuthFailed", "", .limited),
            (200, "AuthSuccess", "", .unsupported)
        ] {
            let api = PBXLogin { _ in (try JSONSerialization.data(withJSONObject:["Status":body]), status) }
            do {
                _ = try await api.signIn(server: server, username: "100", password: "test", code: code)
                fatalError("Expected rejection")
            } catch let error as LoginFailure { precondition(error == expected) }
        }
        print("Password, 2FA, provisioning and error cases passed")
    }
}
#else
@MainActor
final class LoginWindow: NSObject, NSWindowDelegate {
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 420, height: 388),
                                  styleMask: [.titled, .closable], backing: .buffered, defer: false)
    private let address = NSTextField()
    private let username = NSTextField()
    private let password = NSSecureTextField()
    private let code = NSTextField()
    private let message = NSTextField(wrappingLabelWithString: "")
    private let submit = NSButton(title: "登录", target: nil, action: nil)
    private let back = NSButton(title: "返回", target: nil, action: nil)
    private let stack = NSStackView()
    private var session = PBXLogin.session()
    private var challenge = false
    private var task: Task<Void, Never>?

    func open() {
        window.title = "Softphone 登录"
        window.isReleasedWhenClosed = false
        window.delegate = self
        let content = window.contentView!
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 30),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -30),
            stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 26)
        ])
        for (field, title) in [(address, "服务器地址"), (username, "用户名"), (password, "密码"), (code, "验证码")] {
            field.setAccessibilityLabel(title)
            field.controlSize = .large
            field.bezelStyle = .roundedBezel
            field.cell?.usesSingleLineMode = true
            field.target = self
            field.action = #selector(advance)
        }
        address.placeholderString = "服务器地址，例如 pbx.example.com"
        username.placeholderString = "用户名（分机号或邮箱）"
        password.placeholderString = "密码"
        code.placeholderString = "输入验证码"
        message.font = .systemFont(ofSize: 13)
        message.preferredMaxLayoutWidth = 360
        submit.target = self
        submit.action = #selector(login)
        submit.keyEquivalent = "\r"
        submit.controlSize = .large
        back.target = self
        back.action = #selector(reset)
        showStep(false)
        window.center()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(address)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func showStep(_ verify: Bool) {
        challenge = verify
        for view in stack.arrangedSubviews { stack.removeArrangedSubview(view); view.removeFromSuperview() }
        let title = NSTextField(labelWithString: verify ? "两步验证" : "登录 3CX")
        title.font = .boldSystemFont(ofSize: 23)
        stack.addArrangedSubview(title)
        let fields: [NSTextField] = verify ? [code] : [address, username, password]
        for field in fields {
            stack.addArrangedSubview(field)
            field.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
            field.heightAnchor.constraint(equalToConstant: 38).isActive = true
        }
        stack.addArrangedSubview(message)
        message.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        message.textColor = .secondaryLabelColor
        message.stringValue = verify ? "请输入此账号的两步验证代码。" : "登录成功后将自动配置并注册分机。"
        submit.title = verify ? "验证并登录" : "登录"
        stack.addArrangedSubview(submit)
        submit.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        if verify { stack.addArrangedSubview(back) }
        window.makeFirstResponder(verify ? code : address)
    }

    @objc private func advance(_ sender: NSTextField) {
        if sender === address { window.makeFirstResponder(username) }
        else if sender === username { window.makeFirstResponder(password) }
        else { login() }
    }

    @objc private func reset() {
        guard task == nil else { return }
        session.invalidateAndCancel()
        session = PBXLogin.session()
        password.stringValue = ""
        code.stringValue = ""
        showStep(false)
    }

    private func error(_ text: String) {
        message.textColor = .systemRed
        message.stringValue = text
    }

    @objc private func login() {
        guard task == nil else { return }
        guard let server = Server(address.stringValue) else { return error("请填写有效的 HTTPS 服务器地址。") }
        let user = username.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !user.isEmpty && !password.stringValue.isEmpty else { return error("请填写用户名和密码。") }
        let pin = code.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !challenge || !pin.isEmpty else { return error("请输入验证码。") }
        let session = self.session
        let api = PBXLogin { request in
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse, data.count <= 262144 else {
                throw LoginFailure.unsupported
            }
            return (data, http.statusCode)
        }
        message.stringValue = "正在验证账号并获取分机配置…"
        message.textColor = .secondaryLabelColor
        for view in [address, username, password, code, submit, back] { view.isEnabled = false }
        task = Task {
            defer {
                task = nil
                for view in [address, username, password, code, submit, back] { view.isEnabled = true }
                if challenge { window.makeFirstResponder(code) }
            }
            do {
                let result = try await api.signIn(server: server, username: user, password: password.stringValue, code: pin)
                try Task.checkCancellation()
                switch result {
                case .challenge:
                    showStep(true)
                case .configured(let url):
                    password.stringValue = ""
                    code.stringValue = ""
                    FileHandle.standardOutput.write(Data(url.absoluteString.utf8))
                    NSApp.terminate(nil)
                }
            } catch let failure as LoginFailure {
                code.stringValue = ""
                self.error(failure.message)
            } catch {
                self.error("无法连接服务器。请检查服务器地址、网络和证书。")
            }
        }
    }

    func windowWillClose(_ notification: Notification) {
        task?.cancel()
        session.invalidateAndCancel()
        password.stringValue = ""
        code.stringValue = ""
        NSApp.terminate(nil)
    }
}

@main struct LoginApp {
    @MainActor static func main() {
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
        withExtendedLifetime(controller) { app.run() }
    }
}
#endif
