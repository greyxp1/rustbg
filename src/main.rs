#![no_std]
#![no_main]

mod cli;
mod env;
mod error;
mod image;
mod io;
mod process;
mod wayland;

use core::arch::global_asm;
use core::ffi::{CStr, c_char};
use wllib::dispatch::dispatch_once;
use wllib::error::WireError;
use wllib::registry::crawl;

global_asm!(
  ".global _start",
  "_start:",
  "xor ebp, ebp",
  "pop rdi",
  "mov rsi, rsp",
  "and rsp, -16",
  "call {entry}",
  "mov edi, eax",
  "mov eax, 231",
  "syscall",
  entry = sym entry,
);

// Linux supplies argc, argv, a null pointer, then the immutable environment vector.
unsafe extern "C" fn entry(argc: usize, argv: *const *const c_char) -> i32 {
  let args = unsafe { core::slice::from_raw_parts(argv, argc) };
  unsafe { env::set_envp(argv.add(argc + 1)) };
  let args = args
    .iter()
    .skip(1)
    .map(|&arg| unsafe { CStr::from_ptr(arg) });
  let config = match cli::parse(args) {
    Ok(config) => config,
    Err(status) => return status,
  };
  if let Err(err) = run(config) {
    error::write_wire_diagnostic(err);
    return 1;
  }
  0
}

fn run(config: cli::Config) -> Result<(), WireError> {
  let mut conn = env::connect_wayland()?;
  let mut state = wayland::State::init(config);
  crawl(&mut conn, &mut state)?;
  state.create_surfaces(&mut conn.split().1)?;
  loop {
    match dispatch_once(&mut conn, &mut state) {
      Err(WireError::ConnectionClosed) => return Ok(()),
      result => result?,
    }
  }
}
