//! From the card's memory into a file: VA-API makes the picture's colours a
//! video's and packs them, both on the card; FFmpeg's libraries do the rest.

use crate::audio::{CHANNELS, RATE};
use crate::wl::{Memory, Screen};
use anyhow::{Context, Result, bail, ensure};
use ffmpeg_sys_next::*;
use std::ffi::{CStr, CString};
use std::os::fd::BorrowedFd;
use std::ptr::{null, null_mut};
use wayland_client::protocol::wl_buffer::WlBuffer;

/// The video's own clock, ticks a second.
const TICKS: i64 = 90_000;
/// Buffers in turn: the encoder may still be at the last ones.
const BUFFERS: usize = 5;
/// So often a picture is whole, to jump to.
const WHOLE: i64 = 2 * TICKS;

fn ok(r: i32, what: &str) -> Result<i32> {
    if r >= 0 {
        return Ok(r);
    }
    let mut b = [0; 128];
    unsafe { av_strerror(r, b.as_mut_ptr(), b.len()) };
    bail!("{what}: {}", unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy())
}

/// Frees itself.
struct Own<T>(*mut T, unsafe extern "C" fn(*mut *mut T));
impl<T> Drop for Own<T> {
    fn drop(&mut self) {
        unsafe { (self.1)(&mut self.0) }
    }
}
fn frame() -> Result<Own<AVFrame>> {
    let f = unsafe { av_frame_alloc() };
    ensure!(!f.is_null(), "no memory");
    Ok(Own(f, av_frame_free))
}

/// One the compositor draws into.
struct Slot {
    vaapi: Own<AVFrame>,
    /// Keeps the file descriptors.
    _drm: Own<AVFrame>,
    wl: WlBuffer,
}

/// The part that hangs on the picture's size.
struct Source {
    slots: Vec<Slot>,
    size: (u32, u32),
    turn: u32,
    _graph: Own<AVFilterGraph>,
    from: *mut AVFilterContext,
    to: *mut AVFilterContext,
}
impl Drop for Source {
    fn drop(&mut self) {
        for s in &self.slots {
            s.wl.destroy();
        }
    }
}

pub struct Wish {
    pub path: String,
    pub fps: u32,
    /// h264, hevc, av1.
    pub codec: String,
    /// 1 (small file) to 4 (the best picture).
    pub quality: u32,
    pub sound: bool,
}

pub struct Video {
    device: Own<AVBufferRef>,
    source: Source,
    enc: Own<AVCodecContext>,
    voice: Option<Own<AVCodecContext>>,
    out: *mut AVFormatContext,
    pkt: Own<AVPacket>,
    /// The last picture as it went to the encoder, for when nothing moves.
    last: Own<AVFrame>,
    last_at: i64,
    whole_at: i64,
    size: (i32, i32),
    pub frames: u64,
    done: bool,
}

/// Bits a second. A picture's part grows slower than its size.
pub fn rate(w: i64, h: i64, fps: i64, codec: &str, quality: u32) -> i64 {
    let px = (w * h) as f64 / (1920.0 * 1080.0);
    let base = 12e6 * px.powf(0.8) * (fps as f64 / 60.0).powf(0.7);
    let q = [0.5, 1.0, 2.0, 4.0][(quality.clamp(1, 4) - 1) as usize];
    let c = match codec {
        "av1" => 0.6,
        "hevc" => 0.7,
        _ => 1.0,
    };
    (base * q * c) as i64
}

unsafe fn option(to: *mut std::ffi::c_void, k: &CStr, v: &str) -> Result<()> {
    let v = CString::new(v)?;
    ok(unsafe { av_opt_set(to, k.as_ptr(), v.as_ptr(), 0) }, &format!("{k:?}")).map(|_| ())
}

