//! Interactive SSH credential prompt, used as the `SSH_ASKPASS` helper.
//!
//! The persistent SSH transport keeps `ssh`'s stdin and stdout for its
//! request/response protocol and pipes its stderr for diagnostics. In that
//! setup OpenSSH cannot ask the user anything by itself:
//!
//! * the Win32 OpenSSH client prompts on the console, which blocks silently
//!   when the child has no usable console (Git Bash/mintty, services, a
//!   redirected session);
//! * the Git/MSYS2 OpenSSH client opens `/dev/tty`, finds no pty below a
//!   native (non-MSYS) parent and silently sends an empty password, so the
//!   server answers "Permission denied";
//! * reading a password from stdin is impossible because stdin carries the
//!   protocol.
//!
//! OpenSSH delegates to `$SSH_ASKPASS` when `SSH_ASKPASS_REQUIRE=force`
//! (OpenSSH 8.4+): for password prompts, for key passphrases and for the
//! host-key confirmation question. The transport therefore points
//! `SSH_ASKPASS` at the muxito executable itself with [`MARKER_ENV`] set; when
//! started that way the binary runs [`run()`]: it writes the prompt (arg 1) to
//! the user's terminal, reads the answer with echo disabled and prints the
//! answer to stdout, which is the pipe OpenSSH reads.
//!
//! Nothing is stored, cached, logged or put on a command line: the answer only
//! travels through that pipe. Host-key verification stays in OpenSSH - the user
//! still sees the fingerprint question and has to confirm it.

use std::io::{self, Write};

/// Environment variable that marks a muxito process as the askpass helper.
pub const MARKER_ENV: &str = "MUXITO_SSH_ASKPASS";

/// True when this process was started as OpenSSH's askpass helper.
pub fn active() -> bool {
    active_for(std::env::var_os(MARKER_ENV).as_deref())
}

fn active_for(value: Option<&std::ffi::OsStr>) -> bool {
    matches!(value, Some(v) if !v.is_empty())
}

/// Where the prompt goes and where the answer comes from.
trait Prompt {
    /// Show the prompt text (as passed by OpenSSH) on the user's terminal.
    fn write_prompt(&mut self, prompt: &str) -> io::Result<()>;
    /// Read one line with echo disabled.
    fn read_answer(&mut self) -> io::Result<String>;
    /// Move the cursor to a fresh line after the (invisible) input.
    fn end_line(&mut self) -> io::Result<()>;
}

