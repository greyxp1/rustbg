use wllib::error::WireError;
use wllib::wire::MessageError;

use crate::io::write_stderr;

pub fn write_wire_diagnostic(err: WireError) {
  let reason = match err {
    WireError::Sys(e) => {
      return write_stderr(format_args!(
        "[rustbg] syscall failed: {} ({})\n",
        e.call, e.errno
      ));
    }
    WireError::Protocol(p) => {
      return write_stderr(format_args!(
        "[rustbg] wayland protocol error: object {}, code {}, message: {}\n",
        p.object_id,
        p.code,
        p.message()
      ));
    }
    WireError::Parse(e) => {
      let reason = match e {
        MessageError::BadSize => "bad message size",
        MessageError::Truncated => "truncated message",
        MessageError::BadString => "malformed string argument",
        MessageError::TrailingData => "unconsumed trailing message bytes",
        MessageError::Overflow => "message writer buffer overflow",
      };
      return write_stderr(format_args!(
        "[rustbg] wayland message parse error: {reason}\n"
      ));
    }
    WireError::InvalidPath => "WAYLAND_DISPLAY or XDG_RUNTIME_DIR not set or socket path invalid",
    WireError::BufferTooSmall => "receive buffer too small for wayland framing",
    WireError::ConnectionClosed => "connection closed by compositor",
    WireError::MessageTooLarge => "message exceeds receive buffer capacity",
    WireError::TooManyFds => "too many file descriptors passed",
    WireError::FdOverflow => "file descriptor queue overflow",
    WireError::IdsExhausted => "client object IDs exhausted",
  };
  write_stderr(format_args!("[rustbg] {reason}\n"));
}

pub enum AppError {
  Wire(WireError),
  Image(&'static str),
}

impl AppError {
  pub fn report(self) {
    match self {
      Self::Wire(err) => write_wire_diagnostic(err),
      Self::Image(reason) => write_stderr(format_args!("[rustbg] {reason}\n")),
    }
  }
}

impl From<WireError> for AppError {
  fn from(err: WireError) -> Self {
    Self::Wire(err)
  }
}
