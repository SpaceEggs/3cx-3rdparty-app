use super::*;
use core_account::SecretString;
use std::collections::HashMap;
use zeroize::Zeroizing;

fn parameters(value: &str) -> Result<HashMap<String, String>> {
    let (scheme, mut rest) = value.split_once(' ').ok_or(Error::Challenge)?;
    if !scheme.eq_ignore_ascii_case("Digest") || !clean(rest) {
        return Err(Error::Challenge);
    }
    let mut params = HashMap::new();
    loop {
        let (name, v) = rest.split_once('=').ok_or(Error::Challenge)?;
        let name = name.trim().to_ascii_lowercase();
        let v = v.trim_start();
        let mut field = String::new();
        if let Some(v) = v.strip_prefix('"') {
            let mut chars = v.chars();
            loop {
                match chars.next().ok_or(Error::Challenge)? {
                    '"' => break,
                    '\\' => field.push(chars.next().ok_or(Error::Challenge)?),
                    c => field.push(c),
                }
            }
            rest = chars.as_str().trim_start();
        } else {
            let end = v.find(',').unwrap_or(v.len());
            field = v[..end].trim().into();
            if !token(&field) {
                return Err(Error::Challenge);
            }
            rest = &v[end..];
        }
        if !token(&name) || params.insert(name, field).is_some() {
            return Err(Error::Challenge);
        }
        if rest.is_empty() {
            return Ok(params);
        }
        rest = rest.strip_prefix(',').ok_or(Error::Challenge)?;
    }
}
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}
fn hash(data: String) -> Zeroizing<String> {
    let data = Zeroizing::new(data);
    let bytes = Zeroizing::new(md5_hex(data.as_bytes()));
    Zeroizing::new(std::str::from_utf8(&*bytes).unwrap().to_owned())
}
use core_transport::md5_hex;

pub struct Credentials {
    pub auth_id: SecretString,
    pub auth_pass: SecretString,
}
impl Credentials {
    /// Return the correct request header for this challenge. nc starts at one.
    pub fn authorization(
        &self,
        response: &Message,
        verb: &str,
        uri: &str,
        cnonce: &str,
        nc: u32,
    ) -> Result<(&'static str, String)> {
        let (source, dest) = match response.status() {
            Some(401) => ("WWW-Authenticate", "Authorization"),
            Some(407) => ("Proxy-Authenticate", "Proxy-Authorization"),
            _ => return Err(Error::Challenge),
        };
        let p = parameters(response.get(source).ok_or(Error::Challenge)?)?;
        let required = |key: &str| p.get(key).filter(|v| !v.is_empty()).ok_or(Error::Challenge);
        let realm = required("realm")?;
        let nonce = required("nonce")?;
        let user = self.auth_id.expose_secret();
        if !clean(user)
            || user.contains(':')
            || !token(verb)
            || !clean(uri)
            || p.get("algorithm")
                .is_some_and(|a| !a.eq_ignore_ascii_case("MD5"))
        {
            return Err(Error::Challenge);
        }
        let ha1 = hash(format!("{user}:{realm}:{}", self.auth_pass.expose_secret()));
        let ha2 = hash(format!("{verb}:{uri}"));
        let mut extras = String::new();
        let mut middle = String::new();
        if let Some(qop) = p.get("qop") {
            if !qop
                .split(',')
                .any(|q| q.trim().eq_ignore_ascii_case("auth"))
                || nc == 0
                || !clean(cnonce)
            {
                return Err(Error::Challenge);
            }
            middle = format!(":{nc:08x}:{cnonce}:auth");
            extras = format!(", qop=auth, nc={nc:08x}, cnonce={}", quote(cnonce));
        }
        if let Some(o) = p.get("opaque") {
            extras.push_str(&format!(", opaque={}", quote(o)))
        }
        let digest = hash(format!("{}:{nonce}{middle}:{}", &*ha1, &*ha2));
        Ok((dest,format!("Digest username={}, realm={}, nonce={}, uri={}, response=\"{}\", algorithm=MD5{extras}",quote(user),quote(realm),quote(nonce),quote(uri),&*digest)))
    }
}
