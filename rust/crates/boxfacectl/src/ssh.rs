//! SSH through the API: `ssh-proxy` relays to an environment's sshd, and `ssh-config` writes
//! the Host blocks that use it.

use std::path::Path;

use boxface_api_client::ApiClient;

use crate::{Failure, Outcome, resolve, running};

/// The port sshd listens on in the guest.
const SSH_PORT: u16 = 22;

/// Relays stdin and stdout to the environment's sshd until either side closes, starting the
/// environment first if it is stopped.
pub async fn proxy(client: &ApiClient, name: &str) -> Result<Outcome, Failure> {
    let Some(environment) = running(client, name).await? else {
        return Ok(Outcome::Interrupted);
    };
    let sshd = client.port(environment.id, SSH_PORT).await?;
    sshd.relay(tokio::io::join(tokio::io::stdin(), tokio::io::stdout()))
        .await?;
    Ok(Outcome::Done)
}

/// Prints a Host block for each environment, or those named, each reaching it through
/// `ssh-proxy` with this program and configuration file.
pub async fn config(
    client: &ApiClient,
    config: &Path,
    user: &str,
    names: &[String],
) -> Result<Outcome, Failure> {
    let environments = if names.is_empty() {
        client.environments().await?
    } else {
        let mut environments = Vec::new();
        for name in names {
            environments.push(resolve(client, name).await?);
        }
        environments
    };
    let program = std::env::current_exe()?;
    // ssh runs the ProxyCommand from wherever it is run.
    let config = std::path::absolute(config)?;
    println!("# Written by boxfacectl ssh-config, for ~/.ssh/config to Include.");
    for environment in environments {
        let name = environment.name.as_str();
        println!(
            "\nHost {name}.boxface\n  User {user}\n  ProxyCommand {}",
            proxy_command(&program, &config, name)
        );
    }
    Ok(Outcome::Done)
}

/// The ProxyCommand that runs `ssh-proxy NAME` with this program and configuration file. ssh
/// expands `%` in it, then runs it with the shell.
fn proxy_command(program: &Path, config: &Path, name: &str) -> String {
    let quoted = |path: &Path| {
        let text = path.to_string_lossy();
        format!("'{}'", text.replace('\'', r"'\''").replace('%', "%%"))
    };
    format!(
        "{} --config {} ssh-proxy {name}",
        quoted(program),
        quoted(config)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_command_survives_the_shell_and_ssh() {
        let command = proxy_command(
            Path::new("/opt/it's/boxfacectl"),
            Path::new("/home/me/100%/boxfacectl.toml"),
            "dev",
        );
        assert_eq!(
            command,
            r"'/opt/it'\''s/boxfacectl' --config '/home/me/100%%/boxfacectl.toml' ssh-proxy dev"
        );
    }
}
