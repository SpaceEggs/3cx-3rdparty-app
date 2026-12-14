#![forbid(unsafe_code)]
use core_account::parse_with_tunnel_default;
use core_transport::{
    adapter::{AppTunnelAdapter, Policy},
    sbc::{AppTunnelConfig, SbcConfig, DEFAULT_TUNNEL_PORT},
};
use net_runtime::{
    probe, probe_app_tunnel, probe_call_app_tunnel, probe_call_sbc, probe_incoming_app_tunnel,
    CallPlan, Identity, IncomingAction, IncomingPlan,
};
use std::{
    env,
    fs::File,
    io::Read,
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use zeroize::Zeroizing;

const USAGE: &str = concat!(
    "3cx-probe [--list-audio-devices | ACCOUNT [[--sbc CONFIG] --ca SERVER_CA --chain CLIENT_CHAIN ",
    "--key CLIENT_KEY --pin-file SHA256_FILE [--renewals N] ",
    "[--dial TARGET [--duration SECS] [--dtmf DIGITS] [--hold-after SECS] [--live-audio] | ",
    "--wait-incoming SECS [--reject CODE | --duration SECS [--dtmf DIGITS] [--live-audio]]]]]"
);
fn read(path: &str) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let mut bytes = Zeroizing::new(Vec::new());
    File::open(path)
        .and_then(|f| f.take(1_048_577).read_to_end(&mut bytes))
        .map_err(|_| "file_read")?;
    if bytes.len() > 1_048_576 {
        return Err("file_size");
    }
    Ok(bytes)
}
fn run() -> Result<ExitCode, &'static str> {
    let args = env::args_os()
        .skip(1)
        .map(|a| a.into_string().map_err(|_| "argument"))
        .collect::<Result<Vec<_>, _>>()?;
    if args == ["--help"] || args == ["-h"] {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if args == ["--list-audio-devices"] {
        #[cfg(feature = "device-audio")]
        {
            for d in audio_engine::device::list_input_devices() {
                println!(
                    "audio_device kind=input id={} default={} label={}",
                    d.id, d.is_default, d.label
                );
            }
            for d in audio_engine::device::list_output_devices() {
                println!(
                    "audio_device kind=output id={} default={} label={}",
                    d.id, d.is_default, d.label
                );
            }
            return Ok(ExitCode::SUCCESS);
        }
        #[cfg(not(feature = "device-audio"))]
        {
            return Err("device_audio_feature_disabled");
        }
    }
    let (path, options) = args.split_first().ok_or(USAGE)?;
    let mut flags = std::collections::BTreeMap::new();
    let mut live_audio = false;
    let mut i = 0;
    while i < options.len() {
        let k = &options[i];
        if k == "--live-audio" {
            if live_audio {
                return Err(USAGE);
            }
            live_audio = true;
            i += 1;
            continue;
        }
        let Some(v) = options.get(i + 1) else {
            return Err(USAGE);
        };
        if !matches!(
            k.as_str(),
            "--sbc"
                | "--ca"
                | "--chain"
                | "--key"
                | "--pin-file"
                | "--renewals"
                | "--dial"
                | "--duration"
                | "--dtmf"
                | "--hold-after"
                | "--wait-incoming"
                | "--reject"
        ) || flags.insert(k.as_str(), v.as_str()).is_some()
        {
            return Err(USAGE);
        }
        i += 2;
    }
    let default = if flags.contains_key("--sbc") {
        None
    } else {
        std::num::NonZeroU16::new(DEFAULT_TUNNEL_PORT)
    };
    let account = parse_with_tunnel_default(&read(path)?, default).map_err(|_| "account")?;
    if flags.is_empty() {
        AppTunnelAdapter::check(Policy::Release).map_err(|_| "policy")?;
        let configured = AppTunnelConfig::try_from(&account).is_ok();
        println!("mode=app_tunnel extra_sbc=false independent=verified configured={configured} network=false");
        return Ok(ExitCode::SUCCESS);
    }
    let get = |key: &str| flags.get(key).copied().ok_or(USAGE);
    let renewals = flags
        .get("--renewals")
        .unwrap_or(&"2")
        .parse::<u32>()
        .map_err(|_| USAGE)?;
    let config = flags
        .get("--sbc")
        .map(|path| {
            let sbc = read(path)?;
            SbcConfig::parse(std::str::from_utf8(&sbc).map_err(|_| "sbc")?).map_err(|_| "sbc")
        })
        .transpose()?;
    let raw = read(get("--pin-file")?)?;
    let hex = std::str::from_utf8(&raw).map_err(|_| "pin")?.trim();
    if hex.len() != 64 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("pin");
    }
    let mut pin = [0; 32];
    for (i, b) in pin.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| "pin")?
    }
    let identity = Identity::from_pem(
        &read(get("--ca")?)?,
        &read(get("--chain")?)?,
        &read(get("--key")?)?,
        pin,
    )
    .map_err(|_| "identity")?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed)).map_err(|_| "signal")?;
    let report = |event| println!("event={event:?}");
    let call_plan = flags
        .get("--dial")
        .map(|target| -> Result<CallPlan, &'static str> {
            let secs = flags
                .get("--duration")
                .unwrap_or(&"3")
                .parse::<u64>()
                .ok()
                .filter(|s| (1..=60).contains(s))
                .ok_or(USAGE)?;
            let hold_after = flags
                .get("--hold-after")
                .map(|v| {
                    v.parse::<u64>()
                        .ok()
                        .filter(|s| *s >= 1 && *s < secs)
                        .map(Duration::from_secs)
                        .ok_or(USAGE)
                })
                .transpose()?;
            Ok(CallPlan {
                target: (*target).to_owned(),
                duration: Duration::from_secs(secs),
                dtmf: flags.get("--dtmf").map(|d| (*d).to_owned()),
                live_audio,
                hold_after,
                hold_duration: Duration::from_secs(1),
            })
        })
        .transpose()?;

    let incoming_plan = flags
        .get("--wait-incoming")
        .map(|wait| -> Result<IncomingPlan, &'static str> {
            let wait_secs = wait
                .parse::<u64>()
                .ok()
                .filter(|s| (1..=120).contains(s))
                .ok_or(USAGE)?;
            let action = if let Some(code_str) = flags.get("--reject") {
                let code = code_str
                    .parse::<u16>()
                    .ok()
                    .filter(|c| matches!(*c, 486 | 603))
                    .ok_or(USAGE)?;
                IncomingAction::Reject(code)
            } else {
                let secs = flags
                    .get("--duration")
                    .unwrap_or(&"5")
                    .parse::<u64>()
                    .ok()
                    .filter(|s| (1..=60).contains(s))
                    .ok_or(USAGE)?;
                IncomingAction::Answer {
                    duration: Duration::from_secs(secs),
                    dtmf: flags.get("--dtmf").map(|d| (*d).to_owned()),
                    live_audio,
                }
            };
            Ok(IncomingPlan {
                wait: Duration::from_secs(wait_secs),
                action,
            })
        })
        .transpose()?;

    if call_plan.is_some() && incoming_plan.is_some() {
        return Err(USAGE);
    }

    let print_summary = |summary: net_runtime::CallSummary| {
        println!(
            "call_summary codec={:?} tx_packets={} rx_packets={} rx_lost={} rx_jitter_ms={} rx_audible_frames={} rx_status={:?} dtmf_sent={} hold_cycles={}",
            summary.codec,
            summary.tx_packets,
            summary.rx_packets,
            summary.rx_lost,
            summary.rx_jitter_ms,
            summary.rx_audible_frames,
            summary.rx_status,
            summary.dtmf_sent,
            summary.hold_cycles,
        );
    };

    let result = if let Some(plan) = call_plan {
        let outcome = if let Some(config) = config {
            println!("mode=sbc extra_sbc=true call=true");
            probe_call_sbc(&account, config, identity, &plan, &stop, report)
        } else {
            println!("mode=app_tunnel extra_sbc=false independent=verified call=true");
            probe_call_app_tunnel(&account, identity, &plan, &stop, report)
        };
        outcome.map(print_summary)
    } else if let Some(plan) = incoming_plan {
        println!("mode=app_tunnel extra_sbc=false independent=verified incoming=true");
        probe_incoming_app_tunnel(&account, identity, &plan, &stop, report).map(|maybe| {
            if let Some(summary) = maybe {
                print_summary(summary);
            }
        })
    } else if let Some(config) = config {
        println!("mode=sbc extra_sbc=true");
        probe(&account, config, identity, renewals, &stop, report)
    } else {
        println!("mode=app_tunnel extra_sbc=false independent=verified");
        probe_app_tunnel(&account, identity, renewals, &stop, report)
    };
    match result {
        Ok(()) if stop.load(Ordering::Relaxed) => Ok(ExitCode::from(130)),
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("error={e:?}");
            Ok(ExitCode::FAILURE)
        }
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error={e}");
            ExitCode::FAILURE
        }
    }
}
