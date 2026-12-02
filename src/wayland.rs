use crate::cli::Config;
use crate::io::write_stderr;
use rustix::fd::AsFd;
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::protocols::wl_registry::{self, REGISTRY_ID};
use wllib::protocols::{
  wl_compositor, wl_output, wl_shm, wl_shm_pool, wl_surface, zwlr_layer_shell_v1,
  zwlr_layer_surface_v1,
};
use wllib::registry::{GlobalHandler, bind, clamp_version};
use wllib::transport::Ctx;
use wllib::wire::{Message, Writer};

use crate::image;

const MAX_OUTPUTS: usize = 8;
const WL_BUFFER_DESTROY: u16 = 0;

fn request(cx: &Ctx<'_>, id: u32, opcode: u16, words: &[u32]) -> Result<(), WireError> {
  let mut msg = Writer::<32>::new(id, opcode);
  for &word in words {
    msg.u32(word);
  }
  cx.send(msg.finish()?, &[])
}

#[derive(Default)]
struct Global {
  compositor_id: u32,
  shm_id: u32,
  layer_shell_id: u32,
}

#[derive(Default)]
struct Output {
  name: u32,
  output_id: u32,
  output_version: u32,
  wl_surface_id: u32,
  layer_surface_id: u32,
  buffer_id: u32,
  size: (u32, u32),
}

pub struct State {
  global: Global,
  outputs: [Output; MAX_OUTPUTS],
  config: Config,
}
impl State {
  #[must_use]
  pub fn init(config: Config) -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| Output::default()),
      config,
    }
  }

  // Runs after the registry crawl and after every later global, so hotplugged outputs get a
  // surface once the compositor and layer shell are known.
  pub fn create_surfaces(&mut self, cx: &mut Ctx<'_>) -> Result<(), WireError> {
    if self.global.compositor_id == 0 || self.global.layer_shell_id == 0 {
      return Ok(());
    }
    for out in &mut self.outputs {
      if out.output_id == 0 || out.wl_surface_id != 0 {
        continue;
      }
      let surf_id = cx.alloc()?;
      let layer_surf_id = cx.alloc()?;
      request(
        cx,
        self.global.compositor_id,
        wl_compositor::request::CREATE_SURFACE,
        &[surf_id],
      )?;

      let mut ls_msg = Writer::<256>::new(
        self.global.layer_shell_id,
        zwlr_layer_shell_v1::request::GET_LAYER_SURFACE,
      );
      ls_msg
        .u32(layer_surf_id)
        .u32(surf_id)
        .u32(out.output_id)
        .u32(zwlr_layer_shell_v1::layer::BACKGROUND)
        .str(self.config.namespace);
      cx.send(ls_msg.finish()?, &[])?;

      request(
        cx,
        layer_surf_id,
        zwlr_layer_surface_v1::request::SET_ANCHOR,
        &[zwlr_layer_surface_v1::anchor::ALL],
      )?;
      request(
        cx,
        layer_surf_id,
        zwlr_layer_surface_v1::request::SET_EXCLUSIVE_ZONE,
        &[(-1i32) as u32],
      )?;
      request(cx, surf_id, wl_surface::request::COMMIT, &[])?;
      out.wl_surface_id = surf_id;
      out.layer_surface_id = layer_surf_id;
    }
    Ok(())
  }

  // A closed surface keeps its output bound so the next global can recreate it if the output is
  // still around.
  fn destroy_surface(cx: &Ctx<'_>, out: &mut Output) -> Result<(), WireError> {
    for (id, opcode) in [
      (
        out.layer_surface_id,
        zwlr_layer_surface_v1::request::DESTROY,
      ),
      (out.wl_surface_id, wl_surface::request::DESTROY),
      (out.buffer_id, WL_BUFFER_DESTROY),
    ] {
      if id != 0 {
        request(cx, id, opcode, &[])?;
      }
    }
    out.layer_surface_id = 0;
    out.wl_surface_id = 0;
    out.buffer_id = 0;
    out.size = (0, 0);
    Ok(())
  }

  fn remove_output(cx: &Ctx<'_>, out: &mut Output) -> Result<(), WireError> {
    Self::destroy_surface(cx, out)?;
    if out.output_version >= 3 {
      request(cx, out.output_id, wl_output::request::RELEASE, &[])?;
    }
    *out = Output::default();
    Ok(())
  }

  // zwlr_layer_surface_v1::configure(serial, width, height): the compositor telling us the
  // size to render at. we ack it, render the wallpaper at that size, and attach/commit it.
  fn handle_layer_surface(
    cx: &mut Ctx<'_>,
    out: &mut Output,
    config: &Config,
    shm_id: u32,
    msg: Message<'_>,
  ) -> Result<(), WireError> {
    let mut r = msg.args();
    let serial = r.u32()?;
    let width = r.u32()?;
    let height = r.u32()?;
    r.finish()?;

    request(
      cx,
      out.layer_surface_id,
      zwlr_layer_surface_v1::request::ACK_CONFIGURE,
      &[serial],
    )?;

    if width == 0 || height == 0 || out.size == (width, height) {
      return Ok(());
    }

    let Some(size) = width
      .checked_mul(4)
      .and_then(|stride| stride.checked_mul(height))
      .filter(|&size| size <= i32::MAX as u32)
    else {
      write_stderr(format_args!(
        "[rustbg] output size {width}x{height} exceeds buffer size limit\n"
      ));
      return Ok(());
    };
    let stride = width * 4;
    let fd = match image::get_image_fd(width, height, size as usize, config) {
      Ok(fd) => fd,
      Err(e) => {
        e.report();
        return Ok(());
      }
    };

    let pool_id = cx.alloc()?;
    let buffer_id = cx.alloc()?;
    let mut w_pool = Writer::<24>::new(shm_id, wl_shm::request::CREATE_POOL);
    w_pool.u32(pool_id);
    w_pool.i32(size as i32);
    cx.send(w_pool.finish()?, &[fd.as_fd()])?;

    request(
      cx,
      pool_id,
      wl_shm_pool::request::CREATE_BUFFER,
      &[
        buffer_id,
        0,
        width,
        height,
        stride,
        wl_shm::format::ARGB8888,
      ],
    )?;
    request(cx, pool_id, wl_shm_pool::request::DESTROY, &[])?;
    let surface = out.wl_surface_id;
    request(cx, surface, wl_surface::request::ATTACH, &[buffer_id, 0, 0])?;
    request(
      cx,
      surface,
      wl_surface::request::DAMAGE_BUFFER,
      &[0, 0, width, height],
    )?;
    request(cx, surface, wl_surface::request::COMMIT, &[])?;

    // Replace the surface content before releasing the previous buffer object.
    if out.buffer_id != 0 {
      request(cx, out.buffer_id, WL_BUFFER_DESTROY, &[])?;
    }
    out.buffer_id = buffer_id;
    out.size = (width, height);

    Ok(())
  }
}

