//! Frames that stay on the graphics card.
//!
//! The desktop can share the screen as a DMA-BUF: the frame it already has
//! on the GPU, handed over by reference. Taking frames that way, instead of
//! asking for a copy in ordinary memory, spares the compositor the read-back
//! it would otherwise do inside its own render loop for every frame, which
//! is what makes games feel less smooth while capturing.
//!
//! Each shared frame is imported into VAAPI and converted there (to NV12, at
//! the recording size, with the file's colour matrix and range) into a
//! surface of our own, so the desktop can have its buffer back straight away.
//! The VAAPI encoder then encodes that surface directly: no pixel ever goes
//! through the CPU.
//!
//! One VAAPI device is shared by the converter and the encoder (a surface
//! belongs to the device that made it). It is opened from the DRM render
//! node and kept for the life of the process.

use super::ffmpeg;
use ffmpeg::sys as ff;
use std::ffi::CString;
use std::ptr;
use std::sync::Mutex;

/// `DRM_FORMAT_MOD_LINEAR`: plain rows, readable by every GPU and the CPU.
pub const MOD_LINEAR: u64 = 0;

/// DRM fourccs of the 8-bit layouts the desktop may share.
pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub const XBGR8888: u32 = u32::from_le_bytes(*b"XB24");
pub const ABGR8888: u32 = u32::from_le_bytes(*b"AB24");

/// FFmpeg's pixel format for a DRM fourcc (same bytes in memory).
fn sw_format(fourcc: u32) -> Option<ff::AVPixelFormat> {
    Some(match fourcc {
        XRGB8888 => ff::AVPixelFormat::AV_PIX_FMT_BGR0,
        ARGB8888 => ff::AVPixelFormat::AV_PIX_FMT_BGRA,
        XBGR8888 => ff::AVPixelFormat::AV_PIX_FMT_RGB0,
        ABGR8888 => ff::AVPixelFormat::AV_PIX_FMT_RGBA,
        _ => return None,
    })
}

/// A converted frame: an NV12 VAAPI surface at the recording size.
pub struct GpuFrame(*mut ff::AVFrame);

// The frame is reference-counted by FFmpeg and only read once made.
unsafe impl Send for GpuFrame {}
unsafe impl Sync for GpuFrame {}

impl GpuFrame {
    pub fn as_ptr(&self) -> *const ff::AVFrame {
        self.0
    }

    pub fn size(&self) -> (u32, u32) {
        unsafe { ((*self.0).width as u32, (*self.0).height as u32) }
    }
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}

impl std::fmt::Debug for GpuFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (w, h) = self.size();
        write!(f, "GpuFrame({w}×{h})")
    }
}

struct Devices {
    drm: *mut ff::AVBufferRef,
    vaapi: *mut ff::AVBufferRef,
}

unsafe impl Send for Devices {}

static DEVICES: Mutex<Option<Devices>> = Mutex::new(None);

fn err(what: &str, code: i32) -> String {
    format!("{what}: {}", ffmpeg::Error::from(code))
}

/// Open (once) the DRM render node and the VAAPI device on it.
fn devices() -> Result<(*mut ff::AVBufferRef, *mut ff::AVBufferRef), String> {
    super::init();
    let mut g = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = g.as_ref() {
        return Ok((d.drm, d.vaapi));
    }
    let path = CString::new(super::video_enc::vaapi_device()).map_err(|_| "bad device path".to_string())?;
    unsafe {
        let mut drm: *mut ff::AVBufferRef = ptr::null_mut();
        let mut vaapi: *mut ff::AVBufferRef = ptr::null_mut();
        let r = ff::av_hwdevice_ctx_create(&mut drm, ff::AVHWDeviceType::AV_HWDEVICE_TYPE_DRM, path.as_ptr(), ptr::null_mut(), 0);
        if r >= 0 {
            // VAAPI on the same node, so DRM frames map straight into it.
            let r = ff::av_hwdevice_ctx_create_derived(&mut vaapi, ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, drm, 0);
            if r < 0 {
                tracing::info!("{}", err("VAAPI from the DRM device", r));
                vaapi = ptr::null_mut();
            }
        } else {
            tracing::info!("{}", err("DRM device", r));
            drm = ptr::null_mut();
        }
        if vaapi.is_null() {
            let r = ff::av_hwdevice_ctx_create(&mut vaapi, ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, path.as_ptr(), ptr::null_mut(), 0);
            if r < 0 {
                if !drm.is_null() {
                    ff::av_buffer_unref(&mut drm);
                }
                return Err(err(&format!("cannot open VAAPI device {}", super::video_enc::vaapi_device()), r));
            }
        }
        *g = Some(Devices { drm, vaapi });
        Ok((drm, vaapi))
    }
}