impl Source {
    fn new(device: *mut AVBufferRef, screen: &Screen, fps: u32, out: Option<(i32, i32)>) -> Result<Source> {
        let size = screen.size();
        let (w, h) = (size.0 as i32, size.1 as i32);
        unsafe {
            let fr = Own(av_hwframe_ctx_alloc(device), av_buffer_unref);
            ensure!(!fr.0.is_null(), "no memory");
            let c = (*fr.0).data as *mut AVHWFramesContext;
            (*c).format = AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*c).sw_format = AVPixelFormat::AV_PIX_FMT_BGR0;
            ((*c).width, (*c).height, (*c).initial_pool_size) = (w, h, BUFFERS as i32);
            ok(av_hwframe_ctx_init(fr.0), "memory of the card")?;
            let mut slots = Vec::new();
            for _ in 0..BUFFERS {
                let v = frame()?;
                ok(av_hwframe_get_buffer(fr.0, v.0, 0), "a buffer of the card")?;
                (*v.0).color_range = AVColorRange::AVCOL_RANGE_JPEG;
                (*v.0).colorspace = AVColorSpace::AVCOL_SPC_RGB;
                (*v.0).color_primaries = AVColorPrimaries::AVCOL_PRI_BT709;
                (*v.0).color_trc = AVColorTransferCharacteristic::AVCOL_TRC_BT709;
                let d = frame()?;
                (*d.0).format = AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
                ok(av_hwframe_map(d.0, v.0, (AV_HWFRAME_MAP_READ as i32) | (AV_HWFRAME_MAP_WRITE as i32)), "the buffer for the compositor")?;
                let desc = &*((*d.0).data[0] as *const AVDRMFrameDescriptor);
                ensure!(desc.nb_layers == 1, "a buffer in {} layers", desc.nb_layers);
                let l = &desc.layers[0];
                let planes = l.planes[..l.nb_planes as usize]
                    .iter()
                    .map(|p| (BorrowedFd::borrow_raw(desc.objects[p.object_index as usize].fd), p.offset as u32, p.pitch as u32))
                    .collect();
                let wl = screen.buffer(&Memory { size, fourcc: l.format, modifier: desc.objects[0].format_modifier, planes })?;
                slots.push(Slot { vaapi: v, _drm: d, wl });
            }
            let turn = screen.transform();
            let (graph, from, to) = Self::graph(device, fr.0, (w, h), fps, turn, out)?;
            Ok(Source { slots, size, turn, _graph: graph, from, to })
        }
    }

    unsafe fn graph(device: *mut AVBufferRef, frames: *mut AVBufferRef, (w, h): (i32, i32), fps: u32, turn: u32, out: Option<(i32, i32)>) -> Result<(Own<AVFilterGraph>, *mut AVFilterContext, *mut AVFilterContext)> {
        unsafe {
            let g = Own(avfilter_graph_alloc(), avfilter_graph_free);
            ensure!(!g.0.is_null(), "no memory");
            let from = avfilter_graph_alloc_filter(g.0, avfilter_get_by_name(c"buffer".as_ptr()), c"in".as_ptr());
            ensure!(!from.is_null(), "no memory");
            let p = av_buffersrc_parameters_alloc();
            (*p).format = AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
            ((*p).width, (*p).height) = (w, h);
            (*p).time_base = AVRational { num: 1, den: TICKS as i32 };
            (*p).frame_rate = AVRational { num: fps as i32, den: 1 };
            (*p).hw_frames_ctx = frames;
            (*p).color_space = AVColorSpace::AVCOL_SPC_RGB;
            (*p).color_range = AVColorRange::AVCOL_RANGE_JPEG;
            let r = av_buffersrc_parameters_set(from, p);
            av_free(p.cast());
            ok(r, "the filter's input")?;
            ok(avfilter_init_str(from, null()), "the filter's input")?;
            let mut to = null_mut();
            ok(avfilter_graph_create_filter(&mut to, avfilter_get_by_name(c"buffersink".as_ptr()), c"out".as_ptr(), null(), null_mut(), g.0), "the filter's output")?;

            // Turned back as wl_output has it: 1 to 3 a quarter each, 4 to 7
            // the same mirrored.
            let turned = match turn {
                1 => "transpose_vaapi=dir=clock,",
                2 => "transpose_vaapi=dir=reversal,",
                3 => "transpose_vaapi=dir=cclock,",
                _ => "",
            };
            let colours = "format=nv12:out_color_matrix=bt709:out_color_primaries=bt709:out_color_transfer=bt709:out_range=tv";
            let text = match out {
                // Even sizes only.
                None => {
                    let (w, h) = if turn % 2 == 1 { (h, w) } else { (w, h) };
                    format!("{turned}scale_vaapi=w={}:h={}:{colours}", w & !1, h & !1)
                }
                // Another size than it began with: into the same frame.
                Some((w, h)) => format!(
                    "{turned}scale_vaapi=w={w}:h={h}:force_original_aspect_ratio=decrease:force_divisible_by=2:{colours},pad_vaapi=w={w}:h={h}:x=(ow-iw)/2:y=(oh-ih)/2"
                ),
            };
            let text = CString::new(text)?;
            let (mut i, mut o) = (avfilter_inout_alloc(), avfilter_inout_alloc());
            ((*o).name, (*o).filter_ctx, (*o).pad_idx, (*o).next) = (av_strdup(c"in".as_ptr()), from, 0, null_mut());
            ((*i).name, (*i).filter_ctx, (*i).pad_idx, (*i).next) = (av_strdup(c"out".as_ptr()), to, 0, null_mut());
            let r = avfilter_graph_parse_ptr(g.0, text.as_ptr(), &mut i, &mut o, null_mut());
            avfilter_inout_free(&mut i);
            avfilter_inout_free(&mut o);
            ok(r, "the filter")?;
            for n in 0..(*g.0).nb_filters as usize {
                let f = *(*g.0).filters.add(n);
                if (*f).hw_device_ctx.is_null() {
                    (*f).hw_device_ctx = av_buffer_ref(device);
                }
            }
            ok(avfilter_graph_config(g.0, null_mut()), "the filter")?;
            Ok((g, from, to))
        }
    }
}

