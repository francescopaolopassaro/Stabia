//! The operations of the catalogue that no common program does the same way everywhere:
//! processes, names, ports and certificates, done in the program itself.

use std::time::{Duration, Instant};

use sysinfo::{Networks, Pid, ProcessesToUpdate, System};
use tokio::net::TcpStream;

use super::ops::run_program;

const PATIENCE: Duration = Duration::from_secs(15);

fn processes() -> System {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// A host or address that cannot be taken for an option of the program it is given to.
fn host(value: &str) -> Result<&str, String> {
    let fine = !value.is_empty() && !value.starts_with('-') && value.chars().all(|c| c.is_ascii_alphanumeric() || "-._:".contains(c));
    fine.then_some(value).ok_or_else(|| format!("'{value}' is not a host name or address"))
}

fn port(value: &str) -> Result<u16, String> {
    value.parse().ok().filter(|p| *p > 0).ok_or_else(|| format!("'{value}' is not a port"))
}

fn pid(value: &str) -> Result<Pid, String> {
    value.parse::<u32>().map(Pid::from_u32).map_err(|_| format!("'{value}' is not a process id"))
}

/// The pid and everything it started.
fn family(system: &System, root: Pid) -> Vec<Pid> {
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        for (id, process) in system.processes() {
            if process.parent() == Some(parent) && !found.contains(id) && process.thread_kind().is_none() {
                found.push(*id);
            }
        }
        at += 1;
    }
    found
}

fn proc_info(id: Pid) -> Result<String, String> {
    let system = processes();
    let p = system.process(id).ok_or("no such process")?;
    let parent = p.parent().map_or_else(|| "none".into(), |x| x.to_string());
    let command: Vec<String> = p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let started = chrono::DateTime::from_timestamp(p.start_time() as i64, 0)
        .map_or_else(String::new, |t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string());
    Ok(format!(
        "pid {id} · {}\npath: {}\nstarted: {started}\nmemory: {}\nparent: {parent}\ncommand: {}",
        p.name().to_string_lossy(),
        p.exe().map_or_else(|| "?".into(), |x| x.display().to_string()),
        megabytes(p.memory()),
        command.join(" ")
    ))
}

fn proc_kill(id: Pid) -> Result<String, String> {
    if id.as_u32() <= 4 || id.as_u32() == std::process::id() {
        return Err("that process is not to be ended".into());
    }
    let system = processes();
    system.process(id).ok_or("no such process")?;
    // The children first, so that none is left behind.
    let ended = family(&system, id)
        .into_iter()
        .rev()
        .filter(|p| p.as_u32() != std::process::id())
        .filter(|p| system.process(*p).is_some_and(|p| p.kill()))
        .count();
    if ended == 0 {
        return Err("it could not be ended (permissions?)".into());
    }
    Ok(format!("ended {ended} process(es)"))
}

fn proc_find(name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err("give a name".into());
    }
    let system = processes();
    let wanted = name.to_lowercase();
    let lines: Vec<String> = system
        .processes()
        .iter()
        .filter(|(_, p)| p.thread_kind().is_none() && p.name().to_string_lossy().to_lowercase().contains(&wanted))
        .take(60)
        .map(|(id, p)| {
            let path = p.exe().map_or_else(String::new, |x| x.display().to_string());
            format!("{id:>8}  {:>10}  {}  {path}", megabytes(p.memory()), p.name().to_string_lossy())
        })
        .collect();
    Ok(if lines.is_empty() { "no process matches".into() } else { lines.join("\n") })
}

async fn proc_top(count: usize) -> Result<String, String> {
    let mut system = processes();
    // CPU use is the difference between two readings.
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
    system.refresh_processes(ProcessesToUpdate::All, true);
    let mut all: Vec<_> = system.processes().iter().filter(|(_, p)| p.thread_kind().is_none()).collect();
    all.sort_by(|a, b| b.1.cpu_usage().total_cmp(&a.1.cpu_usage()).then(b.1.memory().cmp(&a.1.memory())));
    let lines: Vec<String> = all
        .iter()
        .take(count.clamp(1, 200))
        .map(|(id, p)| format!("{id:>8}  {:>6.1}%  {:>10}  {}", p.cpu_usage(), megabytes(p.memory()), p.name().to_string_lossy()))
        .collect();
    Ok(format!("     pid     cpu      memory  name\n{}", lines.join("\n")))
}

async fn resolve(name: &str) -> Result<String, String> {
    let name = host(name)?;
    let started = Instant::now();
    let found = tokio::time::timeout(PATIENCE, tokio::net::lookup_host((name, 0)))
        .await
        .map_err(|_| "no answer in time")?
        .map_err(|e| format!("could not resolve: {e}"))?;
    let mut addresses: Vec<String> = found.map(|a| a.ip().to_string()).collect();
    addresses.dedup();
    Ok(format!("{name} in {} ms:\n{}", started.elapsed().as_millis(), addresses.join("\n")))
}

