//! Loopback pages for the real browser engine.

use std::net::{TcpListener, TcpStream};

/// Answers every connection to `listener` on a thread of its own. Chromium opens connections it may never
/// send a request on; a server that reads one after the other waits for such a connection, and the page
/// behind it never loads.
pub(crate) fn serve_each(listener: TcpListener, answer: impl Fn(TcpStream) + Send + Sync + 'static) {
    let answer = std::sync::Arc::new(answer);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            drop(stream.set_nonblocking(false));
            let answer = std::sync::Arc::clone(&answer);
            std::thread::spawn(move || answer(stream));
        }
    });
}
