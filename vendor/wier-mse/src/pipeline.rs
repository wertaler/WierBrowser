use super::Codec;
use crate::timeline::Frame;
use gst::{ClockTime, State, prelude::*};
use gst_app::{AppSink, AppSrc};

pub type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

struct Pipeline(gst::Pipeline);
impl Pipeline {
    fn check(&self) -> Result<()> {
        let bus = self.0.bus().ok_or("missing bus")?;
        while let Some(msg) = bus.pop() {
            if let gst::MessageView::Error(e) = msg.view() {
                return Err(format!("{} {:?}", e.error(), e.debug()));
            }
        }
        Ok(())
    }
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.0.set_state(State::Null);
    }
}

/// A synchronous push-mode demuxer. The chain call returns after all complete
/// access units from this append have reached the non-blocking compressed sink.
pub(crate) struct Parser {
    pipe: Pipeline,
    input: gst::Pad,
    output: AppSink,
    offset: u64,
}

impl Parser {
    pub fn new(codec: Codec) -> Result<Self> {
        let pipe = Pipeline(gst::Pipeline::new());
        let demux = gst::ElementFactory::make(codec.demux())
            .build()
            .map_err(err)?;
        let output = AppSink::builder()
            .sync(false)
            .async_(false)
            .wait_on_eos(false)
            .build();
        pipe.0
            .add_many([&demux, output.upcast_ref()])
            .map_err(err)?;
        let sink = output.static_pad("sink").ok_or("missing demux output")?;
        demux.connect_pad_added(move |_, pad| {
            if !sink.is_linked() {
                let _ = pad.link(&sink);
            }
        });
        let input = demux.static_pad("sink").ok_or("missing input")?;
        pipe.0.set_state(State::Playing).map_err(err)?;
        let media = if codec.demux() == "qtdemux" {
            "video/quicktime"
        } else {
            "video/webm"
        };
        let caps = gst::Caps::builder(media).build();
        let seg = gst::FormattedSegment::<gst::format::Bytes>::new();
        if !input.send_event(gst::event::StreamStart::new("wier-mse"))
            || !input.send_event(gst::event::Caps::new(&caps))
            || !input.send_event(gst::event::Segment::new(&seg))
        {
            return Err("demuxer refused stream".into());
        }
        Ok(Self {
            pipe,
            input,
            output,
            offset: 0,
        })
    }
    pub fn push(&mut self, bytes: Vec<u8>) -> Result<Vec<gst::Sample>> {
        let mut samples = vec![];
        if bytes.is_empty() {
            return Ok(samples);
        }
        let mut buf = gst::Buffer::from_mut_slice(bytes);
        let size = buf.size() as u64;
        buf.make_mut().set_offset(self.offset);
        self.offset += size;
        buf.make_mut().set_offset_end(self.offset);
        self.input.chain(buf).map_err(err)?;
        self.pipe.check()?;
        while let Some(s) = self.output.try_pull_sample(ClockTime::ZERO) {
            samples.push(s);
        }
        Ok(samples)
    }
    pub fn initialized(&self) -> bool {
        self.output
            .static_pad("sink")
            .is_some_and(|p| p.current_caps().is_some())
    }
}