/// A new reference to the shared VAAPI device (the caller unrefs it).
pub fn vaapi_device_ref() -> Result<*mut ff::AVBufferRef, String> {
    let (_, va) = devices()?;
    let r = unsafe { ff::av_buffer_ref(va) };
    if r.is_null() { Err("out of memory".into()) } else { Ok(r) }
}

/// Whether frames shared on the GPU can be taken at all here.
pub fn available() -> bool {
    devices().is_ok_and(|(drm, _)| !drm.is_null())
}

/// Turns shared screen buffers into encoder-ready surfaces.
pub struct DmabufConverter {
    key: (u32, u32, u32, u32, u32, bool),
    drm_frames: *mut ff::AVBufferRef,
    va_frames: *mut ff::AVBufferRef,
    graph: *mut ff::AVFilterGraph,
    src: *mut ff::AVFilterContext,
    sink: *mut ff::AVFilterContext,
}

unsafe impl Send for DmabufConverter {}

impl Drop for DmabufConverter {
    fn drop(&mut self) {
        unsafe {
            ff::avfilter_graph_free(&mut self.graph);
            ff::av_buffer_unref(&mut self.va_frames);
            ff::av_buffer_unref(&mut self.drm_frames);
        }
    }
}

unsafe extern "C" fn free_descriptor(_opaque: *mut libc::c_void, data: *mut u8) {
    drop(unsafe { Box::from_raw(data as *mut ff::AVDRMFrameDescriptor) });
}

