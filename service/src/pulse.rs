//! Stops a service that no longer answers, so that the service manager starts it again.
//!
//! A process can hang without dying. Ours once ran against its memory limit: nobody could sign in, and to the
//! outside it still looked alive. So it asks itself for a page now and then.
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    time::Duration,
};

use crate::log::note;

const EVERY: Duration = Duration::from_secs(30);
/// Longer than most of what others make us wait for: slow neighbours are no reason to stop.
const PATIENCE: Duration = Duration::from_secs(20);
/// In a row. A busy machine may miss a few.
const MISSES_MAX: u32 = 4;
/// "Internal software error". Anything but 0 makes `Restart=on-failure` start us again.
const EXIT_CODE: i32 = 70;

/// Listening everywhere is not an address to call.
fn callable(listening: SocketAddr) -> SocketAddr {
    let at = match listening.ip() {
        IpAddr::V4(any) if any.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(any) if any.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        one => one,
    };
    SocketAddr::new(at, listening.port())
}

/// Any answer counts, a refusal too. A file of the front end needs both kinds of threads: those that listen
/// and those that read.
fn is_answering(address: SocketAddr, patience: Duration) -> bool {
    let question = format!(
        "GET /version.json HTTP/1.1\r\nhost: localhost:{}\r\nconnection: close\r\n\r\n",
        address.port()
    );
    let ask = || -> std::io::Result<bool> {
        let mut stream = TcpStream::connect_timeout(&address, patience)?;
        stream.set_read_timeout(Some(patience))?;
        stream.set_write_timeout(Some(patience))?;
        stream.write_all(question.as_bytes())?;
        let mut start = [0_u8; 5];
        stream.read_exact(&mut start)?;
        Ok(&start == b"HTTP/")
    };
    ask().unwrap_or(false)
}

/// True when it was silent this many times in a row.
fn is_gone(misses: &mut u32, is_answering: bool) -> bool {
    *misses = if is_answering { 0 } else { *misses + 1 };
    *misses >= MISSES_MAX
}

/// Never returns. Runs on a thread of its own, away from the ones it judges.
#[expect(
    clippy::exit,
    reason = "whoever hangs cannot be asked to stop tidily; both databases survive a hard stop"
)]
pub fn watch(listening: SocketAddr) {
    let address = callable(listening);
    let mut misses = 0;
    loop {
        std::thread::sleep(EVERY);
        if is_gone(&mut misses, is_answering(address, PATIENCE)) {
            note("not answering for minutes: stopping, to be started again");
            std::process::exit(EXIT_CODE);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    const SHORT: Duration = Duration::from_millis(300);

    #[test]
    fn listening_everywhere_is_called_at_home() {
        for (listening, called) in [
            ("0.0.0.0:4185", "127.0.0.1:4185"),
            ("[::]:4185", "[::1]:4185"),
            ("127.0.0.1:4185", "127.0.0.1:4185"),
            ("192.0.2.7:80", "192.0.2.7:80"),
        ] {
            assert_eq!(
                callable(listening.parse().unwrap()),
                called.parse().unwrap()
            );
        }
    }

    /// Somebody who says this to the first caller, and then leaves.
    fn says(reply: &'static [u8]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = [0_u8; 512];
            assert!(stream.read(&mut asked).unwrap() > 0);
            stream.write_all(reply).unwrap();
        });
        address
    }

    #[test]
    fn an_answer_counts_and_silence_does_not() {
        let asks = |address| is_answering(address, SHORT);
        assert!(asks(says(b"HTTP/1.1 404 Not Found\r\n\r\n")));
        assert!(!asks(says(b"nonsense")));
        // The system takes the call, and nobody picks up.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = silent.local_addr().unwrap();
        assert!(!asks(address));
        drop(silent);
        assert!(!asks(address));
    }

    #[test]
    fn only_silence_in_a_row_is_the_end() {
        let mut misses = 0;
        for is_answering in [false, false, false, true, false, false, false] {
            assert!(!is_gone(&mut misses, is_answering));
        }
        assert!(is_gone(&mut misses, false));
    }
}
