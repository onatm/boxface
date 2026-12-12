//! The `Ports` service: TCP connections to the guest's ports, and what listens on them.

use std::net::{Ipv4Addr, Ipv6Addr};

use boxface_proto::v1::{self, forward_input, forward_output, ports_server};
use boxface_proto::{MAX_CHUNK, Port};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::status;

/// TCP ports in the guest.
#[derive(Debug, Default)]
pub(crate) struct Ports;

#[tonic::async_trait]
impl ports_server::Ports for Ports {
    type ForwardStream = ReceiverStream<Result<v1::ForwardOutput, Status>>;

    async fn forward(
        &self,
        request: Request<Streaming<v1::ForwardInput>>,
    ) -> Result<Response<Self::ForwardStream>, Status> {
        let mut inputs = request.into_inner();
        let port = match inputs.message().await?.and_then(|i| i.input) {
            Some(forward_input::Input::Port(port)) => Port::try_from(port)?,
            _ => return Err(status::first("the port")),
        };
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.get()))
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::ConnectionRefused => {
                    Status::not_found(format!("port {}: nothing listens", port.get()))
                }
                _ => status::io(format_args!("port {}", port.get()), &e),
            })?;
        let (tx, rx) = mpsc::channel(16);
        let connected = forward_output::Output::Connected(v1::Connected {});
        // The channel is empty: `connected` always fits.
        let _ = tx.try_send(Ok(v1::ForwardOutput {
            output: Some(connected),
        }));
        tokio::spawn(relay(stream, inputs, tx));
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn listening(
        &self,
        _: Request<v1::ListeningRequest>,
    ) -> Result<Response<v1::ListeningResponse>, Status> {
        let ports = listening().await?;
        Ok(Response::new(v1::ListeningResponse { ports }))
    }
}

/// Relays bytes both ways until the guest's side closes, the call ends, or either fails. When
/// the host ends its input, the guest's side sees the end of its input too.
async fn relay(
    stream: TcpStream,
    mut inputs: Streaming<v1::ForwardInput>,
    tx: mpsc::Sender<Result<v1::ForwardOutput, Status>>,
) {
    let (mut from_guest, mut to_guest) = stream.into_split();
    let host_to_guest = async {
        while let Ok(Some(input)) = inputs.message().await {
            let Some(forward_input::Input::Data(data)) = input.input else {
                return Err(Status::invalid_argument("after the port, only data"));
            };
            if to_guest.write_all(&data).await.is_err() {
                break;
            }
        }
        let _ = to_guest.shutdown().await;
        // The guest's side may still be answering: keep relaying it.
        std::future::pending::<Result<(), Status>>().await
    };
    let guest_to_host = async {
        loop {
            let mut chunk = vec![0; MAX_CHUNK];
            match from_guest.read(&mut chunk).await {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    chunk.truncate(n);
                    let data = forward_output::Output::Data(chunk);
                    let output = v1::ForwardOutput { output: Some(data) };
                    if tx.send(Ok(output)).await.is_err() {
                        return Ok(());
                    }
                }
                Err(e) => return Err(status::io("the guest's side", &e)),
            }
        }
    };
    let ended = tokio::select! {
        ended = host_to_guest => ended,
        ended = guest_to_host => ended,
        () = tx.closed() => Ok(()),
    };
    if let Err(status) = ended {
        let _ = tx.send(Err(status)).await;
    }
}

/// The TCP ports in the `LISTEN` state, with the program on each when it is the guest user's.
#[cfg(target_os = "linux")]
async fn listening() -> Result<Vec<v1::ListeningPort>, Status> {
    tokio::task::spawn_blocking(proc::listening)
        .await
        .map_err(|e| Status::internal(e.to_string()))?
}

#[cfg(not(target_os = "linux"))]
async fn listening() -> Result<Vec<v1::ListeningPort>, Status> {
    Err(Status::unimplemented(
        "listening ports are read from /proc, which needs Linux",
    ))
}

/// A listening socket from `/proc/net/tcp` or `/proc/net/tcp6`.
// Read on Linux only; tested everywhere.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
struct Socket {
    address: String,
    port: u32,
    inode: u64,
}