/// Prompt on `tty` and write the answer to `out` (the pipe to OpenSSH).
///
/// The answer is stripped of the trailing line ending; everything else is
/// passed through unchanged (a host-key answer such as `yes` or the
/// fingerprint, a password with spaces, ...).
fn exchange<T: Prompt, W: Write>(tty: &mut T, prompt: &str, out: &mut W) -> io::Result<()> {
    tty.write_prompt(prompt)?;
    let answer = tty.read_answer()?;
    tty.end_line()?;
    let answer = answer.trim_end_matches(['\r', '\n']);
    out.write_all(answer.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Entry point for the askpass invocation: exit code 0 when the answer was
/// written, 1 otherwise (OpenSSH then reports that askpass failed).
pub fn run() -> i32 {
    let prompt = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Password: ".to_string());
    let mut tty = match platform::Tty::open() {
        Ok(tty) => tty,
        Err(e) => {
            eprintln!("muxito: cannot prompt for SSH credentials: {e}");
            return 1;
        }
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match exchange(&mut tty, &prompt, &mut out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("muxito: cannot prompt for SSH credentials: {e}");
            1
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::CString;
    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::unix::io::{AsRawFd, FromRawFd};

    /// The controlling terminal (`/dev/tty`), with echo disabled while reading.
    pub struct Tty {
        /// Handle the prompt is written to.
        out: File,
        /// Handle the answer is read from.
        input: BufReader<File>,
        saved: Option<libc::termios>,
    }

    impl Tty {
        pub fn open() -> io::Result<Self> {
            let name = CString::new("/dev/tty").expect("static path");
            // SAFETY: `name` is a valid NUL-terminated path; `open` returns a
            // fresh descriptor or -1.
            let fd = unsafe { libc::open(name.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor that we own.
            let raw = unsafe { File::from_raw_fd(fd) };
            let out = raw.try_clone()?;
            Ok(Tty {
                out,
                input: BufReader::new(raw),
                saved: None,
            })
        }

        fn disable_echo(&mut self) -> io::Result<()> {
            let fd = self.input.get_ref().as_raw_fd();
            let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
            // SAFETY: `fd` is the open terminal and `termios` a valid out area.
            if unsafe { libc::tcgetattr(fd, termios.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: tcgetattr succeeded, so the value is initialised.
            let saved = unsafe { termios.assume_init() };
            let mut quiet = saved;
            quiet.c_lflag &= !libc::ECHO;
            // SAFETY: `quiet` is a valid termios for this descriptor.
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) } != 0 {
                return Err(io::Error::last_os_error());
            }
            self.saved = Some(saved);
            Ok(())
        }

        fn restore(&mut self) {
            if let Some(saved) = self.saved.take() {
                let fd = self.input.get_ref().as_raw_fd();
                // SAFETY: restores the settings captured from this descriptor.
                unsafe {
                    libc::tcsetattr(fd, libc::TCSANOW, &saved);
                }
            }
        }
    }

    impl Drop for Tty {
        fn drop(&mut self) {
            self.restore();
        }
    }

    impl super::Prompt for Tty {
        fn write_prompt(&mut self, prompt: &str) -> io::Result<()> {
            self.out.write_all(prompt.as_bytes())?;
            self.out.flush()
        }

        fn read_answer(&mut self) -> io::Result<String> {
            self.disable_echo()?;
            let mut line = String::new();
            let read = self.input.read_line(&mut line);
            self.restore();
            read?;
            Ok(line)
        }

        fn end_line(&mut self) -> io::Result<()> {
            self.out.write_all(b"\n")?;
            self.out.flush()
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::io::AsRawHandle;

    // The console calls needed to prompt without echo; values from the Windows
    // SDK (<WinCon.h>), handles are `HANDLE` (`*mut c_void`).
    const ENABLE_ECHO_INPUT: u32 = 0x0004;
    const ENABLE_LINE_INPUT: u32 = 0x0002;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
        fn WriteConsoleW(
            handle: *mut c_void,
            buf: *const u16,
            len: u32,
            written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
        fn ReadConsoleW(
            handle: *mut c_void,
            buf: *mut u16,
            len: u32,
            read: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
    }

    /// The console this process is attached to (`CONIN$` / `CONOUT$`).
    ///
    /// The askpass helper is started by `ssh`, whose stdin/stdout/stderr are
    /// the protocol and diagnostic pipes, so the console has to be opened by
    /// device name instead of through the standard handles. Under a real
    /// console (PowerShell, cmd) as well as under mintty's ConPTY this is the
    /// terminal the user is looking at.
    pub struct Tty {
        conin: File,
        conout: File,
        saved_mode: Option<u32>,
    }

    impl Tty {
        pub fn open() -> io::Result<Self> {
            let conin = OpenOptions::new().read(true).write(true).open("CONIN$")?;
            let conout = OpenOptions::new().read(true).write(true).open("CONOUT$")?;
            Ok(Tty {
                conin,
                conout,
                saved_mode: None,
            })
        }

        fn handle(file: &File) -> *mut c_void {
            file.as_raw_handle()
        }
    }

    impl Drop for Tty {
        fn drop(&mut self) {
            if let Some(mode) = self.saved_mode.take() {
                // SAFETY: restores the console mode captured from this handle.
                unsafe {
                    SetConsoleMode(Self::handle(&self.conin), mode);
                }
            }
        }
    }

    impl super::Prompt for Tty {
        fn write_prompt(&mut self, prompt: &str) -> io::Result<()> {
            let wide: Vec<u16> = prompt.encode_utf16().collect();
            let mut rest = wide.as_slice();
            while !rest.is_empty() {
                let mut written: u32 = 0;
                // SAFETY: `rest` is a valid UTF-16 buffer for the console.
                let ok = unsafe {
                    WriteConsoleW(
                        Self::handle(&self.conout),
                        rest.as_ptr(),
                        rest.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return Err(io::Error::last_os_error());
                }
                rest = &rest[written as usize..];
            }
            Ok(())
        }

        fn read_answer(&mut self) -> io::Result<String> {
            let handle = Self::handle(&self.conin);
            let mut mode: u32 = 0;
            // SAFETY: `handle` is the open console input, `mode` an out area.
            if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let quiet = (mode & !ENABLE_ECHO_INPUT) | ENABLE_LINE_INPUT;
            // SAFETY: `quiet` keeps line editing but turns echo off.
            if unsafe { SetConsoleMode(handle, quiet) } == 0 {
                return Err(io::Error::last_os_error());
            }
            self.saved_mode = Some(mode);
            let mut buf = [0u16; 512];
            let mut read: u32 = 0;
            // SAFETY: `buf` is a writable UTF-16 buffer for the console.
            let ok = unsafe {
                ReadConsoleW(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: restores the original mode; the input has been consumed.
            unsafe {
                SetConsoleMode(handle, mode);
            }
            self.saved_mode = None;
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let len = (read as usize).min(buf.len());
            Ok(String::from_utf16_lossy(&buf[..len]))
        }

        fn end_line(&mut self) -> io::Result<()> {
            self.write_prompt("\r\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeTty {
        prompt: String,
        answer: String,
        ended: bool,
    }

    impl Prompt for FakeTty {
        fn write_prompt(&mut self, prompt: &str) -> io::Result<()> {
            self.prompt.push_str(prompt);
            Ok(())
        }

        fn read_answer(&mut self) -> io::Result<String> {
            Ok(self.answer.clone())
        }

        fn end_line(&mut self) -> io::Result<()> {
            self.ended = true;
            Ok(())
        }
    }

    #[test]
    fn only_the_answer_goes_to_stdout() {
        let mut tty = FakeTty {
            prompt: String::new(),
            answer: "s3cret-with spaces\n".to_string(),
            ended: false,
        };
        let mut out: Vec<u8> = Vec::new();
        exchange(&mut tty, "user@host's password: ", &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "s3cret-with spaces\n");
        assert_eq!(tty.prompt, "user@host's password: ");
        assert!(tty.ended, "a newline is printed after the invisible input");
    }

    #[test]
    fn host_key_answers_are_passed_through_verbatim() {
        let prompt = "The authenticity of host '[host]:22' can't be established.\nRSA key fingerprint is SHA256:abc.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";
        let mut tty = FakeTty {
            prompt: String::new(),
            answer: "yes\r\n".to_string(),
            ended: false,
        };
        let mut out: Vec<u8> = Vec::new();
        exchange(&mut tty, prompt, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "yes\n");
        assert_eq!(tty.prompt, prompt);
    }

    #[test]
    fn an_empty_answer_is_an_empty_line() {
        let mut tty = FakeTty {
            prompt: String::new(),
            answer: "\n".to_string(),
            ended: false,
        };
        let mut out: Vec<u8> = Vec::new();
        exchange(&mut tty, "Password: ", &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "\n");
    }

    #[test]
    fn the_marker_variable_activates_the_helper() {
        assert!(!active_for(None));
        assert!(!active_for(Some(std::ffi::OsStr::new(""))));
        assert!(active_for(Some(std::ffi::OsStr::new("1"))));
    }
}
