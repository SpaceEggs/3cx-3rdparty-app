//! SIP in-dialog call control helpers: Hold/Resume (re-INVITE), Blind & Attended
//! REFER transfer (RFC 3515 / RFC 3891), and incoming INVITE plans.
use crate::{Error, Result};
use core_sip::Message;
use std::{net::Ipv4Addr, time::Duration};

#[derive(Debug, Clone)]
pub enum IncomingAction {
    Answer {
        duration: Duration,
        dtmf: Option<String>,
        live_audio: bool,
    },
    Reject(u16),
}

#[derive(Debug, Clone)]
pub struct IncomingPlan {
    pub wait: Duration,
    pub action: IncomingAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdpDirection {
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}
impl SdpDirection {
    pub fn as_attr(self) -> &'static str {
        match self {
            Self::SendRecv => "a=sendrecv",
            Self::SendOnly => "a=sendonly",
            Self::RecvOnly => "a=recvonly",
            Self::Inactive => "a=inactive",
        }
    }
}

/// Rewrite or append the SDP media direction attribute and bump the `o=` session
/// version for an in-dialog re-INVITE (RFC 3264 §8).
pub fn sdp_with_direction(sdp: &str, dir: SdpDirection, version_bump: u64) -> String {
    let mut out = String::with_capacity(sdp.len() + 16);
    let mut replaced_dir = false;
    for line in sdp.split("\r\n") {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("o=") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() == 6 {
                if let Ok(ver) = parts[2].parse::<u64>() {
                    out.push_str(&format!(
                        "o={} {} {} {} {} {}\r\n",
                        parts[0],
                        parts[1],
                        ver.saturating_add(version_bump),
                        parts[3],
                        parts[4],
                        parts[5]
                    ));
                    continue;
                }
            }
        }
        if matches!(
            line,
            "a=sendrecv" | "a=sendonly" | "a=recvonly" | "a=inactive"
        ) {
            out.push_str(dir.as_attr());
            out.push_str("\r\n");
            replaced_dir = true;
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !replaced_dir {
        out.push_str(dir.as_attr());
        out.push_str("\r\n");
    }
    out
}

/// Active SIP dialog coordinates needed for in-dialog re-INVITE, REFER, and BYE.
#[derive(Debug, Clone)]
pub struct Dialog {
    pub call_id: String,
    pub local_aor_with_tag: String,
    pub remote_aor_with_tag: String,
    pub remote_target: String,
    pub local_contact: String,
    pub local_ip: Ipv4Addr,
    pub sip_port: u16,
    pub cseq: u32,
}

impl Dialog {
    pub fn build_reinvite(&mut self, branch: &str, sdp: &str) -> Result<Message> {
        self.cseq += 1;
        Message::request("INVITE", &self.remote_target)?
            .header(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{};branch={branch};rport",
                    self.local_ip, self.sip_port
                ),
            )?
            .header("Max-Forwards", "70")?
            .header("From", &self.local_aor_with_tag)?
            .header("To", &self.remote_aor_with_tag)?
            .header("Call-ID", &self.call_id)?
            .header("CSeq", format!("{} INVITE", self.cseq))?
            .header("Contact", &self.local_contact)?
            .with_body("application/sdp", sdp.as_bytes())
            .map_err(Into::into)
    }

    pub fn build_ack(&self, seq: u32, branch: &str) -> Result<Message> {
        Message::request("ACK", &self.remote_target)?
            .header(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{};branch={branch};rport",
                    self.local_ip, self.sip_port
                ),
            )?
            .header("Max-Forwards", "70")?
            .header("From", &self.local_aor_with_tag)?
            .header("To", &self.remote_aor_with_tag)?
            .header("Call-ID", &self.call_id)?
            .header("CSeq", format!("{seq} ACK"))
            .map_err(Into::into)
    }

    pub fn build_bye(&mut self, branch: &str) -> Result<Message> {
        self.cseq += 1;
        Message::request("BYE", &self.remote_target)?
            .header(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{};branch={branch};rport",
                    self.local_ip, self.sip_port
                ),
            )?
            .header("Max-Forwards", "70")?
            .header("From", &self.local_aor_with_tag)?
            .header("To", &self.remote_aor_with_tag)?
            .header("Call-ID", &self.call_id)?
            .header("CSeq", format!("{} BYE", self.cseq))
            .map_err(Into::into)
    }

    /// RFC 3515 blind transfer (`Refer-To: <sip:target@domain>`).
    pub fn build_refer_blind(
        &mut self,
        branch: &str,
        target_uri: &str,
        referred_by: &str,
    ) -> Result<Message> {
        self.build_refer_raw(branch, &format!("<{target_uri}>"), referred_by)
    }

    /// RFC 3515 + RFC 3891 attended (consult) transfer with percent-encoded `Replaces`.
    pub fn build_refer_attended(
        &mut self,
        branch: &str,
        consult_target_uri: &str,
        consult_call_id: &str,
        consult_remote_tag: &str,
        consult_local_tag: &str,
        referred_by: &str,
    ) -> Result<Message> {
        let replaces_raw =
            format!("{consult_call_id};to-tag={consult_remote_tag};from-tag={consult_local_tag}");
        let encoded = pct_encode_header_param(&replaces_raw);
        let refer_to = format!("<{consult_target_uri}?Replaces={encoded}>");
        self.build_refer_raw(branch, &refer_to, referred_by)
    }

    fn build_refer_raw(
        &mut self,
        branch: &str,
        refer_to: &str,
        referred_by: &str,
    ) -> Result<Message> {
        self.cseq += 1;
        Message::request("REFER", &self.remote_target)?
            .header(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{};branch={branch};rport",
                    self.local_ip, self.sip_port
                ),
            )?
            .header("Max-Forwards", "70")?
            .header("From", &self.local_aor_with_tag)?
            .header("To", &self.remote_aor_with_tag)?
            .header("Call-ID", &self.call_id)?
            .header("CSeq", format!("{} REFER", self.cseq))?
            .header("Contact", &self.local_contact)?
            .header("Refer-To", refer_to)?
            .header("Referred-By", referred_by)
            .map_err(Into::into)
    }
}

