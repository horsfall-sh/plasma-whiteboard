//! Local mode (`wb-relay local-mcp` and `local-serve`). One machine, one user, nothing leaves it.
//!
//! The pieces here are plain functions so the rules can be tested without a socket:
//! refusing any address that is not loopback, and naming a board.

use std::net::SocketAddr;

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
    fn a_board_name_cannot_climb_out_of_the_data_folder() {
        for good in ["main", "work_1", "a-b"] {
            assert!(valid_board_name(good), "{good}");
        }
        for bad in ["", "../x", "a/b", "a.b", &"x".repeat(41)] {
            assert!(!valid_board_name(bad), "{bad}");
        }
    }
}