pub struct Picture {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}
pub(crate) struct Decoder {
    pipe: Pipeline,
    input: AppSrc,
    output: Option<AppSink>,
    volume: Option<gst::Element>,
    pub index: usize,
    pub origin: f64,
    pub rate: f64,
    pub eos: bool,
    playing: bool,
    #[cfg(test)]
    pub pcm: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn clock(seconds: f64) -> ClockTime {
    ClockTime::from_nseconds((seconds.max(0.) * 1e9).min(1.8e19) as u64)
}

impl Decoder {
    pub fn new(codec: Codec, index: usize, origin: f64, rate: f64) -> Result<Self> {
        let sink = if codec.video() {
            "videoconvert ! video/x-raw,format=BGRA ! appsink name=frames sync=true max-buffers=2 drop=true wait-on-eos=false"
        } else {
            "audioconvert ! audioresample ! volume name=gain ! autoaudiosink"
        };
        let graph = format!(
            "appsrc name=stream format=time ! {} ! {sink}",
            codec.decoder()
        );
        let pipe = Pipeline(
            gst::parse::launch(&graph)
                .map_err(err)?
                .downcast::<gst::Pipeline>()
                .map_err(|_| "not a pipeline")?,
        );
        let input = pipe
            .0
            .by_name("stream")
            .and_then(|e| e.downcast::<AppSrc>().ok())
            .ok_or("missing appsrc")?;
        let output = pipe
            .0
            .by_name("frames")
            .and_then(|e| e.downcast::<AppSink>().ok());
        let volume = pipe.0.by_name("gain");
        #[cfg(test)]
        let pcm = {
            // Check actual non-silent PCM upstream of the muted audio output.
            use std::sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            };
            let decoded = Arc::new(AtomicBool::new(false));
            if let Some(gain) = &volume {
                let flag = decoded.clone();
                gain.static_pad("sink").unwrap().add_probe(
                    gst::PadProbeType::BUFFER,
                    move |pad, info| {
                        if pad
                            .current_caps()
                            .and_then(|c| c.structure(0).map(|s| s.name() == "audio/x-raw"))
                            == Some(true)
                            && let Some(buf) = info.buffer()
                            && let Ok(map) = buf.map_readable()
                            && map.as_slice().iter().any(|&v| v != 0)
                        {
                            flag.store(true, Ordering::Relaxed);
                        }
                        gst::PadProbeReturn::Ok
                    },
                );
            }
            decoded
        };
        pipe.0.set_state(State::Paused).map_err(err)?;
        Ok(Self {
            pipe,
            input,
            output,
            volume,
            index,
            origin,
            rate,
            eos: false,
            playing: false,
            #[cfg(test)]
            pcm,
        })
    }
    pub fn play(&mut self, play: bool, volume: f64) -> Result<()> {
        if let Some(gain) = &self.volume {
            gain.set_property("volume", volume);
        }
        if play != self.playing {
            self.pipe
                .0
                .set_state(if play { State::Playing } else { State::Paused })
                .map_err(err)?;
            self.playing = play;
        }
        self.pipe.check()
    }
    pub fn push(&mut self, frame: &Frame<gst::Sample>) -> Result<()> {
        let sample = &frame.data;
        let mut buf = sample
            .buffer()
            .ok_or("missing compressed buffer")?
            .to_owned();
        let data = buf.make_mut();
        data.set_pts(clock((frame.pts - self.origin) / self.rate));
        data.set_dts(clock((frame.dts - self.origin) / self.rate));
        data.set_duration(clock((frame.end - frame.pts) / self.rate));
        if frame.pts + 0.001 < self.origin {
            data.set_flags(gst::BufferFlags::DECODE_ONLY);
        }
        self.input.set_caps(sample.caps_owned().as_ref());
        self.input.push_buffer(buf).map_err(err)?;
        self.index += 1;
        Ok(())
    }
    pub fn finish(&mut self) -> Result<()> {
        self.input.end_of_stream().map_err(err)?;
        self.eos = true;
        Ok(())
    }
    pub fn position(&self) -> Option<f64> {
        self.pipe
            .0
            .query_position::<ClockTime>()
            .map(|p| self.origin + p.seconds_f64() * self.rate)
    }
    pub fn picture(&self) -> Result<Option<Picture>> {
        let Some(out) = &self.output else {
            return Ok(None);
        };
        let sample = if self.playing {
            out.try_pull_sample(ClockTime::ZERO)
        } else {
            out.try_pull_preroll(ClockTime::ZERO)
        };
        let Some(sample) = sample else {
            return Ok(None);
        };
        let caps = sample
            .caps()
            .and_then(|c| c.structure(0))
            .ok_or("missing raw caps")?;
        let width = caps.get::<i32>("width").map_err(err)?;
        let height = caps.get::<i32>("height").map_err(err)?;
        if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
            return Err("bad frame dimensions".into());
        }
        let data = sample
            .buffer()
            .ok_or("missing picture")?
            .map_readable()
            .map_err(err)?;
        if data.len() != (width * height * 4) as usize {
            return Err("unsupported BGRA stride".into());
        }
        Ok(Some(Picture {
            width,
            height,
            pixels: data.as_slice().to_vec(),
        }))
    }
}
