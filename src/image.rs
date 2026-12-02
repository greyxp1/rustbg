use core::ffi::c_char;
use core::ptr;
use rustix::fd::OwnedFd;
use rustix::fs::{MemfdFlags, memfd_create};

use rustix::fs::{Mode, OFlags, open};
use rustix::io::{Errno, retry_on_intr};
use rustix::pipe::{PipeFlags, SpliceFlags, pipe_with, splice};
use rustix::process::{Pid, WaitOptions, waitpid};
use rustix::stdio;
use wllib::error::SysResultExt;

use crate::cli::Config;
use crate::error::AppError;
use crate::io::c_string;
use crate::process::{Fork, exec_ffmpeg, exit, fork, reset_sigpipe};

fn exec_into_fd<const N: usize>(
  argv: [*const c_char; N],
  fd: &OwnedFd,
  size: usize,
) -> Result<(), AppError> {
  let (read_fd, write_fd) = pipe_with(PipeFlags::CLOEXEC).syserr("pipe")?;

  let fork_res = fork().syserr("fork")?;
  match fork_res {
    Fork::Child => {
      drop(read_fd);

      if stdio::dup2_stdout(&write_fd).is_err() || reset_sigpipe().is_err() {
        exit(1);
      }

      drop(write_fd);

      if let Ok(devnull) = open(c"/dev/null", OFlags::WRONLY, Mode::empty()) {
        let _ = stdio::dup2_stderr(&devnull);
        drop(devnull);
      }

      unsafe { exec_ffmpeg(argv.as_ptr()) };
    }
    Fork::Parent(pid) => {
      drop(write_fd);

      let mut offset = 0usize;
      let result = loop {
        if offset == size {
          break Ok(());
        }
        match splice(
          &read_fd,
          None,
          fd,
          None,
          size - offset,
          SpliceFlags::empty(),
        ) {
          Ok(0) => break Ok(()),
          Ok(count) => offset += count,
          Err(Errno::INTR) => continue,
          Err(error) => break Err(error),
        }
      };

      // Always close the pipe and reap the child, including after a transfer error.
      drop(read_fd);
      let status = retry_on_intr(|| waitpid(Pid::from_raw(pid as i32), WaitOptions::empty()))
        .syserr("waitpid")?
        .and_then(|(_, status)| status.exit_status());
      result.syserr("splice")?;

      if offset != size || status != Some(0) {
        return Err(AppError::Image("FFmpeg failed to decode image"));
      }
    }
  }
  Ok(())
}

pub fn get_image_fd(w: u32, h: u32, size: usize, config: &Config) -> Result<OwnedFd, AppError> {
  let blur = core::fmt::from_fn(|f| {
    if config.blur == 0 {
      Ok(())
    } else {
      write!(f, ",gblur=sigma={}", config.blur)
    }
  });
  // Crop outward before scaling, then remove the excess from the integer source crop.
  let mut buf = [0; 256];
  let filter = c_string(
    &mut buf,
    format_args!(
      "crop='min(iw,ceil(ih*{w}/{h}))':'min(ih,ceil(iw*{h}/{w}))':exact=1,\
     scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}{blur}"
    ),
  )
  .ok_or(AppError::Image("image filter exceeds capacity"))?;
  let argv: [*const c_char; 15] = [
    c"ffmpeg".as_ptr(),
    c"-filter_threads".as_ptr(),
    c"1".as_ptr(),
    c"-i".as_ptr(),
    config.image_path.as_ptr(),
    c"-vf".as_ptr(),
    filter.as_ptr(),
    c"-frames:v".as_ptr(),
    c"1".as_ptr(),
    c"-f".as_ptr(),
    c"rawvideo".as_ptr(),
    c"-pix_fmt".as_ptr(),
    c"bgra".as_ptr(),
    c"-".as_ptr(),
    ptr::null(),
  ];
  let fd = memfd_create(
    c"rustbg-wayland-shm",
    MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL,
  )
  .syserr("memfd_create")?;

  exec_into_fd(argv, &fd, size)?;

  Ok(fd)
}
