//! Lightweight UDP router event loop (`orpheus-game` thread).
//!
//! Polls incoming UDP datagrams and external `GameService` requests, performing
//! only non-blocking routing, cipher open, immediate bare ACKs, and lifecycle
//! coordination while each live `Room` runs on its own persistent OS thread.

use std::net::UdpSocket as StdUdpSocket;

use super::*;

pub(super) const GAME_SOCKET: Token = Token(0);
pub(super) const REQUESTS: Token = Token(1);
pub(super) const RECEIVE_BATCH: usize = 64;
pub(super) const INPUT_PER_PEER: usize = 16;
pub(super) const INPUT_PER_TURN: usize = 64;

const ROUTER_SWEEP_PERIOD: Duration = Duration::from_millis(16);

pub(super) fn leave_message() -> Message {
    Message {
        id: 20304,
        fields: Fields::from([(0x78, Value::Unsigned(0)), (0x79, Value::Bool(false))]),
    }
}

pub(super) fn wall_nanoseconds() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(now.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
pub(super) fn send(socket: &UdpSocket, outgoing: Outgoing) -> io::Result<u32> {
    let count = socket.send_to(&outgoing.datagram, outgoing.address)?;
    if count != outgoing.datagram.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "partial game datagram",
        ));
    }
    Ok(outgoing.sequence)
}

pub(super) struct WorkerOptions {
    pub(super) collect_timing: bool,
    #[cfg(any(test, feature = "inspector"))]
    pub(super) debug_control: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    socket: UdpSocket,
    tx_socket: Arc<StdUdpSocket>,
    mut poll: Poll,
    requests: mpsc::Receiver<Request>,
    stopping: Arc<AtomicBool>,
    schemas: Arc<Schemas>,
    ready: mpsc::SyncSender<io::Result<()>>,
    options: WorkerOptions,
) -> io::Result<()> {
    let patrol = match PatrolScript::load() {
        Ok(patrol) => patrol,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(());
        }
    };
    let start = Instant::now();
    let mut router = router::UdpRouter::new(
        schemas,
        patrol,
        tx_socket,
        start,
        options.collect_timing,
        #[cfg(any(test, feature = "inspector"))]
        options.debug_control,
    );
    #[cfg(feature = "inspector")]
    {
        crate::owner_trace::enabled();
        crate::owner_trace::start_playtest_capture();
    }
    if ready.send(Ok(())).is_err() {
        return Ok(());
    }
    let mut next_sweep = ROUTER_SWEEP_PERIOD;
    let mut events = Events::with_capacity(4);
    // An oversized datagram must never be accepted as a truncated valid one.
    let mut buffer = [0; 65_536];
    let mut socket_ready = false;
    while !stopping.load(Ordering::Acquire) {
        let mut handled = 0;
        for request in requests.try_iter().take(RECEIVE_BATCH) {
            router.handle_request(request, start.elapsed())?;
            handled += 1;
        }
        if socket_ready {
            for _ in 0..RECEIVE_BATCH {
                match socket.recv_from(&mut buffer) {
                    Ok((count, address)) => {
                        router.receive_datagram(&buffer[..count], address, start.elapsed())?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        socket_ready = false;
                        break;
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => {
                        router.shutdown();
                        return Err(error);
                    }
                }
            }
        }
        let now = start.elapsed();
        if now >= next_sweep {
            router.sweep_expired(now)?;
            next_sweep = now.saturating_add(ROUTER_SWEEP_PERIOD);
        }
        let timeout = if socket_ready || handled == RECEIVE_BATCH {
            Duration::ZERO
        } else {
            next_sweep.saturating_sub(start.elapsed())
        };
        match poll.poll(&mut events, Some(timeout)) {
            Ok(()) => {
                socket_ready |= events.iter().any(|event| event.token() == GAME_SOCKET);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                router.shutdown();
                return Err(error);
            }
        }
    }
    router.shutdown();
    Ok(())
}
