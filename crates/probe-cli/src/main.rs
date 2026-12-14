#![forbid(unsafe_code)]
use core_account::parse_3cxconfig;
use core_transport::{
    adapter::{AppTunnelAdapter, Policy},
    sbc::SbcConfig,
};
use net_runtime::{probe, Identity};
use std::{
    env,
    fs::File,
    io::Read,
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use zeroize::Zeroizing;

const USAGE:&str="3cx-probe ACCOUNT [--sbc CONFIG --ca SERVER_CA --chain CLIENT_CHAIN --key CLIENT_KEY --pin-file SHA256_FILE [--renewals N]]";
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
    let (path, options) = args.split_first().ok_or(USAGE)?;
    let mut flags = std::collections::BTreeMap::new();
    for pair in options.chunks(2) {
        let [k, v] = pair else { return Err(USAGE) };
        if !matches!(
            k.as_str(),
            "--sbc" | "--ca" | "--chain" | "--key" | "--pin-file" | "--renewals"
        ) || flags.insert(k.as_str(), v.as_str()).is_some()
        {
            return Err(USAGE);
        }
    }
    let account = parse_3cxconfig(read(path)?.as_slice()).map_err(|_| "account")?;
    if flags.is_empty() {
        AppTunnelAdapter::check(Policy::Research).map_err(|_| "policy")?;
        println!("extra_sbc=false independent=unverified bridge_id=unavailable network=false");
        return Ok(ExitCode::from(2));
    }
    let get = |key: &str| flags.get(key).copied().ok_or(USAGE);
    let renewals = flags
        .get("--renewals")
        .unwrap_or(&"2")
        .parse::<u32>()
        .map_err(|_| USAGE)?;
    let sbc = read(get("--sbc")?)?;
    let config =
        SbcConfig::parse(std::str::from_utf8(&sbc).map_err(|_| "sbc")?).map_err(|_| "sbc")?;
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
    println!("extra_sbc=true independent=unverified");
    match probe(&account, config, identity, renewals, &stop, |event| {
        println!("event={event:?}")
    }) {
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