impl DmabufConverter {
    /// For `w`×`h` buffers of `fourcc`, converted to `out_w`×`out_h` NV12.
    pub fn new(w: u32, h: u32, fourcc: u32, out_w: u32, out_h: u32, full_range: bool) -> Result<Self, String> {
        let sw = sw_format(fourcc).ok_or_else(|| format!("unsupported DRM format {fourcc:#x}"))?;
        let (drm, va) = devices()?;
        if drm.is_null() {
            return Err("no DRM device".into());
        }
        unsafe {
            let mut me = Self { key: (w, h, fourcc, out_w, out_h, full_range), drm_frames: ptr::null_mut(), va_frames: ptr::null_mut(), graph: ptr::null_mut(), src: ptr::null_mut(), sink: ptr::null_mut() };
            let frames_ctx = |dev: *mut ff::AVBufferRef, format: ff::AVPixelFormat| -> Result<*mut ff::AVBufferRef, String> {
                let mut f = ff::av_hwframe_ctx_alloc(dev);
                if f.is_null() {
                    return Err("av_hwframe_ctx_alloc failed".into());
                }
                let fc = (*f).data as *mut ff::AVHWFramesContext;
                (*fc).format = format;
                (*fc).sw_format = sw;
                (*fc).width = w as i32;
                (*fc).height = h as i32;
                (*fc).initial_pool_size = 0;
                let r = ff::av_hwframe_ctx_init(f);
                if r < 0 {
                    ff::av_buffer_unref(&mut f);
                    return Err(err("frames context", r));
                }
                Ok(f)
            };
            me.drm_frames = frames_ctx(drm, ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME)?;
            me.va_frames = frames_ctx(va, ff::AVPixelFormat::AV_PIX_FMT_VAAPI)?;

            // buffer (VAAPI, the screen's size) → scale_vaapi → buffersink.
            me.graph = ff::avfilter_graph_alloc();
            if me.graph.is_null() {
                return Err("avfilter_graph_alloc failed".into());
            }
            let name = |s: &str| CString::new(s).expect("no NUL");
            me.src = ff::avfilter_graph_alloc_filter(me.graph, ff::avfilter_get_by_name(name("buffer").as_ptr()), name("in").as_ptr());
            if me.src.is_null() {
                return Err("no buffer filter".into());
            }
            let par = ff::av_buffersrc_parameters_alloc();
            (*par).format = ff::AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
            (*par).width = w as i32;
            (*par).height = h as i32;
            (*par).time_base = ff::AVRational { num: 1, den: 1_000_000 };
            (*par).hw_frames_ctx = me.va_frames;
            let r = ff::av_buffersrc_parameters_set(me.src, par);
            ff::av_free(par as *mut libc::c_void);
            if r < 0 {
                return Err(err("buffer source", r));
            }
            let r = ff::avfilter_init_dict(me.src, ptr::null_mut());
            if r < 0 {
                return Err(err("buffer source init", r));
            }
            let r = ff::avfilter_graph_create_filter(&mut me.sink, ff::avfilter_get_by_name(name("buffersink").as_ptr()), name("out").as_ptr(), ptr::null(), ptr::null_mut(), me.graph);
            if r < 0 {
                return Err(err("buffer sink", r));
            }
            let mut outputs = ff::avfilter_inout_alloc();
            let mut inputs = ff::avfilter_inout_alloc();
            (*outputs).name = ff::av_strdup(name("in").as_ptr());
            (*outputs).filter_ctx = me.src;
            (*outputs).pad_idx = 0;
            (*outputs).next = ptr::null_mut();
            (*inputs).name = ff::av_strdup(name("out").as_ptr());
            (*inputs).filter_ctx = me.sink;
            (*inputs).pad_idx = 0;
            (*inputs).next = ptr::null_mut();
            let chain = format!("scale_vaapi=w={out_w}:h={out_h}:format=nv12:out_color_matrix=bt709:out_range={}", if full_range { "full" } else { "tv" });
            let r = ff::avfilter_graph_parse_ptr(me.graph, name(&chain).as_ptr(), &mut inputs, &mut outputs, ptr::null_mut());
            ff::avfilter_inout_free(&mut inputs);
            ff::avfilter_inout_free(&mut outputs);
            if r < 0 {
                return Err(err("scale_vaapi", r));
            }
            // Room for the frame waiting in the mailbox and the ones the
            // encoder still holds.
            for i in 0..(*me.graph).nb_filters as usize {
                let f = *(*me.graph).filters.add(i);
                if f != me.src && f != me.sink {
                    (*f).extra_hw_frames = 8;
                }
            }
            let r = ff::avfilter_graph_config(me.graph, ptr::null_mut());
            if r < 0 {
                return Err(err("filter graph", r));
            }
            Ok(me)
        }
    }

    /// Whether this converter is set up for these buffers and this output.
    pub fn fits(&self, w: u32, h: u32, fourcc: u32, out_w: u32, out_h: u32, full_range: bool) -> bool {
        self.key == (w, h, fourcc, out_w, out_h, full_range)
    }

