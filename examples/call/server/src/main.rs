//! The call example's signaling server.
//!
//! ```text
//! call-server [--listen ADDR] [--stun URL]... [--turn URL]...
//!             [--turn-user USER] [--turn-credential SECRET]
//! ```
//!
//! It listens on `0.0.0.0:8790` unless `--listen` says otherwise. Each
//! `--stun` URL is a STUN server the clients' calls learn their public
//! address from; the `--turn` URLs are one TURN server's ways in (UDP,
//! TCP), which relays calls with `--turn-user` and `--turn-credential`.
//! The environment says the same where no flag does: `CALL_LISTEN`,
//! `CALL_STUN` and `CALL_TURN` (each a comma-separated list),
//! `CALL_TURN_USER`, `CALL_TURN_CREDENTIAL`.

use std::net::TcpListener;
use std::process::ExitCode;

use viso_example_call_protocol::DEFAULT_PORT;
use viso_example_call_server::{Config, IceServer, serve};

const USAGE: &str = "usage: call-server [--listen ADDR] [--stun URL]... [--turn URL]... \
                     [--turn-user USER] [--turn-credential SECRET]";

/// What the command line and the environment ask for.
#[derive(Debug, Default, PartialEq)]
struct Options {
    listen: Option<String>,
    stun: Vec<String>,
    turn: Vec<String>,
    turn_user: Option<String>,
    turn_credential: Option<String>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
        let mut options = Options::default();
        while let Some(flag) = args.next() {
            if flag == "-h" || flag == "--help" {
                return Err(USAGE.to_owned());
            }
            let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--listen" => options.listen = Some(value()?),
                "--stun" => options.stun.push(value()?),
                "--turn" => options.turn.push(value()?),
                "--turn-user" => options.turn_user = Some(value()?),
                "--turn-credential" => options.turn_credential = Some(value()?),
                other => return Err(format!("unknown argument {other}\n{USAGE}")),
            }
        }
        Ok(options)
    }

    /// Fills what the flags left out from `var`, the environment.
    fn or_from(mut self, var: impl Fn(&str) -> Option<String>) -> Options {
        let list = |name: &str| -> Vec<String> {
            var(name)
                .map(|v| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        self.listen = self.listen.or_else(|| var("CALL_LISTEN"));
        if self.stun.is_empty() {
            self.stun = list("CALL_STUN");
        }
        if self.turn.is_empty() {
            self.turn = list("CALL_TURN");
        }
        self.turn_user = self.turn_user.or_else(|| var("CALL_TURN_USER"));
        self.turn_credential = self.turn_credential.or_else(|| var("CALL_TURN_CREDENTIAL"));
        self
    }

    /// The servers the clients are handed: one a STUN URL, and the TURN
    /// URLs as one server with its credentials.
    fn ice_servers(&self) -> Result<Vec<IceServer>, String> {
        let mut servers: Vec<IceServer> = self
            .stun
            .iter()
            .map(|url| IceServer {
                urls: vec![url.clone()],
                username: None,
                credential: None,
            })
            .collect();
        if !self.turn.is_empty() {
            let (Some(user), Some(credential)) = (&self.turn_user, &self.turn_credential) else {
                return Err("a TURN server needs --turn-user and --turn-credential".into());
            };
            servers.push(IceServer {
                urls: self.turn.clone(),
                username: Some(user.clone()),
                credential: Some(credential.clone()),
            });
        }
        Ok(servers)
    }
}

fn main() -> ExitCode {
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(options) => options.or_from(|name| std::env::var(name).ok()),
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let ice_servers = match options.ice_servers() {
        Ok(servers) => servers,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let listen = options
        .listen
        .clone()
        .unwrap_or_else(|| format!("0.0.0.0:{DEFAULT_PORT}"));
    let listener = match TcpListener::bind(&listen) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("cannot listen on {listen}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let at = listener.local_addr().map_or(listen, |a| a.to_string());
    eprintln!("call-server listening on ws://{at}");
    for server in &ice_servers {
        eprintln!("  ICE: {}", server.urls.join(", "));
    }
    let error = serve(
        &listener,
        Config {
            ice_servers,
            log: true,
        },
    );
    eprintln!("call-server stopped: {error}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn flags_win_over_the_environment() {
        let options = Options::parse(args(&[
            "--listen",
            "127.0.0.1:9000",
            "--stun",
            "stun:a:3478",
            "--turn",
            "turn:b?transport=udp",
            "--turn",
            "turn:b?transport=tcp",
            "--turn-user",
            "u",
        ]))
        .unwrap()
        .or_from(|name| match name {
            "CALL_LISTEN" => Some("0.0.0.0:1".into()),
            "CALL_STUN" => Some("stun:ignored".into()),
            "CALL_TURN_CREDENTIAL" => Some("secret".into()),
            _ => None,
        });
        assert_eq!(options.listen.as_deref(), Some("127.0.0.1:9000"));
        let servers = options.ice_servers().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].urls, ["stun:a:3478"]);
        assert_eq!(servers[1].urls.len(), 2);
        assert_eq!(servers[1].credential.as_deref(), Some("secret"));
    }

    #[test]
    fn the_environment_fills_in_lists() {
        let options = Options::default().or_from(|name| match name {
            "CALL_STUN" => Some("stun:a, stun:b,".into()),
            _ => None,
        });
        assert_eq!(options.stun, ["stun:a", "stun:b"]);
        assert!(options.ice_servers().unwrap().len() == 2);
    }

    #[test]
    fn turn_needs_credentials_and_flags_values() {
        let options = Options::parse(args(&["--turn", "turn:b"])).unwrap();
        assert!(options.ice_servers().is_err());
        assert!(Options::parse(args(&["--stun"])).is_err());
        assert!(Options::parse(args(&["--port", "1"])).is_err());
    }
}
