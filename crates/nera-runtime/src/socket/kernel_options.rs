//! Integer socket options not exposed by socket2's portable API.

use super::KernelOption;
use std::io;

fn native(option: KernelOption) -> Option<(i32, i32)> {
    #[cfg(all(
        unix,
        any(
            target_vendor = "apple",
            target_os = "linux",
            target_os = "android",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "illumos",
            target_os = "solaris",
            target_os = "aix",
            target_os = "hurd"
        )
    ))]
    use libc::{IPPROTO_TCP, TCP_KEEPCNT, TCP_KEEPINTVL};
    #[cfg(unix)]
    use libc::{SOL_SOCKET, SO_DONTROUTE};
    #[cfg(windows)]
    use windows_sys::Win32::Networking::WinSock::{
        IPPROTO_TCP, SOL_SOCKET, SO_DONTROUTE, TCP_KEEPCNT, TCP_KEEPINTVL,
    };
    match option {
        #[cfg(all(
            unix,
            not(any(
                target_os = "solaris",
                target_os = "illumos",
                target_os = "cygwin",
                target_os = "nuttx"
            ))
        ))]
        KernelOption::ReusePort => Some((SOL_SOCKET, libc::SO_REUSEPORT)),
        KernelOption::DontRoute => Some((SOL_SOCKET, SO_DONTROUTE)),
        #[cfg(any(
            windows,
            target_vendor = "apple",
            target_os = "linux",
            target_os = "android",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "illumos",
            target_os = "solaris",
            target_os = "aix",
            target_os = "hurd"
        ))]
        KernelOption::KeepCount | KernelOption::KeepInterval => {
            let name = if option == KernelOption::KeepCount {
                TCP_KEEPCNT
            } else {
                TCP_KEEPINTVL
            };
            Some((IPPROTO_TCP, name))
        }
        _ => None,
    }
}

pub(super) fn read_int(socket: &socket2::Socket, option: KernelOption) -> io::Result<i32> {
    let (level, name) = native(option).ok_or(io::ErrorKind::Unsupported)?;
    platform::read(socket, level, name)
}

pub(super) fn write_int(
    socket: &socket2::Socket,
    option: KernelOption,
    value: i32,
) -> io::Result<()> {
    let (level, name) = native(option).ok_or(io::ErrorKind::Unsupported)?;
    platform::write(socket, level, name, value)
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::fd::AsRawFd;

    pub(super) fn read(socket: &socket2::Socket, level: i32, name: i32) -> io::Result<i32> {
        let mut value = 0i32;
        let mut size = size_of::<i32>() as libc::socklen_t;
        // These options take a C int; the socket and both out-pointers live for the call.
        let result = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                level,
                name,
                (&mut value as *mut i32).cast(),
                &mut size,
            )
        };
        if result == 0 {
            Ok(value)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn write(
        socket: &socket2::Socket,
        level: i32,
        name: i32,
        value: i32,
    ) -> io::Result<()> {
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                level,
                name,
                (&value as *const i32).cast(),
                size_of::<i32>() as libc::socklen_t,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{getsockopt, setsockopt, WSAGetLastError};

    pub(super) fn read(socket: &socket2::Socket, level: i32, name: i32) -> io::Result<i32> {
        let mut value = 0i32;
        let mut size = size_of::<i32>() as i32;
        let result = unsafe {
            getsockopt(
                socket.as_raw_socket() as usize,
                level,
                name,
                (&mut value as *mut i32).cast(),
                &mut size,
            )
        };
        if result == 0 {
            Ok(value)
        } else {
            Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
        }
    }

    pub(super) fn write(
        socket: &socket2::Socket,
        level: i32,
        name: i32,
        value: i32,
    ) -> io::Result<()> {
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as usize,
                level,
                name,
                (&value as *const i32).cast(),
                size_of::<i32>() as i32,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
        }
    }
}
