use core::ffi::CStr;
use core::fmt::{self, Write};
use rustix::fd::BorrowedFd;
use rustix::io::{retry_on_intr, write};
use rustix::stdio;

struct Stream<'a>(BorrowedFd<'a>);

impl Write for Stream<'_> {
  fn write_str(&mut self, text: &str) -> fmt::Result {
    let mut bytes = text.as_bytes();
    while !bytes.is_empty() {
      let n = retry_on_intr(|| write(self.0, bytes)).map_err(|_| fmt::Error)?;
      if n == 0 {
        return Err(fmt::Error);
      }
      bytes = &bytes[n..];
    }
    Ok(())
  }
}

pub fn write_stderr(args: fmt::Arguments<'_>) {
  let _ = Stream(unsafe { stdio::stderr() }).write_fmt(args);
}

pub fn write_stdout(text: &str) {
  let _ = Stream(unsafe { stdio::stdout() }).write_str(text);
}

/// Format into caller-owned storage, leaving room for the trailing NUL.
pub fn c_string<'a>(buf: &'a mut [u8], args: fmt::Arguments<'_>) -> Option<&'a CStr> {
  struct Cursor<'a>(&'a mut [u8]);
  impl Write for Cursor<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
      let dst = self.0.split_off_mut(..text.len()).ok_or(fmt::Error)?;
      dst.copy_from_slice(text.as_bytes());
      Ok(())
    }
  }
  let mut cursor = Cursor(buf);
  cursor.write_fmt(args).ok()?;
  *cursor.0.first_mut()? = 0;
  CStr::from_bytes_until_nul(buf).ok()
}