async fn connect(name: &str, port: u16) -> Result<(TcpStream, u128), String> {
    let started = Instant::now();
    let stream = tokio::time::timeout(PATIENCE, TcpStream::connect((name, port)))
        .await
        .map_err(|_| format!("{name}:{port} did not answer in {} s", PATIENCE.as_secs()))?
        .map_err(|e| format!("{name}:{port} is not reachable: {e}"))?;
    Ok((stream, started.elapsed().as_millis()))
}

/// Status, redirects, timing, headers and the start of the body.
async fn http(address: &str) -> Result<String, String> {
    if !address.starts_with("http://") && !address.starts_with("https://") {
        return Err("give an http or https address".into());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PATIENCE)
        .build()
        .map_err(|e| e.to_string())?;
    let mut url = url::Url::parse(address).map_err(|e| e.to_string())?;
    let mut said = String::new();
    for _ in 0..8 {
        let started = Instant::now();
        let mut response = client.get(url.clone()).send().await.map_err(|e| e.to_string())?;
        said.push_str(&format!("GET {url} -> {} in {} ms\n", response.status(), started.elapsed().as_millis()));
        let next = response.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|l| url.join(l).ok());
        if let (true, Some(next)) = (response.status().is_redirection(), next) {
            url = next;
            continue;
        }
        for (name, value) in response.headers() {
            // A session is not something to copy into a conversation.
            let value = if name == "set-cookie" { "(hidden)" } else { value.to_str().unwrap_or("(binary)") };
            said.push_str(&format!("{name}: {value}\n"));
        }
        let mut body = Vec::new();
        while body.len() < 2_000 {
            match response.chunk().await.map_err(|e| e.to_string())? {
                Some(chunk) => body.extend_from_slice(&chunk),
                None => break,
            }
        }
        body.truncate(2_000);
        said.push('\n');
        said.push_str(&String::from_utf8_lossy(&body));
        return Ok(said);
    }
    Err(format!("{said}too many redirects"))
}

async fn handshake(name: &str, port: u16, trusting: bool) -> Result<Option<Vec<u8>>, String> {
    let (stream, _) = connect(name, port).await?;
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(!trusting)
        .danger_accept_invalid_hostnames(!trusting)
        .build()
        .map_err(|e| e.to_string())?;
    let session = tokio::time::timeout(PATIENCE, tokio_native_tls::TlsConnector::from(connector).connect(name, stream))
        .await
        .map_err(|_| "the handshake did not end in time")?
        .map_err(|e| e.to_string())?;
    let certificate = session.get_ref().peer_certificate().map_err(|e| e.to_string())?;
    certificate.map(|c| c.to_der()).transpose().map_err(|e| e.to_string())
}

/// The certificate of a server, how long it lasts and whether this machine trusts it.
async fn tls(name: &str, port: u16) -> Result<String, String> {
    let name = host(name)?;
    let trust = handshake(name, port, true).await;
    let der = match &trust {
        Ok(der) => der.clone(),
        // Read it even so: what is wrong with it is the point.
        Err(_) => handshake(name, port, false).await?,
    }
    .ok_or("the server showed no certificate")?;
    let (_, certificate) = x509_parser::parse_x509_certificate(&der).map_err(|e| format!("unreadable certificate: {e}"))?;
    let valid = certificate.validity();
    let left = (valid.not_after.timestamp() - chrono::Utc::now().timestamp()) / 86_400;
    let names: Vec<String> = certificate
        .subject_alternative_name()
        .ok()
        .flatten()
        .map(|san| san.value.general_names.iter().take(20).map(|n| n.to_string()).collect())
        .unwrap_or_default();
    Ok(format!(
        "{name}:{port}\nsubject: {}\nissuer: {}\nvalid: {} to {} ({left} days left)\nnames: {}\ntrusted here: {}",
        certificate.subject(),
        certificate.issuer(),
        valid.not_before,
        valid.not_after,
        names.join(", "),
        match trust {
            Ok(_) => "yes".to_string(),
            Err(why) => format!("NO: {why}"),
        }
    ))
}

async fn interfaces(root: &std::path::Path) -> Result<String, String> {
    let networks = Networks::new_with_refreshed_list();
    let mut lines: Vec<String> = networks
        .iter()
        .map(|(name, data)| {
            let addresses: Vec<String> = data.ip_networks().iter().map(|a| a.to_string()).collect();
            format!("{name} · {} · {}", data.mac_address(), addresses.join(", "))
        })
        .collect();
    lines.sort();
    // State, gateways and name servers are told by the system's own tool.
    let (program, arguments): (&str, &[&str]) = if cfg!(windows) {
        ("ipconfig", &["/all"])
    } else if cfg!(target_os = "macos") {
        ("netstat", &["-rn"])
    } else {
        ("ip", &["route"])
    };
    let arguments: Vec<String> = arguments.iter().map(|a| a.to_string()).collect();
    if let Ok(more) = run_program(program, &arguments, root).await {
        lines.push(String::new());
        lines.push(more);
    }
    Ok(lines.join("\n"))
}

