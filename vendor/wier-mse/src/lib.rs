//! The WierBrowser MSE path accepts independent, single-track DASH streams.
mod pipeline;
mod stream;
#[cfg(test)]
mod tests;
mod timeline;
pub use pipeline::Picture;
pub use stream::{Operation, Stream};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Avc,
    Aac,
    Vp9,
    Opus,
}

impl Codec {
    fn parse(mime: &str) -> Option<Self> {
        let (container, param) = mime.trim().split_once(';')?;
        let (name, value) = param.trim().split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("codecs") {
            return None;
        }
        let value = value.trim();
        let codec = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        match (container.trim().to_ascii_lowercase().as_str(), codec) {
            ("audio/mp4", "mp4a.40.2") => Some(Self::Aac),
            ("audio/webm", "opus") => Some(Self::Opus),
            ("video/webm", "vp9" | "vp9.0") => Some(Self::Vp9),
            ("video/webm", v) if v.starts_with("vp09.00.") => {
                let p: Vec<_> = v.split('.').collect();
                let format = p.len() == 4
                    || (p.len() == 9
                        && matches!(p[4], "00" | "01")
                        && p[5..8].iter().all(|v| {
                            v.len() == 2
                                && v.bytes().all(|c| c.is_ascii_digit())
                                && v.parse::<u8>().is_ok_and(|v| v <= 22)
                        })
                        && matches!(p[8], "00" | "01"));
                (format
                    && p[3] == "08"
                    && matches!(
                        p[2],
                        "10" | "11"
                            | "20"
                            | "21"
                            | "30"
                            | "31"
                            | "40"
                            | "41"
                            | "50"
                            | "51"
                            | "52"
                            | "60"
                            | "61"
                            | "62"
                    ))
                .then_some(Self::Vp9)
            }
            ("video/mp4", v) if v.starts_with("avc1.") && v.len() == 11 => {
                let info = &v[5..];
                if !info.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return None;
                }
                let profile = u8::from_str_radix(&info[..2], 16).ok()?;
                let level = u8::from_str_radix(&info[4..], 16).ok()?;
                (matches!(profile, 66 | 77 | 88 | 100)
                    && matches!(level, 10..=13|20..=22|30..=32|40..=42|50..=52|60..=62))
                .then_some(Self::Avc)
            }
            _ => None,
        }
    }
    fn demux(self) -> &'static str {
        match self {
            Self::Avc | Self::Aac => "qtdemux",
            _ => "matroskademux",
        }
    }
    fn decoder(self) -> &'static str {
        match self {
            Self::Avc => "avdec_h264",
            Self::Aac => "avdec_aac",
            Self::Vp9 => "vp9dec",
            Self::Opus => "opusdec",
        }
    }
    fn video(self) -> bool {
        matches!(self, Self::Avc | Self::Vp9)
    }
}

pub fn supported(mime: &str) -> bool {
    use gst::prelude::*;
    let Some(c) = Codec::parse(mime) else {
        return false;
    };
    if gst::init().is_err() {
        return false;
    }
    let output: &[&str] = if c.video() {
        &["videoconvert"]
    } else {
        &["audioconvert", "audioresample", "volume", "autoaudiosink"]
    };
    ["appsrc", "appsink", c.demux(), c.decoder()]
        .into_iter()
        .chain(output.iter().copied())
        .all(|name| gst::ElementFactory::find(name).is_some_and(|f| f.load().is_ok()))
}