impl Video {
    pub fn new(screen: &Screen, wish: &Wish) -> Result<Video> {
        unsafe {
            av_log_set_level(AV_LOG_ERROR);
            let node = screen.node()?;
            let mut device = null_mut();
            let n = CString::new(node.as_str())?;
            ok(av_hwdevice_ctx_create(&mut device, AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, n.as_ptr(), null_mut(), 0), &format!("VA-API on {node}"))?;
            let device = Own(device, av_buffer_unref);
            let source = Source::new(device.0, screen, wish.fps, None)?;
            let to = source.to;
            let size = (av_buffersink_get_w(to), av_buffersink_get_h(to));

            let name = CString::new(format!("{}_vaapi", wish.codec))?;
            let codec = avcodec_find_encoder_by_name(name.as_ptr());
            ensure!(!codec.is_null(), "FFmpeg has no {name:?}");
            let enc = Own(avcodec_alloc_context3(codec), avcodec_free_context);
            let e = enc.0;
            ((*e).width, (*e).height) = size;
            (*e).time_base = AVRational { num: 1, den: TICKS as i32 };
            (*e).framerate = AVRational { num: wish.fps as i32, den: 1 };
            (*e).pix_fmt = AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*e).gop_size = wish.fps as i32 * 4;
            (*e).max_b_frames = 0;
            (*e).color_range = AVColorRange::AVCOL_RANGE_MPEG;
            (*e).colorspace = AVColorSpace::AVCOL_SPC_BT709;
            (*e).color_primaries = AVColorPrimaries::AVCOL_PRI_BT709;
            (*e).color_trc = AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            (*e).hw_frames_ctx = av_buffer_ref(av_buffersink_get_hw_frames_ctx(to));
            let bits = rate(size.0 as i64, size.1 as i64, wish.fps as i64, &wish.codec, wish.quality);
            (*e).bit_rate = bits;
            (*e).rc_max_rate = bits * 3 / 2;
            (*e).rc_buffer_size = (bits * 2).min(i32::MAX as i64) as i32;
            (*e).flags |= AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            ok(avcodec_open2(e, codec, null_mut()), &format!("{} on this card", wish.codec))?;

            let voice = if wish.sound { Some(voice()?) } else { None };

            let path = CString::new(wish.path.as_str())?;
            let mut out = null_mut();
            ok(avformat_alloc_output_context2(&mut out, null(), c"mp4".as_ptr(), path.as_ptr()), "mp4")?;
            for c in std::iter::once(e).chain(voice.as_ref().map(|v| v.0)) {
                let s = avformat_new_stream(out, null());
                ensure!(!s.is_null(), "no memory");
                (*s).time_base = (*c).time_base;
                ok(avcodec_parameters_from_context((*s).codecpar, c), "the track")?;
            }
            (**(*out).streams).avg_frame_rate = (*e).framerate;
            if wish.codec == "hevc" {
                // As players of Apple's want it.
                (*(**(*out).streams).codecpar).codec_tag = u32::from_le_bytes(*b"hvc1");
            }
            ok(avio_open(&mut (*out).pb, path.as_ptr(), AVIO_FLAG_WRITE), &wish.path)?;
            // Whole at any moment, were it to be cut off; a usual file at the end.
            option((*out).priv_data, c"movflags", "+hybrid_fragmented")?;
            option((*out).priv_data, c"frag_duration", "1000000")?;
            (*out).flags |= AVFMT_FLAG_FLUSH_PACKETS as i32;
            ok(avformat_write_header(out, null_mut()), "the file")?;
            Ok(Video { device, source, enc, voice, out, pkt: Own(av_packet_alloc(), av_packet_free), last: frame()?, last_at: i64::MIN, whole_at: 0, size, frames: 0, done: false })
        }
    }

    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The picture has another size, or is turned.
    pub fn fits(&self, screen: &Screen) -> bool {
        self.source.size == screen.size() && self.source.turn == screen.transform()
    }

    pub fn refit(&mut self, screen: &Screen, fps: u32) -> Result<()> {
        self.source = Source::new(self.device.0, screen, fps, Some(self.size))?;
        Ok(())
    }

    /// What the next picture is to be drawn into.
    pub fn slot(&self, n: usize) -> (usize, &WlBuffer, (u32, u32)) {
        let n = n % self.source.slots.len();
        (n, &self.source.slots[n].wl, self.source.size)
    }

    /// This one is drawn: `at` µs into the recording.
    pub fn picture(&mut self, n: usize, at: i64) -> Result<()> {
        unsafe {
            let f = self.source.slots[n].vaapi.0;
            (*f).pts = at * TICKS / 1_000_000;
            // (Kept: the buffer is ours to use again.)
            ok(av_buffersrc_add_frame_flags(self.source.from, f, AV_BUFFERSRC_FLAG_KEEP_REF as i32), "the filter")?;
            av_frame_unref(self.last.0);
            ok(av_buffersink_get_frame(self.source.to, self.last.0), "the filter")?;
        }
        self.encode(at)
    }

    /// Nothing has moved: the same once more.
    pub fn same(&mut self, at: i64) -> Result<()> {
        if self.last_at == i64::MIN { Ok(()) } else { self.encode(at) }
    }

    fn encode(&mut self, at: i64) -> Result<()> {
        let at = at * TICKS / 1_000_000;
        if at <= self.last_at {
            return Ok(());
        }
        self.last_at = at;
        self.frames += 1;
        unsafe {
            (*self.last.0).pts = at;
            // By time, not by number: few pictures come while nothing moves.
            let whole = at >= self.whole_at + WHOLE;
            if whole {
                self.whole_at = at;
            }
            (*self.last.0).pict_type = if whole { AVPictureType::AV_PICTURE_TYPE_I } else { AVPictureType::AV_PICTURE_TYPE_NONE };
            ok(avcodec_send_frame(self.enc.0, self.last.0), "the encoder")?;
        }
        self.write(self.enc.0, 0)
    }

    pub fn sound_block(&self) -> usize {
        self.voice.as_ref().map_or(1024, |v| unsafe { (*v.0).frame_size }.max(1) as usize)
    }

    /// One block; `at`: the number of its first sample.
    pub fn sound(&mut self, at: i64, data: &[f32]) -> Result<()> {
        let Some(v) = self.voice.as_ref().map(|v| v.0) else { return Ok(()) };
        unsafe {
            let f = frame()?;
            let n = data.len() / CHANNELS;
            (*f.0).nb_samples = n as i32;
            (*f.0).format = AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32;
            (*f.0).sample_rate = RATE as i32;
            av_channel_layout_default(&mut (*f.0).ch_layout, CHANNELS as i32);
            ok(av_frame_get_buffer(f.0, 0), "sound")?;
            for c in 0..CHANNELS {
                let to = std::slice::from_raw_parts_mut((*f.0).data[c] as *mut f32, n);
                for (t, v) in to.iter_mut().zip(data.iter().skip(c).step_by(CHANNELS)) {
                    *t = *v;
                }
            }
            (*f.0).pts = at;
            ok(avcodec_send_frame(v, f.0), "sound")?;
        }
        self.write(v, 1)
    }

    fn write(&mut self, from: *mut AVCodecContext, stream: i32) -> Result<()> {
        unsafe {
            loop {
                let r = avcodec_receive_packet(from, self.pkt.0);
                if r == AVERROR(EAGAIN) || r == AVERROR_EOF {
                    return Ok(());
                }
                ok(r, "the encoder")?;
                (*self.pkt.0).stream_index = stream;
                av_packet_rescale_ts(self.pkt.0, (*from).time_base, (**(*self.out).streams.add(stream as usize)).time_base);
                ok(av_interleaved_write_frame(self.out, self.pkt.0), "writing the file")?;
            }
        }
    }

    /// The end of the file. (What is missing without it, players do without.)
    pub fn finish(mut self) -> Result<()> {
        unsafe {
            let all = [Some(self.enc.0), self.voice.as_ref().map(|v| v.0)];
            for (n, c) in all.into_iter().flatten().enumerate() {
                ok(avcodec_send_frame(c, null()), "the encoder's end")?;
                self.write(c, n as i32)?;
            }
            self.done = true;
            ok(av_write_trailer(self.out), "the file's end")?;
        }
        Ok(())
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        unsafe {
            if !self.done {
                av_write_trailer(self.out);
            }
            avio_closep(&mut (*self.out).pb);
            avformat_free_context(self.out);
        }
    }
}

