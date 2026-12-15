//! Signals attest that the real preview window's own UI thread dispatched work.
//! Stdout is a private byte stream when explicitly launched by ShellGuard.
use std::{
    cell::Cell,
    io::{self, Write},
    rc::Rc,
    sync::mpsc::{self, Receiver, SyncSender},
    time::Duration,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::Console::{GetStdHandle, STD_OUTPUT_HANDLE},
};

#[derive(Clone)]
pub struct Protocol(Rc<State>);

struct State {
    send: SyncSender<u8>,
    flushed: Receiver<io::Result<()>>,
    ready_sent: Cell<bool>,
    requested: Cell<bool>,
}

impl gpui::Global for Protocol {}

impl Protocol {
    pub fn connect() -> io::Result<Self> {
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
            return Err(io::Error::other(
                "supervised preview requires a dedicated stdout pipe",
            ));
        }
        let (send, outgoing) = mpsc::sync_channel(2);
        let (result, flushed) = mpsc::sync_channel(1);
        // Writer can block in Windows I/O; only the actual UI loop produces R/H.
        std::thread::Builder::new()
            .name("shell-guard-pipe".into())
            .spawn(move || {
                let mut stdout = io::stdout().lock();
                for signal in outgoing {
                    let write = stdout.write_all(&[signal]).and_then(|_| stdout.flush());
                    if signal == b'Q' || write.is_err() {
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

    /// Explicit controls request Q; external WM_CLOSE and crashes never do.
    /// Called on the UI thread after the message loop and window cleanup.
    pub fn finish(&self) -> io::Result<()> {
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
