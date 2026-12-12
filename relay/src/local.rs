//! Local mode: `wb-relay --local`. One machine, one user, nothing leaves it.
//!
//! The pieces here are plain functions so the rules can be tested without a socket:
//! reading the command line, refusing any address that is not loopback, and naming a board.

use std::net::SocketAddr;
use std::path::PathBuf;

/// The default port of a local board.
pub const DEFAULT_PORT: u16 = 8787;

/// What `--local` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub port: Option<u16>,
    pub data: Option<PathBuf>,
    pub board: String,
    pub open: bool,
}

/// The usage text, for `--help` and for a refused command line.
pub const USAGE: &str = "usage: wb-relay --local [--port N] [--data DIR] [--board NAME] [--open]
  --port N      port on 127.0.0.1 (default 8787)
  --data DIR    where the database and board keys are kept (default ~/.whiteboard-local)
  --board NAME  the board to open or make, kept between runs (default main)
  --open        open the board in the default browser";

/// Read the arguments that follow the program name. `--local` itself must be among them.
/// Err: the reason, to be printed with [`USAGE`].
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<Options>, String> {
    let mut it = args.into_iter();
    let mut local = false;
    let mut o = Options {
        port: None,
        data: None,
        board: "main".into(),
        open: false,
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--local" => local = true,
            "--open" => o.open = true,
            "--port" => {
                let v = it.next().ok_or("--port needs a number")?;
                let p: u16 = v.parse().map_err(|_| format!("not a port: {v}"))?;
                if p == 0 {
                    return Err("port 0 is not allowed".into());
                }
                o.port = Some(p);
            }
            "--data" => {
                let v = it.next().ok_or("--data needs a directory")?;
                if v.is_empty() {
                    return Err("--data needs a directory".into());
                }
                o.data = Some(PathBuf::from(v));
            }
            "--board" => {
                let v = it.next().ok_or("--board needs a name")?;
                if !valid_board_name(&v) {
                    return Err(format!(
                        "a board name is 1 to 40 letters, digits, - or _: {v}"
                    ));
                }
                o.board = v;
            }
            other => return Err(format!("not an option here: {other}")),
        }
    }
    if !local {
        // The other options mean nothing outside local mode: say so rather than ignore them.
        if o.port.is_some() || o.data.is_some() || o.open || o.board != "main" {
            return Err("these options need --local".into());
        }
        return Ok(None);
    }
    Ok(Some(o))
}

/// A name that is safe as a file name: it cannot climb out of the data directory.
pub fn valid_board_name(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Local mode serves this machine only. Err: why the address is refused.
pub fn check_bind(addr: &SocketAddr) -> Result<(), String> {
    if addr.ip().is_loopback() {
        Ok(())
    } else {
        Err(format!(
            "local mode binds loopback only; {} is not a loopback address",
            addr.ip()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Result<Option<Options>, String> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn local_refuses_every_address_that_is_not_loopback() {
        for bad in [
            "0.0.0.0:8787",
            "192.168.1.5:8787",
            "[::]:8787",
            "10.0.0.1:1",
        ] {
            assert!(check_bind(&bad.parse().unwrap()).is_err(), "{bad}");
        }
        for good in ["127.0.0.1:8787", "127.9.9.9:1", "[::1]:8787"] {
            assert!(check_bind(&good.parse().unwrap()).is_ok(), "{good}");
        }
    }

    #[test]
    fn the_command_line_is_read_strictly() {
        assert_eq!(a(&[]).unwrap(), None);
        let o = a(&["--local"]).unwrap().unwrap();
        assert_eq!((o.port, o.board.as_str(), o.open), (None, "main", false));
        let o = a(&["--local", "--port", "9000", "--board", "work_1", "--open"])
            .unwrap()
            .unwrap();
        assert_eq!(
            (o.port, o.board.as_str(), o.open),
            (Some(9000), "work_1", true)
        );
        assert!(a(&["--local", "--port", "x"]).is_err());
        assert!(a(&["--local", "--port", "0"]).is_err());
        assert!(a(&["--local", "--port"]).is_err());
        assert!(a(&["--local", "--board", "../x"]).is_err());
        assert!(a(&["--local", "--board", ""]).is_err());
        assert!(a(&["--local", "--bind", "0.0.0.0"]).is_err());
        assert!(a(&["--port", "9000"]).is_err());
    }
}