/// The lines of the system's socket list, `(line, pid)`.
async fn sockets(root: &std::path::Path) -> Result<Vec<(String, Option<u32>)>, String> {
    let (program, arguments): (&str, &[&str]) = if cfg!(windows) {
        ("netstat", &["-ano", "-p", "tcp"])
    } else if cfg!(target_os = "macos") {
        ("lsof", &["-nP", "-iTCP"])
    } else {
        ("ss", &["-tanp"])
    };
    let arguments: Vec<String> = arguments.iter().map(|a| a.to_string()).collect();
    let text = run_program(program, &arguments, root).await?;
    Ok(text
        .lines()
        .map(|line| {
            let owner = if cfg!(windows) {
                line.split_whitespace().last().and_then(|w| w.parse().ok())
            } else if cfg!(target_os = "macos") {
                line.split_whitespace().nth(1).and_then(|w| w.parse().ok())
            } else {
                line.split("pid=").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
            };
            (line.trim().to_string(), owner)
        })
        .collect())
}

/// Whether the line is about this local port.
fn on_port(line: &str, port: u16) -> bool {
    let ending = format!(":{port}");
    // The local address comes before the remote one.
    line.split_whitespace().find(|w| w.contains(':')).is_some_and(|local| {
        local.split("->").next().is_some_and(|l| l.ends_with(&ending))
    })
}

async fn ports(root: &std::path::Path, only: Option<u16>) -> Result<String, String> {
    let lines = sockets(root).await?;
    let system = processes();
    let found: Vec<String> = lines
        .into_iter()
        .filter(|(line, owner)| owner.is_some() || line.contains("LISTEN"))
        .filter(|(line, _)| only.is_none_or(|p| on_port(line, p)))
        .take(200)
        .map(|(line, owner)| match owner.and_then(|o| system.process(Pid::from_u32(o))) {
            Some(p) => format!("{line}  [{}]", p.name().to_string_lossy()),
            None => line,
        })
        .collect();
    Ok(match (found.is_empty(), only) {
        (true, Some(p)) => format!("nothing uses port {p}"),
        (true, None) => "no sockets listed".into(),
        _ => found.join("\n"),
    })
}

/// Runs `@native NAME` with the filled words that follow it.
pub(crate) async fn run(words: &[String], root: &std::path::Path) -> Result<String, String> {
    let name = words.first().map(String::as_str).unwrap_or_default();
    let first = words.get(1).map(String::as_str).unwrap_or_default();
    let second = words.get(2).map(String::as_str).unwrap_or_default();
    match name {
        "proc.info" => proc_info(pid(first)?),
        "proc.kill" => proc_kill(pid(first)?),
        "proc.find" => proc_find(first),
        "proc.top" => proc_top(first.parse().unwrap_or(25)).await,
        "net.dns" => resolve(first).await,
        "net.http" => http(first).await,
        "net.tls" => tls(first, port(second)?).await,
        "net.port-open" => {
            let (name, port) = (host(first)?, port(second)?);
            connect(name, port).await.map(|(_, ms)| format!("{name}:{port} is open ({ms} ms)"))
        }
        "net.ping" => {
            let count = if cfg!(windows) { "-n" } else { "-c" };
            run_program("ping", &[count.into(), "4".into(), host(first)?.into()], root).await
        }
        "net.trace" => {
            let program = if cfg!(windows) { "tracert" } else { "traceroute" };
            run_program(program, &[host(first)?.into()], root).await
        }
        "net.interfaces" => interfaces(root).await,
        "net.ports" => ports(root, None).await,
        "net.port-owner" => ports(root, Some(port(first)?)).await,
        _ => Err(format!("unknown operation '{name}'")),
    }
}

/// `params` of a call never reach a remote machine here.
pub(crate) fn local_only(values: &std::collections::HashMap<String, String>) -> Result<(), String> {
    match values.get("host").is_some_and(|h| !h.is_empty()) {
        true => Err("this operation runs on this machine only: use ssh.run for another".into()),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn processes_names_and_ports_are_read_here() {
        let root = std::env::temp_dir();
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let me = std::process::id().to_string();
        assert!(run(&words(&["proc.info", &me]), &root).await.unwrap().contains("memory"));
        assert!(run(&words(&["proc.kill", &me]), &root).await.is_err());
        assert!(run(&words(&["proc.top", "3"]), &root).await.unwrap().lines().count() >= 2);
        assert!(run(&words(&["net.dns", "localhost"]), &root).await.unwrap().contains("127.0.0.1"));
        assert!(run(&words(&["net.ping", "-rf"]), &root).await.is_err());

        let listening = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listening.local_addr().unwrap().port().to_string();
        assert!(run(&words(&["net.port-open", "127.0.0.1", &port]), &root).await.unwrap().contains("open"));
        let owner = run(&words(&["net.port-owner", &port]), &root).await;
        assert!(owner.as_ref().is_ok_and(|o| o.contains(&port)) || cfg!(not(windows)), "{owner:?}");
    }

    /// Needs the network: `cargo test -p stabia-core --lib certificate -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn certificate_of_a_real_server() {
        println!("{}", tls("example.com", 443).await.unwrap());
        println!("{}", tls("expired.badssl.com", 443).await.unwrap());
    }
}
