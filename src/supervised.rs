//! Signals attest that the real preview window's own UI thread dispatched work.
//! Stdout is a private byte stream when explicitly launched by ShellGuard.
use std::{
    cell::Cell,
    fs::File,
    io::{self, Read, Write},
    os::windows::io::FromRawHandle,
    ptr::null_mut,
    rc::Rc,
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
};

#[derive(Clone)]
pub struct Protocol(Rc<State>);

struct State {
    send: SyncSender<u8>,
    flushed: Receiver<io::Result<()>>,
    ready_sent: Cell<bool>,
    requested: Cell<bool>,
    session_ending: Cell<bool>,
}

impl gpui::Global for Protocol {}

impl Protocol {
    pub fn connect() -> io::Result<Self> {
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        let lifetime = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE
            || unsafe { GetFileType(lifetime) } != FILE_TYPE_PIPE
        {
            return Err(io::Error::other(
                "supervised preview requires dedicated stdout and lifetime stdin pipes",
            ));
        }
        // These are private protocol handles, not the stdio of programs opened
        // via Start. Clear both ambient stdio slots before any UI/launch.
        // SAFETY: two live, distinct inherited pipe handles; transfer their
        // only local ownership to File after successfully detaching both.
        let (mut input, mut output) = unsafe {
            if handle == lifetime
                || SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0
                || SetHandleInformation(lifetime, HANDLE_FLAG_INHERIT, 0) == 0
                || SetStdHandle(STD_INPUT_HANDLE, null_mut()) == 0
                || SetStdHandle(STD_OUTPUT_HANDLE, null_mut()) == 0
            {
                return Err(io::Error::last_os_error());
            }
            (
                File::from_raw_handle(lifetime),
                File::from_raw_handle(handle),
            )
        };
        // The guard owns the only write end; it sends no data. EOF (or an
        // invalid lifetime channel) closes only this process, even if UI hangs.
        std::thread::Builder::new()
            .name("shell-guard-lifetime".into())
            .spawn(move || {
                let _ = input.read(&mut [0u8]);
                std::process::exit(74);
            })?;
        let (send, outgoing) = mpsc::sync_channel(4);
        let (result, flushed) = mpsc::sync_channel(1);
        // Writer can block in Windows I/O; only the actual UI loop produces R/H.
        std::thread::Builder::new()
            .name("shell-guard-pipe".into())
            .spawn(move || {
                for signal in outgoing {
                    let write = output.write_all(&[signal]).and_then(|_| output.flush());
                    if matches!(signal, b'Q' | b'E') || write.is_err() {
                        let _ = result.send(write);
                        break;
                    }
                }
            })?;
        Ok(Self(Rc::new(State {
            send,
            flushed,
            ready_sent: Cell::new(false),
            requested: Cell::new(false),
            session_ending: Cell::new(false),
        })))
    }

    /// Only called after dispatching a message for the visible native taskbar.
    pub fn dispatch(&self) -> io::Result<()> {
        let signal = if self.0.ready_sent.get() { b'H' } else { b'R' };
        self.try_send(signal)?;
        self.0.ready_sent.set(true);
        Ok(())
    }

    pub fn request_quit(&self) {
        self.0.requested.set(true);
    }

    /// Only confirmed WM_ENDSESSION is terminal; QUERY and cancellation never get here.
    pub fn session_ending(&self) -> io::Result<()> {
        if !self.0.session_ending.get() {
            self.try_send(b'E')?;
            self.0.session_ending.set(true);
        }
        Ok(())
    }

    /// Explicit controls request Q; external WM_CLOSE and crashes never do.
    /// Called on the UI thread after the message loop and window cleanup.
    pub fn finish(&self) -> io::Result<()> {
        if self.0.session_ending.get() {
            return self
                .0
                .flushed
                .recv_timeout(Duration::from_millis(750))
                .map_err(io::Error::other)?;
        }
        if !self.0.requested.get() {
            return Ok(());
        }
        if !self.0.ready_sent.get() {
            return Err(io::Error::other("preview quit before UI readiness"));
        }
        self.try_send(b'Q')?;
        self.0
            .flushed
            .recv_timeout(Duration::from_millis(750))
            .map_err(io::Error::other)??;
        Ok(())
    }

    fn try_send(&self, signal: u8) -> io::Result<()> {
        self.0.send.try_send(signal).map_err(io::Error::other)
    }
}
