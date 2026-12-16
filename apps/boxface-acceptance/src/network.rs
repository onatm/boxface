//! S1: what a guest reaches. The internet, and nothing else: not the host, not another guest,
//! not a private or tailnet address.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::time::Duration;

use crate::Fallible;
use crate::guest::{addresses, dropped, sh};
use crate::host::run as host_run;
use crate::lifecycle::Guests;
use crate::report::failure;
use crate::suite::Suite;

/// A stand-in for a LAN and a tailnet: a network namespace behind a veth pair, with a web
/// server the host reaches. Its ranges are test addresses, which must not be the host's.
const LAN: Ipv4Addr = Ipv4Addr::new(10, 255, 0, 2);
const TAILNET: Ipv4Addr = Ipv4Addr::new(100, 127, 0, 2);
const STAND_IN_PORT: u16 = 8080;

/// Runs S1.
pub async fn run(s: &mut Suite, guests: &Guests) -> Fallible<()> {
    s.report.section("S1: what a guest reaches");
    let first = s.guest(guests.first).await?;
    let second = s.guest(guests.second).await?;
    let (_, gateway) = addresses(&first).await?;
    let (other, _) = addresses(&second).await?;
    let public = host_address().await?;
    let internet = sh(
        &first,
        "curl -fsS -m 15 -o /dev/null https://deb.debian.org",
    )
    .await?;
    s.report
        .check("it reaches the internet", internet.code == 0);
    s.report.check(
        "not the host, at its gateway",
        dropped(&first, gateway, 22).await?,
    );
    s.report.check(
        "not the host, at its public address",
        dropped(&first, public, 22).await?,
    );
    s.report
        .check("not another guest", dropped(&first, other, 22).await?);
    s.report.check(
        "the other guest is up",
        sh(&second, "true").await?.code == 0,
    );

    let stand_in = StandIn::up(&s.run).await?;
    let outcome = async {
        let reached = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::TcpStream::connect(SocketAddr::from((LAN, STAND_IN_PORT))),
        )
        .await;
        s.report.check(
            "the LAN stand-in answers the host",
            matches!(reached, Ok(Ok(_))),
        );
        s.report.check(
            "not a LAN address",
            dropped(&first, IpAddr::V4(LAN), STAND_IN_PORT).await?,
        );
        s.report.check(
            "not a tailnet address",
            dropped(&first, IpAddr::V4(TAILNET), STAND_IN_PORT).await?,
        );
        Fallible::Ok(())
    }
    .await;
    stand_in.down().await?;
    outcome
}

/// The host's address on its default route.
async fn host_address() -> Fallible<IpAddr> {
    let route = host_run("ip", &["-4", "route", "get", "1.1.1.1"]).await?;
    let mut words = route.split_whitespace();
    words.find(|w| *w == "src");
    let address = words
        .next()
        .ok_or_else(|| failure(format!("no source address in the host's route: {route}")))?;
    Ok(address.parse()?)
}

/// The LAN and tailnet stand-in, up.
struct StandIn {
    namespace: String,
    server: tokio::process::Child,
}

const VETH: &str = "accveth0";
const VETH_PEER: &str = "accveth1";

impl StandIn {
    async fn up(run: &str) -> Fallible<Self> {
        let namespace = format!("{run}-lan");
        let ns = namespace.as_str();
        host_run("ip", &["netns", "add", ns]).await?;
        let steps: [&[&str]; 8] = [
            &[
                "link", "add", VETH, "type", "veth", "peer", "name", VETH_PEER, "netns", ns,
            ],
            &["addr", "add", "10.255.0.1/24", "dev", VETH],
            &["addr", "add", "100.127.0.1/24", "dev", VETH],
            &["link", "set", VETH, "up"],
            &["-n", ns, "addr", "add", "10.255.0.2/24", "dev", VETH_PEER],
            &["-n", ns, "addr", "add", "100.127.0.2/24", "dev", VETH_PEER],
            &["-n", ns, "link", "set", VETH_PEER, "up"],
            &["-n", ns, "link", "set", "lo", "up"],
        ];
        for step in steps {
            if let Err(error) = host_run("ip", step).await {
                let _ = host_run("ip", &["link", "del", VETH]).await;
                let _ = host_run("ip", &["netns", "del", ns]).await;
                return Err(error);
            }
        }
        let port = STAND_IN_PORT.to_string();
        let server = tokio::process::Command::new("ip")
            .args([
                "netns",
                "exec",
                ns,
                "python3",
                "-m",
                "http.server",
                "--bind",
            ])
            .args(["0.0.0.0", &port])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::sleep(Duration::from_secs(1)).await;
        Ok(Self { namespace, server })
    }

    async fn down(mut self) -> Fallible<()> {
        self.server.kill().await?;
        host_run("ip", &["link", "del", VETH]).await?;
        host_run("ip", &["netns", "del", &self.namespace]).await?;
        Ok(())
    }
}