    /// Convert the buffer behind `fd` into a surface of our own. Once this
    /// returns, the GPU has the work queued and the buffer can go back to the
    /// desktop (shared buffers are synchronised implicitly by the kernel).
    #[allow(clippy::too_many_arguments)]
    pub fn convert(&mut self, fd: i32, offset: u32, stride: u32, modifier: u64, pts_us: i64) -> Result<GpuFrame, String> {
        let (w, h, fourcc, ..) = self.key;
        unsafe {
            let size = {
                let end = libc::lseek(fd, 0, libc::SEEK_END);
                if end > 0 { end as usize } else { offset as usize + stride as usize * h as usize }
            };
            let mut desc: Box<ff::AVDRMFrameDescriptor> = Box::new(std::mem::zeroed());
            desc.nb_objects = 1;
            desc.objects[0].fd = fd;
            desc.objects[0].size = size;
            desc.objects[0].format_modifier = modifier;
            desc.nb_layers = 1;
            desc.layers[0].format = fourcc;
            desc.layers[0].nb_planes = 1;
            desc.layers[0].planes[0].object_index = 0;
            desc.layers[0].planes[0].offset = offset as isize;
            desc.layers[0].planes[0].pitch = stride as isize;

            let mut drm = ff::av_frame_alloc();
            let raw = Box::into_raw(desc);
            (*drm).format = ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
            (*drm).width = w as i32;
            (*drm).height = h as i32;
            (*drm).data[0] = raw as *mut u8;
            (*drm).buf[0] = ff::av_buffer_create(raw as *mut u8, std::mem::size_of::<ff::AVDRMFrameDescriptor>(), Some(free_descriptor), ptr::null_mut(), 0);
            if (*drm).buf[0].is_null() {
                drop(Box::from_raw(raw));
                ff::av_frame_free(&mut drm);
                return Err("out of memory".into());
            }
            (*drm).hw_frames_ctx = ff::av_buffer_ref(self.drm_frames);

            let mut va = ff::av_frame_alloc();
            (*va).format = ff::AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
            (*va).hw_frames_ctx = ff::av_buffer_ref(self.va_frames);
            let r = ff::av_hwframe_map(va, drm, ff::AV_HWFRAME_MAP_READ as i32);
            ff::av_frame_free(&mut drm);
            if r < 0 {
                ff::av_frame_free(&mut va);
                return Err(err("importing the shared frame", r));
            }
            (*va).pts = pts_us;
            let r = ff::av_buffersrc_add_frame_flags(self.src, va, 0);
            ff::av_frame_free(&mut va);
            if r < 0 {
                return Err(err("GPU colour conversion", r));
            }
            let mut out = ff::av_frame_alloc();
            let r = ff::av_buffersink_get_frame(self.sink, out);
            if r < 0 {
                ff::av_frame_free(&mut out);
                return Err(err("GPU colour conversion output", r));
            }
            Ok(GpuFrame(out))
        }
    }
}

