//! The port a process is listening on, asked of the OS, so a helper that picks its own free port
//! is found by its pid: no other process can stand in for it.

/// The TCP ports process `pid`, this one or a child of it, is listening on.
#[cfg(target_os = "macos")]
pub fn listening_ports(pid: u32) -> Vec<u16> {
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return Vec::new();
    };
    sockets(pid)
        .into_iter()
        .filter_map(|fd| listener_port(pid, fd))
        .collect()
}

/// The socket file descriptors process `pid` has open.
#[cfg(target_os = "macos")]
fn sockets(pid: libc::c_int) -> Vec<i32> {
    const ENTRY: usize = size_of::<libc::proc_fdinfo>();
    // SAFETY: with no buffer, the call only answers the size the list needs.
    let needed =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    let Ok(needed) = usize::try_from(needed) else {
        return Vec::new();
    };
    let empty = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut list = vec![empty; needed / ENTRY];
    let Ok(size) = libc::c_int::try_from(list.len() * ENTRY) else {
        return Vec::new();
    };
    // SAFETY: `list` is `size` bytes of `proc_fdinfo`, which the call fills at most.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            list.as_mut_ptr().cast(),
            size,
        )
    };
    list.truncate(usize::try_from(filled).unwrap_or(0) / ENTRY);
    list.iter()
        .filter(|entry| entry.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .map(|entry| entry.proc_fd)
        .collect()
}

/// The local port of `pid`'s socket `fd` if it is a TCP socket listening for connections.
#[cfg(target_os = "macos")]
fn listener_port(pid: libc::c_int, fd: i32) -> Option<u16> {
    // From <sys/proc_info.h>, which libc does not carry: the flavor, the size of its
    // `struct socket_fdinfo`, where the fields read here start in it, and their values.
    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    const SOCKET_FDINFO_SIZE: usize = 792;
    const KIND: usize = 256;
    const LOCAL_PORT: usize = 268;
    const TCP_STATE: usize = 344;
    const SOCKINFO_TCP: i32 = 2;
    const TSI_S_LISTEN: i32 = 1;

    let mut info = [0u8; SOCKET_FDINFO_SIZE];
    // SAFETY: `info` is as long as the size given, which the call fills at most.
    let filled = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDSOCKETINFO,
            info.as_mut_ptr().cast(),
            SOCKET_FDINFO_SIZE as libc::c_int,
        )
    };
    if usize::try_from(filled) != Ok(SOCKET_FDINFO_SIZE) {
        return None;
    }
    let field =
        |at: usize| i32::from_ne_bytes([info[at], info[at + 1], info[at + 2], info[at + 3]]);
    (field(KIND) == SOCKINFO_TCP && field(TCP_STATE) == TSI_S_LISTEN)
        // The port is in network byte order, in the low half of the field.
        .then(|| u16::from_be(field(LOCAL_PORT) as u16))
}

/// The TCP ports process `pid`, this one or a child of it, is listening on.
#[cfg(windows)]
pub fn listening_ports(pid: u32) -> Vec<u16> {
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER,
    };
    const AF_INET: u32 = 2;
    /// The numbers in a `MIB_TCPROW_OWNER_PID`, all `u32`: state, local address, local port,
    /// remote address, remote port, owning pid.
    const ROW: usize = 6;
    const LOCAL_PORT: usize = 2;
    const OWNING_PID: usize = 5;

    // The table is a count and then its rows. It can grow between two calls, so it is asked
    // for again until it fits.
    let mut table: Vec<u32> = Vec::new();
    loop {
        let mut bytes = (table.len() * size_of::<u32>()) as u32;
        // SAFETY: `table` is `bytes` long and aligned for the table's `u32`s; the call fills it
        // at most, and answers the size it needs in `bytes` when that is more.
        let result = unsafe {
            GetExtendedTcpTable(
                Some(table.as_mut_ptr().cast()),
                &raw mut bytes,
                false,
                AF_INET,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER.0 {
            table.resize((bytes as usize).div_ceil(size_of::<u32>()), 0);
        } else if result == NO_ERROR.0 {
            break;
        } else {
            return Vec::new();
        }
    }
    let Some((count, rows)) = table.split_first() else {
        return Vec::new();
    };
    rows.as_chunks::<ROW>()
        .0
        .iter()
        .take(*count as usize)
        .filter(|row| row[OWNING_PID] == pid)
        // The port is in network byte order, in the low half of the field.
        .map(|row| u16::from_be(row[LOCAL_PORT] as u16))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    /// A listener of this process is found, and only a listener: not the other end of a
    /// connection to it.
    #[test]
    fn finds_the_ports_a_process_listens_on() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let ports = listening_ports(std::process::id());
        assert!(ports.contains(&listener.local_addr().unwrap().port()));
        assert!(!ports.contains(&client.local_addr().unwrap().port()));
    }
}