fn pct_encode_header_param(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferProgress {
    Trying(u16),
    Succeeded(u16),
    Failed(u16),
}

/// Parse RFC 3515 `NOTIFY` (`Event: refer`, `Content-Type: message/sipfrag`) status code.
pub fn parse_refer_notify(msg: &Message) -> Result<Option<TransferProgress>> {
    if msg.method() != Some("NOTIFY") || msg.event() != Some("refer") {
        return Ok(None);
    }
    let body = std::str::from_utf8(msg.body()).map_err(|_| Error::Sip)?;
    let first = body.lines().next().unwrap_or_default().trim();
    let Some(rest) = first.strip_prefix("SIP/2.0 ") else {
        return Err(Error::Sip);
    };
    let code: u16 = rest
        .split_whitespace()
        .next()
        .ok_or(Error::Sip)?
        .parse()
        .map_err(|_| Error::Sip)?;
    Ok(Some(match code {
        100..=199 => TransferProgress::Trying(code),
        200..=299 => TransferProgress::Succeeded(code),
        300..=699 => TransferProgress::Failed(code),
        _ => return Err(Error::Sip),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dialog() -> Dialog {
        Dialog {
            call_id: "call-1@localhost".into(),
            local_aor_with_tag: "<sip:205@pbx.invalid:5060>;tag=loc1".into(),
            remote_aor_with_tag: "<sip:999@pbx.invalid:5060>;tag=rem1".into(),
            remote_target: "sip:999@127.0.0.1:5060".into(),
            local_contact: "<sip:205@192.0.2.10:5060>".into(),
            local_ip: Ipv4Addr::new(192, 0, 2, 10),
            sip_port: 5060,
            cseq: 2,
        }
    }

    #[test]
    fn sdp_direction_rewrites_and_bumps_session_version() {
        let base = "v=0\r\no=- 1001 1 IN IP4 192.0.2.10\r\ns=call\r\nc=IN IP4 192.0.2.10\r\nt=0 0\r\nm=audio 40002 RTP/AVP 8\r\na=sendrecv\r\n";
        let held = sdp_with_direction(base, SdpDirection::SendOnly, 1);
        assert!(held.contains("o=- 1001 2 IN IP4 192.0.2.10\r\n"));
        assert!(held.contains("a=sendonly\r\n"));
        assert!(!held.contains("a=sendrecv"));

        let resumed = sdp_with_direction(&held, SdpDirection::SendRecv, 1);
        assert!(resumed.contains("o=- 1001 3 IN IP4 192.0.2.10\r\n"));
        assert!(resumed.contains("a=sendrecv\r\n"));
        assert!(!resumed.contains("a=sendonly"));
    }

    #[test]
    fn builds_blind_and_attended_refer_and_parses_sipfrag_notify() {
        let mut dlg = sample_dialog();
        let blind = dlg
            .build_refer_blind("z9hG4bK-r1", "sip:206@pbx.invalid", "<sip:205@pbx.invalid>")
            .unwrap();
        assert_eq!(blind.cseq().unwrap(), (3, "REFER"));
        assert_eq!(blind.get("Refer-To"), Some("<sip:206@pbx.invalid>"));

        let attended = dlg
            .build_refer_attended(
                "z9hG4bK-r2",
                "sip:206@pbx.invalid",
                "call-2@host",
                "rt2",
                "lt2",
                "<sip:205@pbx.invalid>",
            )
            .unwrap();
        assert_eq!(attended.cseq().unwrap(), (4, "REFER"));
        let refer_to = attended.get("Refer-To").unwrap();
        assert!(refer_to.contains("?Replaces=call-2%40host%3Bto-tag%3Drt2%3Bfrom-tag%3Dlt2>"));

        let notify = Message::request("NOTIFY", "sip:205@192.0.2.10:5060")
            .unwrap()
            .header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bK-n1")
            .unwrap()
            .header("Max-Forwards", "70")
            .unwrap()
            .header("From", "<sip:999@pbx.invalid>;tag=rem1")
            .unwrap()
            .header("To", "<sip:205@pbx.invalid>;tag=loc1")
            .unwrap()
            .header("Call-ID", "call-1@localhost")
            .unwrap()
            .header("CSeq", "1 NOTIFY")
            .unwrap()
            .header("Event", "refer")
            .unwrap()
            .header("Subscription-State", "terminated;reason=noresource")
            .unwrap()
            .with_body("message/sipfrag;version=2.0", b"SIP/2.0 200 OK\r\n")
            .unwrap();
        assert_eq!(
            parse_refer_notify(&notify),
            Ok(Some(TransferProgress::Succeeded(200)))
        );
        assert_eq!(
            notify.keepalive_reply().unwrap().unwrap().status(),
            Some(200)
        );
    }
}
