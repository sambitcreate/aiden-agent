//! The only way out of the design pages' session: a SOCKS5 proxy on loopback that connects to
//! servers on this machine and to nothing else.
//!
//! The page request handlers ask the app about every HTTP request, but Chromium never shows them
//! a WebSocket or a worker's socket. Those still have to come through here, so they cannot leave
//! the machine or reach one of Aiden's own ports either.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const NOT_ALLOWED: u8 = 0x02;
const REFUSED: u8 = 0x05;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Starts the gate and returns its port. It runs for the life of the process.
pub fn start(own_ports: Arc<Mutex<HashSet<u16>>>) -> std::io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new().name("design-loopback-gate".to_owned()).spawn(move || {
        for client in listener.incoming().flatten() {
            let own_ports = Arc::clone(&own_ports);
            // A connection no thread can serve is dropped, which refuses it.
            drop(std::thread::Builder::new().name("design-loopback".to_owned()).spawn(move || {
                drop(serve(client, &|target| {
                    target != port && !own_ports.lock().unwrap_or_else(PoisonError::into_inner).contains(&target)
                }));
            }));
        }
    })?;
    Ok(port)
}

/// The loopback addresses a request names, or none for any other host.
fn loopback_addresses(kind: u8, host: &[u8], port: u16) -> Vec<SocketAddr> {
    match kind {
        1 => <[u8; 4]>::try_from(host)
            .map(Ipv4Addr::from)
            .ok()
            .filter(Ipv4Addr::is_loopback)
            .map(|ip| vec![SocketAddr::from((ip, port))])
            .unwrap_or_default(),
        4 => <[u8; 16]>::try_from(host)
            .map(Ipv6Addr::from)
            .ok()
            .filter(Ipv6Addr::is_loopback)
            .map(|ip| vec![SocketAddr::from((ip, port))])
            .unwrap_or_default(),
        3 => {
            let name = String::from_utf8_lossy(host).trim_end_matches('.').to_ascii_lowercase();
            if name == "localhost" || name.ends_with(".localhost") {
                // As Chromium resolves it: never through DNS.
                vec![SocketAddr::from((Ipv6Addr::LOCALHOST, port)), SocketAddr::from((Ipv4Addr::LOCALHOST, port))]
            } else if let Ok(ip) = name.parse::<Ipv4Addr>() {
                loopback_addresses(1, &ip.octets(), port)
            } else if let Ok(ip) = name.trim_matches(['[', ']']).parse::<Ipv6Addr>() {
                loopback_addresses(4, &ip.octets(), port)
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn serve(mut client: TcpStream, allowed: &dyn Fn(u16) -> bool) -> std::io::Result<()> {
    client.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    client.set_nodelay(true)?;
    let mut head = [0_u8; 2];
    client.read_exact(&mut head)?;
    let mut methods = vec![0_u8; usize::from(head[1])];
    client.read_exact(&mut methods)?;
    if head[0] != 5 || !methods.contains(&0) {
        return client.write_all(&[5, 0xff]);
    }
    client.write_all(&[5, 0])?;

    let mut request = [0_u8; 4];
    client.read_exact(&mut request)?;
    let length = match request[3] {
        1 => 4,
        4 => 16,
        _ => {
            let mut length = [0_u8; 1];
            client.read_exact(&mut length)?;
            usize::from(length[0])
        }
    };
    let mut host = vec![0_u8; length];
    client.read_exact(&mut host)?;
    let mut port = [0_u8; 2];
    client.read_exact(&mut port)?;
    let port = u16::from_be_bytes(port);

    let answer = |client: &mut TcpStream, code: u8| client.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]);
    let targets = loopback_addresses(request[3], &host, port);
    if request[..2] != [5, 1] || targets.is_empty() || !allowed(port) {
        return answer(&mut client, NOT_ALLOWED);
    }
    let Some(mut server) =
        targets.iter().find_map(|address| TcpStream::connect_timeout(address, HANDSHAKE_TIMEOUT).ok())
    else {
        return answer(&mut client, REFUSED);
    };
    answer(&mut client, 0)?;
    client.set_read_timeout(None)?;
    server.set_nodelay(true)?;

    let (mut from_server, mut to_client) = (server.try_clone()?, client.try_clone()?);
    let back = std::thread::Builder::new().name("design-loopback-back".to_owned()).spawn(move || {
        drop(std::io::copy(&mut from_server, &mut to_client));
        drop(to_client.shutdown(Shutdown::Write));
    })?;
    drop(std::io::copy(&mut client, &mut server));
    drop(server.shutdown(Shutdown::Write));
    drop(back.join());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(gate: u16, kind: u8, host: &[u8], port: u16) -> (u8, TcpStream) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, gate)).expect("the gate");
        stream.write_all(&[5, 1, 0]).expect("greeting");
        let mut hello = [0_u8; 2];
        stream.read_exact(&mut hello).expect("hello");
        assert_eq!(hello, [5, 0]);
        let mut request = vec![5, 1, 0, kind];
        if kind == 3 {
            request.push(host.len() as u8);
        }
        request.extend(host);
        request.extend(port.to_be_bytes());
        stream.write_all(&request).expect("request");
        let mut reply = [0_u8; 10];
        stream.read_exact(&mut reply).expect("reply");
        (reply[1], stream)
    }

    #[test]
    fn it_reaches_loopback_servers_and_nothing_else() {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("server");
        let port = server.local_addr().expect("address").port();
        std::thread::spawn(move || {
            for mut client in server.incoming().flatten() {
                let mut word = [0_u8; 4];
                if client.read_exact(&mut word).is_ok() {
                    drop(client.write_all(&word));
                }
            }
        });
        let own_ports = Arc::new(Mutex::new(HashSet::new()));
        let gate = start(Arc::clone(&own_ports)).expect("gate");

        for (kind, host) in [(1, &[127, 0, 0, 1][..]), (3, b"localhost"), (3, b"app.localhost")] {
            let (code, mut stream) = ask(gate, kind, host, port);
            assert_eq!(code, 0);
            stream.write_all(b"ping").expect("write");
            let mut word = [0_u8; 4];
            stream.read_exact(&mut word).expect("read");
            assert_eq!(&word, b"ping");
        }
        // Another machine, by address or by a name that only looks local.
        assert_eq!(ask(gate, 1, &[192, 0, 2, 1], port).0, NOT_ALLOWED);
        assert_eq!(ask(gate, 3, b"localhost.evil.test", port).0, NOT_ALLOWED);
        // The gate itself, and a port that becomes one of Aiden's own while pages are open.
        assert_eq!(ask(gate, 1, &[127, 0, 0, 1], gate).0, NOT_ALLOWED);
        own_ports.lock().expect("ports").insert(port);
        assert_eq!(ask(gate, 1, &[127, 0, 0, 1], port).0, NOT_ALLOWED);
    }
}