impl GlobalHandler for State {
  fn on_global(
    &mut self,
    cx: &mut Ctx<'_>,
    name: u32,
    interface: &str,
    version: u32,
  ) -> Result<(), WireError> {
    let (wanted, slot) = match interface {
      "wl_compositor" => (7, &mut self.global.compositor_id),
      "wl_shm" => (2, &mut self.global.shm_id),
      "zwlr_layer_shell_v1" => (5, &mut self.global.layer_shell_id),
      "wl_output" => {
        let Some(out) = self.outputs.iter_mut().find(|out| out.output_id == 0) else {
          write_stderr(format_args!("Maximum outputs limit reached\n"));
          return Ok(());
        };
        let id = cx.alloc()?;
        let version = clamp_version(4, version);
        bind(cx, name, interface, version, id)?;
        *out = Output {
          name,
          output_id: id,
          output_version: version,
          ..Output::default()
        };
        return Ok(());
      }
      _ => return Ok(()),
    };
    let id = cx.alloc()?;
    bind(cx, name, interface, clamp_version(wanted, version), id)?;
    *slot = id;
    Ok(())
  }
}

impl EventHandler for State {
  fn handle_event(&mut self, cx: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    let header = msg.header;
    if header.object_id == REGISTRY_ID {
      let mut r = msg.args();
      let name = r.u32()?;
      if header.opcode == wl_registry::event::GLOBAL {
        let interface = r.str()?;
        let version = r.u32()?;
        r.finish()?;
        self.on_global(cx, name, interface, version)?;
        return self.create_surfaces(cx);
      }
      r.finish()?;
      if header.opcode == wl_registry::event::GLOBAL_REMOVE
        && let Some(out) = self
          .outputs
          .iter_mut()
          .find(|out| out.output_id != 0 && out.name == name)
      {
        Self::remove_output(cx, out)?;
      }
      return Ok(());
    }
    let Some(out) = self
      .outputs
      .iter_mut()
      .find(|out| out.layer_surface_id != 0 && out.layer_surface_id == header.object_id)
    else {
      return Ok(());
    };
    match header.opcode {
      zwlr_layer_surface_v1::event::CONFIGURE => {
        Self::handle_layer_surface(cx, out, &self.config, self.global.shm_id, msg)
      }
      zwlr_layer_surface_v1::event::CLOSED => Self::destroy_surface(cx, out),
      _ => Ok(()),
    }
  }
}
