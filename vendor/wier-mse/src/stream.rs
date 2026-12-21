use crate::{
    Codec,
    pipeline::{Decoder, Parser, Picture, Result},
    timeline::{Frame, Timeline},
};

pub enum Operation {
    Append {
        bytes: Vec<u8>,
        offset: f64,
        sequence: bool,
        window: (f64, f64),
    },
    Remove(f64, f64),
}

pub struct Stream {
    codec: Codec,
    parser: Option<Parser>,
    decoder: Option<Decoder>,
    frames: Timeline<gst::Sample>,
    initialized: bool,
    pending: usize,
    need_key: bool,
    ranges: Vec<(f64, f64)>,
    header: Vec<u8>,
}

impl Stream {
    pub fn new(mime: &str) -> Result<Self> {
        let codec = Codec::parse(mime).ok_or("unsupported MIME")?;
        gst::init().map_err(|e| e.to_string())?;
        Ok(Self {
            codec,
            parser: Some(Parser::new(codec)?),
            decoder: None,
            frames: Timeline(vec![]),
            initialized: false,
            pending: 0,
            need_key: true,
            ranges: vec![],
            header: vec![],
        })
    }

    pub fn video(&self) -> bool {
        self.codec.video()
    }
    pub fn initialized(&self) -> bool {
        self.initialized
    }
    pub fn accepts(&self, mime: &str) -> bool {
        Codec::parse(mime) == Some(self.codec)
    }
    pub fn fits(&self, len: usize) -> bool {
        let quota = if self.video() { 128 << 20 } else { 32 << 20 };
        len.saturating_add(self.pending)
            .saturating_add(self.frames.0.iter().map(|f| f.bytes).sum::<usize>())
            <= quota
    }
    pub fn ranges(&self) -> Vec<(f64, f64)> {
        self.ranges.clone()
    }
    pub fn latest_start(&self) -> f64 {
        self.frames.0.iter().map(|f| f.pts).fold(0., f64::max)
    }
    pub fn reset_parser(&mut self) {
        self.parser = None;
        self.header.clear();
        self.pending = 0;
        self.need_key = true;
    }
    pub fn seek(&mut self) {
        self.decoder = None;
    }
    pub fn clear(&mut self) {
        self.reset_parser();
        self.seek();
        self.frames.0.clear();
        self.ranges.clear();
        self.initialized = false;
    }

    pub fn update(&mut self, op: Operation) -> Result<Option<f64>> {
        let Operation::Append {
            bytes,
            offset,
            sequence,
            window,
        } = op
        else {
            if let Operation::Remove(start, end) = op {
                self.frames.remove(start, end);
                self.ranges = self.frames.ranges();
                self.seek();
            }
            return Ok(None);
        };
        if !self.fits(bytes.len()) {
            return Err("buffer quota exceeded".into());
        }
        // Reject invalid initialization data even if the demuxer would keep
        // waiting for a (potentially enormous) box advertised by the first bytes.
        let mp4 = self.codec.demux() == "qtdemux";
        let size = if mp4 { 8 } else { 4 };
        if self.header.len() < size {
            self.header
                .extend(bytes.iter().take(size - self.header.len()).copied());
            if self.header.len() == size
                && if mp4 {
                    &self.header[4..] != b"ftyp"
                } else {
                    self.header != [0x1a, 0x45, 0xdf, 0xa3]
                }
            {
                self.reset_parser();
                return Err("invalid initialization segment".into());
            }
        }
        if self.parser.is_none() {
            self.parser = Some(Parser::new(self.codec)?);
        }
        let parser = self.parser.as_mut().ok_or("missing parser")?;
        self.pending += bytes.len();
        let samples = parser.push(bytes)?;
        self.initialized |= parser.initialized();
        let mut batch = Vec::with_capacity(samples.len());
        let mut delta = None;
        let mut next = offset;
        for sample in samples {
            let caps = sample
                .caps()
                .and_then(|c| c.structure(0))
                .ok_or("no track caps")?;
            let expected = match self.codec {
                Codec::Avc => "video/x-h264",
                Codec::Aac => "audio/mpeg",
                Codec::Vp9 => "video/x-vp9",
                Codec::Opus => "audio/x-opus",
            };
            if caps.name() != expected {
                return Err(format!("unsupported track {}", caps.name()));
            }
            let buf = sample.buffer().ok_or("no sample data")?;
            let Some(time) = buf.pts() else { continue };
            let time = time.seconds_f64();
            let d = if sequence {
                *delta.get_or_insert(offset - time)
            } else {
                offset
            };
            let pts = time + d;
            let dts = buf.dts().map_or(time, |v| v.seconds_f64()) + d;
            let duration = buf
                .duration()
                .map(|v| v.seconds_f64())
                .filter(|v| *v > 0.)
                .or_else(|| {
                    let fps = caps.get::<gst::Fraction>("framerate").ok()?;
                    (fps.numer() > 0).then(|| fps.denom() as f64 / fps.numer() as f64)
                })
                .or_else(|| match self.codec {
                    Codec::Opus => Some(0.020),
                    Codec::Aac => Some(1024. / caps.get::<i32>("rate").ok()? as f64),
                    _ => None,
                })
                .ok_or("missing frame duration")?;
            let end = pts + duration;
            if !end.is_finite() || end <= pts || pts < window.0 || end > window.1 {
                self.need_key = true;
                continue;
            }
            let key = !self.codec.video() || !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
            if self.need_key && !key {
                continue;
            }
            self.need_key = false;
            next = next.max(end);
            batch.push(Frame {
                pts,
                dts,
                end,
                key,
                bytes: buf.size(),
                data: sample,
            });
        }
        if !batch.is_empty() {
            if self.decoder.as_ref().is_some_and(|d| d.eos)
                || self.frames.0.last().is_some_and(|s| s.dts >= batch[0].dts)
            {
                self.seek();
            }
            self.frames.extend(batch);
            self.pending = 0;
            self.ranges = self.frames.ranges();
        }
        Ok(sequence.then_some(next))
    }

    #[cfg(test)]
    pub fn decoded_pcm(&self) -> bool {
        self.decoder
            .as_ref()
            .is_some_and(|d| d.pcm.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn position(&self) -> Option<f64> {
        self.decoder.as_ref()?.position()
    }
    pub fn poll(
        &mut self,
        position: f64,
        playing: bool,
        volume: f64,
        rate: f64,
        ended: bool,
    ) -> Result<Option<Picture>> {
        if self.frames.0.is_empty() {
            return Ok(None);
        }
        let playing = playing && rate > 0.;
        let rate = if rate > 0. { rate } else { 1. };
        if self.decoder.as_ref().is_some_and(|d| d.rate != rate) {
            self.seek();
        }
        if self.decoder.is_none() {
            let index = self
                .frames
                .0
                .iter()
                .rposition(|s| s.key && s.pts <= position + 0.001)
                .unwrap_or(0);
            self.decoder = Some(Decoder::new(self.codec, index, position, rate)?);
        }
        let d = self.decoder.as_mut().ok_or("decoder not initialized")?;
        while let Some(s) = self.frames.0.get(d.index) {
            if s.dts > position + rate.max(1.) {
                break;
            }
            d.push(s)?;
        }
        if ended && !d.eos && d.index == self.frames.0.len() {
            d.finish()?;
        }
        d.play(playing, volume)?;
        d.picture()
    }
}
