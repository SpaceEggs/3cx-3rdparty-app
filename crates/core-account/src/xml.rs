//! Pure-Rust strict streaming XML parser for 3CX `.3cxconfig` documents.
//! Zero unsafe code, zero C dependencies (portable across macOS, Windows, iOS, Android).
//! Rejects DTD, external/unknown entities, namespaces, duplicate critical fields,
//! oversized inputs, and malformed markup.

use crate::{ImportError as Error, SecretString};
use std::collections::HashMap;

pub(crate) type Fields = HashMap<String, SecretString>;

const MAX_DEPTH: usize = 32;

const SCALARS: &[&str] = &[
    "Extension",
    "EXTGUID",
    "AccountName",
    "AuthID",
    "AuthPass",
    "PBXPublicAddr",
    "PBXLocalAddr",
    "PBXSipPort",
    "UseTunnel",
    "TunnelPort",
    "TunnelPass",
    "ConfigVersion",
    "PbxVersion",
    "CryptoVersion",
    "ProvLink",
    "ProvLinkExternal",
    "RefreshToken",
    "MyPhoneServer",
    "MyPhoneServerPort",
    "ReprovisionOnStartup",
    "RegistrationTime",
    "RTPTransport",
    "SIPTransport",
    "DtmfPayload",
    "DtmfPayloadType",
    "DtmfRFC2833",
    "DtmfInband",
    "DtmfSipinfo",
];

fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn unescape_text(raw: &str, out: &mut String) -> Result<(), Error> {
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after.find(';').ok_or(Error::MalformedXml)?;
        let ent = &after[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if ent.starts_with('#') => {
                let code = if let Some(hex) = ent.strip_prefix("#x") {
                    if hex.is_empty() {
                        return Err(Error::MalformedXml);
                    }
                    u32::from_str_radix(hex, 16).map_err(|_| Error::MalformedXml)?
                } else {
                    let dec = &ent[1..];
                    if dec.is_empty() {
                        return Err(Error::MalformedXml);
                    }
                    dec.parse::<u32>().map_err(|_| Error::MalformedXml)?
                };
                if code == 0 {
                    return Err(Error::MalformedXml);
                }
                let ch = char::from_u32(code).ok_or(Error::MalformedXml)?;
                out.push(ch);
            }
            _ => return Err(Error::MalformedXml),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(())
}

struct Cursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rem(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.rem().as_bytes().first() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.rem().starts_with(pat)
    }

    fn parse_name(&mut self) -> Result<&'a str, Error> {
        let bytes = self.rem().as_bytes();
        if bytes.is_empty() || !is_name_start(bytes[0]) {
            return Err(Error::MalformedXml);
        }
        let mut len = 1;
        while len < bytes.len() && is_name_char(bytes[len]) {
            len += 1;
        }
        let name = &self.rem()[..len];
        // Explicitly disallow namespaces and colons.
        if bytes.get(len) == Some(&b':') || name == "xmlns" {
            return Err(Error::MalformedXml);
        }
        self.pos += len;
        Ok(name)
    }

    fn skip_attributes(&mut self) -> Result<bool, Error> {
        loop {
            let before = self.pos;
            self.skip_ws();
            if self.starts_with("/>") {
                self.pos += 2;
                return Ok(true);
            }
            if self.starts_with(">") {
                self.pos += 1;
                return Ok(false);
            }
            if self.pos == before || self.is_eof() {
                return Err(Error::MalformedXml);
            }
            let _attr_name = self.parse_name()?;
            self.skip_ws();
            if !self.starts_with("=") {
                return Err(Error::MalformedXml);
            }
            self.pos += 1;
            self.skip_ws();
            let quote = match self.rem().as_bytes().first().copied() {
                Some(q @ (b'"' | b'\'')) => {
                    self.pos += 1;
                    q as char
                }
                _ => return Err(Error::MalformedXml),
            };
            let end = self.rem().find(quote).ok_or(Error::MalformedXml)?;
            let val = &self.rem()[..end];
            if val.contains('<') {
                return Err(Error::MalformedXml);
            }
            let mut decoded = String::new();
            unescape_text(val, &mut decoded)?;
            self.pos += end + 1;
        }
    }
}