/// The listening sockets in a `/proc/net/tcp` (`v6: false`) or `/proc/net/tcp6` table.
// Read on Linux only; tested everywhere.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_table(table: &str, v6: bool) -> Vec<Socket> {
    const LISTEN: &str = "0A";
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (local, state, inode) = (fields.get(1)?, fields.get(3)?, fields.get(9)?);
            if *state != LISTEN {
                return None;
            }
            let (address, port) = local.split_once(':')?;
            Some(Socket {
                address: parse_address(address, v6)?,
                port: u32::from_str_radix(port, 16).ok()?,
                inode: inode.parse().ok()?,
            })
        })
        .collect()
}

/// An address as the kernel prints it: 32-bit words in hex, each in the machine's byte order.
// Read on Linux only; tested everywhere.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_address(hex: &str, v6: bool) -> Option<String> {
    let words = hex
        .as_bytes()
        .chunks(8)
        .map(|w| {
            let word = std::str::from_utf8(w).ok()?;
            u32::from_str_radix(word, 16).ok().map(u32::to_ne_bytes)
        })
        .collect::<Option<Vec<_>>>()?;
    match (v6, words.as_slice()) {
        (false, [a]) => Some(Ipv4Addr::from(*a).to_string()),
        (true, [a, b, c, d]) => {
            let mut bytes = [0; 16];
            for (i, word) in [a, b, c, d].into_iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(word);
            }
            Some(Ipv6Addr::from(bytes).to_string())
        }
        _ => None,
    }
}

#[cfg(target_os = "linux")]
mod proc {
    use std::collections::HashMap;
    use std::fs;

    use boxface_proto::v1;
    use tonic::Status;

    use super::{Socket, parse_table};
    use crate::status;

    pub(super) fn listening() -> Result<Vec<v1::ListeningPort>, Status> {
        let mut sockets = Vec::new();
        for (path, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
            match fs::read_to_string(path) {
                Ok(table) => sockets.extend(parse_table(&table, v6)),
                // A kernel without IPv6 has no tcp6 table.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && v6 => {}
                Err(e) => return Err(status::io(path, &e)),
            }
        }
        let owners = owners();
        Ok(sockets
            .into_iter()
            .map(
                |Socket {
                     address,
                     port,
                     inode,
                 }| {
                    let owner = owners.get(&inode);
                    v1::ListeningPort {
                        port,
                        address,
                        pid: owner.map(|(pid, _)| *pid),
                        program: owner.map(|(_, program)| program.clone()),
                    }
                },
            )
            .collect())
    }

    /// Which process holds each socket inode, among the processes whose descriptors the guest
    /// user may read: its own.
    fn owners() -> HashMap<u64, (u32, String)> {
        let mut owners = HashMap::new();
        let Ok(processes) = fs::read_dir("/proc") else {
            return owners;
        };
        for process in processes.flatten() {
            let Some(pid) = process
                .file_name()
                .to_str()
                .and_then(|p| p.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(fds) = fs::read_dir(process.path().join("fd")) else {
                continue;
            };
            let program = fs::read_to_string(process.path().join("comm"))
                .map(|c| c.trim_end().to_owned())
                .unwrap_or_default();
            for fd in fds.flatten() {
                let Ok(target) = fs::read_link(fd.path()) else {
                    continue;
                };
                let inode = target
                    .to_str()
                    .and_then(|t| t.strip_prefix("socket:["))
                    .and_then(|t| t.strip_suffix(']'))
                    .and_then(|t| t.parse().ok());
                if let Some(inode) = inode {
                    owners
                        .entry(inode)
                        .or_insert_with(|| (pid, program.clone()));
                }
            }
        }
        owners
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41250 1 0000000000000000 100 0 0 10 0
   1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41251 1 0000000000000000 100 0 0 10 0
   2: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 41252 1 0000000000000000 20 4 30 10 -1
";

    const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:1538 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 52001 1 0000000000000000 100 0 0 10 0
";

    #[test]
    #[cfg(target_endian = "little")]
    fn listening_sockets_are_read_from_the_tables() {
        assert_eq!(
            parse_table(TCP, false),
            [
                Socket {
                    address: "127.0.0.1".into(),
                    port: 8080,
                    inode: 41250
                },
                Socket {
                    address: "0.0.0.0".into(),
                    port: 3000,
                    inode: 41251
                },
            ]
        );
        assert_eq!(
            parse_table(TCP6, true),
            [Socket {
                address: "::1".into(),
                port: 5432,
                inode: 52001
            }]
        );
    }

    #[test]
    fn malformed_lines_are_skipped() {
        assert_eq!(parse_table("header\n0: nonsense\n\n", false), []);
        assert_eq!(parse_address("0100007F", true), None);
        assert_eq!(parse_address("zz00007F", false), None);
    }
}
