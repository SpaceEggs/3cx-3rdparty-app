import Foundation

// One short-lived session per sign-in. Only private stdin/stdout carry requests
// and responses. A second-factor submission contains only the verification code.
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
@main struct LoginApp {
    static func reply(_ object: [String: String]) {
        guard var data = try? JSONSerialization.data(withJSONObject: object) else { return }
        data.append(0x0A)
        FileHandle.standardOutput.write(data)
    }

    static func request() -> [String: String]? {
        guard let line = readLine(), line.utf8.count < 32768 else { return nil }
        return try? JSONDecoder().decode([String: String].self, from: Data(line.utf8))
    }

    @MainActor static func main() async {
        guard let first = request(), let server = Server(first["server"] ?? "") else {
            return reply(["status": "error", "message": "请填写有效的 HTTPS 服务器地址。"])
        }
        guard let username = first["username"]?.trimmingCharacters(in: .whitespacesAndNewlines),
              !username.isEmpty, let password = first["password"], !password.isEmpty else {
            return reply(["status": "error", "message": "请填写用户名和密码。"])
        }
        let session = PBXLogin.session()
        defer { session.invalidateAndCancel() }
        let api = PBXLogin { request in
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse, data.count <= 262144 else {
                throw LoginFailure.unsupported
            }
            return (data, http.statusCode)
        }
        var code = ""
        while true {
            do {
                switch try await api.signIn(server: server, username: username, password: password, code: code) {
                case .configured(let url):
                    return reply(["status": "configured", "url": url.absoluteString])
                case .challenge:
                    reply(["status": "challenge"])
                }
            } catch LoginFailure.code {
                reply(["status": "challenge", "message": LoginFailure.code.message])
            } catch let failure as LoginFailure {
                return reply(["status": "error", "message": failure.message])
            } catch {
                return reply(["status": "error", "message": "无法连接服务器。请检查服务器地址、网络和证书。"])
            }
            guard let next = request(), next.count == 1,
                  let pin = next["code"]?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !pin.isEmpty else { return }
            code = pin
        }
    }
}
#endif