pub(crate) fn read(bytes: &[u8]) -> Result<Fields, Error> {
    use Error::MalformedXml as Bad;

    if bytes.len() > crate::MAX_SIZE {
        return Err(Error::TooLarge);
    }
    let input = std::str::from_utf8(bytes).map_err(|_| Bad)?;
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    if input.contains('\0') {
        return Err(Bad);
    }
    let upper = input.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(Bad);
    }

    let mut cur = Cursor::new(input);
    cur.skip_ws();
    if cur.starts_with("<?xml") {
        let end = cur.rem().find("?>").ok_or(Bad)?;
        cur.pos += end + 2;
    }

    let mut fields = Fields::new();
    let mut stack: Vec<String> = Vec::new();
    let mut current: Option<(String, usize)> = None;
    let mut seen_root = false;
    let mut closed_root = false;

    while !cur.is_eof() {
        if cur.starts_with("<!--") {
            cur.pos += 4;
            let end = cur.rem().find("-->").ok_or(Bad)?;
            if cur.rem()[..end].contains("--") {
                return Err(Bad);
            }
            cur.pos += end + 3;
            continue;
        }
        if cur.starts_with("<![CDATA[") {
            if stack.is_empty() {
                return Err(Bad);
            }
            cur.pos += 9;
            let end = cur.rem().find("]]>").ok_or(Bad)?;
            let cdata = &cur.rem()[..end];
            if let Some((key, _)) = &current {
                fields.get_mut(key).ok_or(Bad)?.0.push_str(cdata);
            } else if stack.len() == 1 && !cdata.trim().is_empty() {
                return Err(Bad);
            }
            cur.pos += end + 3;
            continue;
        }
        if cur.starts_with("<?") || cur.starts_with("<!") {
            return Err(Bad);
        }
        if cur.starts_with("</") {
            cur.pos += 2;
            let name = cur.parse_name()?;
            cur.skip_ws();
            if !cur.starts_with(">") {
                return Err(Bad);
            }
            cur.pos += 1;
            let expected = stack.pop().ok_or(Bad)?;
            if expected != name {
                return Err(Bad);
            }
            let closed_depth = stack.len();
            if current
                .as_ref()
                .is_some_and(|(_, level)| closed_depth == *level)
            {
                current = None;
            }
            if stack.is_empty() {
                closed_root = true;
            }
            continue;
        }
        if cur.starts_with("<") {
            if closed_root {
                return Err(Bad);
            }
            cur.pos += 1;
            let name = cur.parse_name()?;
            let self_closing = cur.skip_attributes()?;
            let depth = stack.len();
            if depth > MAX_DEPTH {
                return Err(Bad);
            }

            if depth == 0 {
                if seen_root || name != "tconfig" {
                    return Err(Bad);
                }
                seen_root = true;
            } else if name == "tconfig" {
                return Err(Bad);
            } else if let Some((parent, level)) = &current {
                if !matches!(parent.as_str(), "Codecs" | "ExtCodecs")
                    || name != "Codec"
                    || depth != level + 1
                {
                    return Err(Bad);
                }
                fields.get_mut(parent).ok_or(Bad)?.0.push(',');
            } else if SCALARS.contains(&name) || matches!(name, "Codecs" | "ExtCodecs") {
                if fields
                    .insert(name.into(), SecretString::new(String::new()))
                    .is_some()
                {
                    return Err(Error::DuplicateField);
                }
                // Do not accept credentials smuggled inside ignored metadata.
                if depth != 1 {
                    return Err(Bad);
                }
                if !self_closing {
                    current = Some((name.into(), depth));
                }
            }

            if !self_closing {
                stack.push(name.into());
            } else if depth == 0 {
                closed_root = true;
            }
            continue;
        }

        // Character data until next '<'
        let next_lt = cur.rem().find('<').unwrap_or(cur.rem().len());
        let raw_text = &cur.rem()[..next_lt];
        cur.pos += next_lt;
        if raw_text.contains("]]>") {
            return Err(Bad);
        }
        if stack.is_empty() {
            if !raw_text.trim().is_empty() {
                return Err(Bad);
            }
            continue;
        }
        let mut decoded = String::new();
        unescape_text(raw_text, &mut decoded)?;
        if let Some((key, _)) = &current {
            fields.get_mut(key).ok_or(Bad)?.0.push_str(&decoded);
        } else if stack.len() == 1 && !decoded.trim().is_empty() {
            return Err(Bad);
        }
    }

    if !seen_root || !closed_root || !stack.is_empty() || current.is_some() {
        return Err(Bad);
    }
    Ok(fields)
}