/// Copy a linear shared buffer into `dst` (rows of `w * 4` bytes), for the
/// rare frame that must be read on the CPU (a screenshot). Slow by GPU
/// standards, so only done on request.
pub fn read_linear(fd: i32, offset: u32, stride: u32, w: u32, h: u32, dst: &mut [u8]) -> bool {
    let row = w as usize * 4;
    let len = offset as usize + stride as usize * h as usize;
    if dst.len() < row * h as usize || (stride as usize) < row {
        return false;
    }
    unsafe {
        let map = libc::mmap(ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
        if map == libc::MAP_FAILED {
            return false;
        }
        // DMA_BUF_IOCTL_SYNC: tell the kernel a CPU read starts and ends.
        #[repr(C)]
        struct Sync {
            flags: u64,
        }
        const SYNC_READ: u64 = 1;
        const SYNC_START: u64 = 0;
        const SYNC_END: u64 = 4;
        const DMA_BUF_IOCTL_SYNC: libc::c_ulong = (1 << 30) | ((std::mem::size_of::<Sync>() as libc::c_ulong) << 16) | ((b'b' as libc::c_ulong) << 8);
        let mut s = Sync { flags: SYNC_START | SYNC_READ };
        libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &mut s);
        let base = (map as *const u8).add(offset as usize);
        for y in 0..h as usize {
            ptr::copy_nonoverlapping(base.add(y * stride as usize), dst.as_mut_ptr().add(y * row), row);
        }
        s.flags = SYNC_END | SYNC_READ;
        libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &mut s);
        libc::munmap(map, len);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A solid BGRx colour made on the GPU and shared as a DMA-BUF, the way
    /// a desktop shares the screen: (frame on our device, its descriptor).
    unsafe fn shared_frame(w: u32, h: u32, bgrx: [u8; 4]) -> Option<(*mut ff::AVFrame, *mut ff::AVFrame)> {
        unsafe {
            let va = vaapi_device_ref().ok()?;
            let mut frames = ff::av_hwframe_ctx_alloc(va);
            let fc = (*frames).data as *mut ff::AVHWFramesContext;
            (*fc).format = ff::AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*fc).sw_format = ff::AVPixelFormat::AV_PIX_FMT_BGR0;
            (*fc).width = w as i32;
            (*fc).height = h as i32;
            (*fc).initial_pool_size = 2;
            if ff::av_hwframe_ctx_init(frames) < 0 {
                return None;
            }
            let mut sw = ff::av_frame_alloc();
            (*sw).format = ff::AVPixelFormat::AV_PIX_FMT_BGR0 as i32;
            (*sw).width = w as i32;
            (*sw).height = h as i32;
            assert!(ff::av_frame_get_buffer(sw, 0) >= 0);
            for y in 0..h as usize {
                let row = (*sw).data[0].add(y * (*sw).linesize[0] as usize);
                for x in 0..w as usize {
                    ptr::copy_nonoverlapping(bgrx.as_ptr(), row.add(x * 4), 4);
                }
            }
            let hw = ff::av_frame_alloc();
            assert!(ff::av_hwframe_get_buffer(frames, hw, 0) >= 0);
            assert!(ff::av_hwframe_transfer_data(hw, sw, 0) >= 0);
            ff::av_frame_free(&mut sw);
            let drm = ff::av_frame_alloc();
            (*drm).format = ff::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
            let r = ff::av_hwframe_map(drm, hw, ff::AV_HWFRAME_MAP_READ as i32);
            ff::av_buffer_unref(&mut frames);
            let mut va = va;
            ff::av_buffer_unref(&mut va);
            if r < 0 {
                return None;
            }
            Some((hw, drm))
        }
    }

    #[test]
    fn a_shared_frame_converts_on_the_gpu_and_encodes() {
        if !available() {
            eprintln!("no VAAPI device here; skipped");
            return;
        }
        let (w, h) = (640u32, 360u32);
        // Mid grey: BT.709 limited range puts it at Y≈126, U=V=128.
        let Some((mut hw, mut drm)) = (unsafe { shared_frame(w, h, [128, 128, 128, 0]) }) else {
            eprintln!("this driver can't export surfaces; skipped");
            return;
        };
        let desc = unsafe { &*((*drm).data[0] as *const ff::AVDRMFrameDescriptor) };
        let (fd, modifier) = (desc.objects[0].fd, desc.objects[0].format_modifier);
        let (offset, pitch, fourcc) = (desc.layers[0].planes[0].offset as u32, desc.layers[0].planes[0].pitch as u32, desc.layers[0].format);
        assert_eq!(fourcc, XRGB8888, "BGRx shares as XR24");

        let mut conv = DmabufConverter::new(w, h, fourcc, 320, 180, false).expect("converter");
        let out = conv.convert(fd, offset, pitch, modifier, 0).expect("convert");
        assert_eq!(out.size(), (320, 180));

        // Read the result back and look at the middle pixel.
        unsafe {
            let mut sw = ff::av_frame_alloc();
            (*sw).format = ff::AVPixelFormat::AV_PIX_FMT_NV12 as i32;
            assert!(ff::av_hwframe_transfer_data(sw, out.as_ptr(), 0) >= 0);
            let y = *(*sw).data[0].add(90 * (*sw).linesize[0] as usize + 160);
            let u = *(*sw).data[1].add(45 * (*sw).linesize[1] as usize + 160);
            assert!((y as i32 - 126).abs() <= 4, "Y {y}");
            assert!((u as i32 - 128).abs() <= 4, "U {u}");
            ff::av_frame_free(&mut sw);
        }

        // And the VAAPI encoder takes the surface as it is.
        let profile = cinder_core::preset::EncoderProfile { width: 320, height: 180, fps: 30, backend: cinder_core::preset::EncoderBackend::Vaapi, ..Default::default() };
        let mut enc = super::super::video_enc::VideoEncoder::open(&profile, cinder_core::preset::EncoderBackend::Vaapi, false).expect("VAAPI encoder");
        let frame = super::super::RawVideoFrame {
            width: w,
            height: h,
            stride: 0,
            data: super::super::frame::FrameBuf::owned(Vec::new()),
            pts_us: 0,
            format: super::super::color::FrameFormat::Bgrx,
            color: super::super::color::SourceColor::Sdr,
            gpu: Some(std::sync::Arc::new(out)),
        };
        let mut packets = 0;
        for i in 0..10 {
            packets += enc.encode_at(&frame, i * 33_333, i == 0).expect("encode").len();
        }
        packets += enc.flush().expect("flush").len();
        assert!(packets >= 10, "{packets} packets");
        unsafe {
            ff::av_frame_free(&mut drm);
            ff::av_frame_free(&mut hw);
        }
    }
}