fn voice() -> Result<Own<AVCodecContext>> {
    unsafe {
        let codec = avcodec_find_encoder(AVCodecID::AV_CODEC_ID_AAC);
        ensure!(!codec.is_null(), "FFmpeg has no AAC");
        let v = Own(avcodec_alloc_context3(codec), avcodec_free_context);
        (*v.0).sample_fmt = AVSampleFormat::AV_SAMPLE_FMT_FLTP;
        (*v.0).sample_rate = RATE as i32;
        av_channel_layout_default(&mut (*v.0).ch_layout, CHANNELS as i32);
        (*v.0).bit_rate = 192_000;
        (*v.0).time_base = AVRational { num: 1, den: RATE as i32 };
        (*v.0).flags |= AV_CODEC_FLAG_GLOBAL_HEADER as i32;
        ok(avcodec_open2(v.0, codec, null_mut()), "AAC").context("sound")?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::rate;

    #[test]
    fn a_bigger_picture_takes_more_but_not_as_much_more() {
        let full = rate(1920, 1080, 60, "h264", 2);
        assert_eq!(full, 12_000_000);
        let four = rate(3840, 2160, 60, "h264", 2);
        assert!(four > full * 2 && four < full * 4);
        assert!(rate(1920, 1080, 30, "h264", 2) > full / 2);
        assert!(rate(1920, 1080, 60, "av1", 2) < full);
        assert!(rate(1920, 1080, 60, "h264", 9) == full * 4);
    }
}
