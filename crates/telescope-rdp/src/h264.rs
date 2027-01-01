//! H.264 through the system's OpenH264, loaded at run time. Nothing that decodes H.264 is built in,
//! and without the library the server is asked to send the picture other ways.

use std::sync::OnceLock;

use ironrdp_egfx::client::GraphicsPipelineHandler;
use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder, Yuv420Frame};
use ironrdp_egfx::pdu::{
    CapabilitiesV10Flags, CapabilitiesV103Flags, CapabilitiesV104Flags, CapabilitiesV107Flags,
    CapabilitySet, avc_to_annex_b_into, is_avc_format,
};
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::formats::YUVSource as _;
use openh264_sys2::API as _;

/// The names distributions install it under: OpenH264 2.6, then 2.4.
const NAMES: [&str; 2] = ["libopenh264.so.8", "libopenh264.so.7"];
/// The 2.x releases whose decoder interface matches the bindings built against.
const KNOWN: [u32; 3] = [4, 6, 7];

/// The library in use, looked for once.
static LIBRARY: OnceLock<Option<&'static str>> = OnceLock::new();

/// Loads the library `name`, refusing a release whose interface is not known.
fn load(name: &str) -> Option<(OpenH264API, String)> {
    // SAFETY: the name is one of OpenH264's own, and only the version is asked for before the
    // release is known to match the bindings.
    let api = unsafe { OpenH264API::from_blob_path_unchecked(name) }.ok()?;
    let found = unsafe { api.WelsGetCodecVersion() };
    let version = format!("{}.{}.{}", found.uMajor, found.uMinor, found.uRevision);
    if found.uMajor != 2 || !KNOWN.contains(&found.uMinor) {
        tracing::info!(%version, "this OpenH264 release is not known; not used");
        return None;
    }
    Some((api, version))
}

fn open(api: OpenH264API) -> Option<Decoder> {
    Decoder::with_api_config(api, DecoderConfig::default()).ok()
}

fn library() -> Option<&'static str> {
    *LIBRARY.get_or_init(|| {
        let found = NAMES.into_iter().find_map(|name| {
            let (api, version) = load(name)?;
            // A stand-in library has the functions and decodes nothing.
            open(api)?;
            Some((name, version))
        });
        match &found {
            Some((_, version)) => tracing::info!(%version, "H.264 by the system's OpenH264"),
            None => tracing::info!("no H.264 decoder here; the picture comes without H.264"),
        }
        found.map(|(name, _)| name)
    })
}

/// A decoder for one stream, or `None` when the system has none.
pub fn decoder() -> Option<Box<dyn H264Decoder>> {
    let name = library()?;
    let decoder = open(load(name)?.0)?;
    Some(Box::new(System {
        name,
        decoder,
        annex_b: Vec::new(),
    }))
}

/// Whether [`decoder`] has a library to work with.
pub fn available() -> bool {
    library().is_some()
}

/// The graphics versions to offer the server. Without a decoder each says that H.264 is off,
/// which keeps the newer versions on offer.
pub fn capabilities(decodes: bool) -> Vec<CapabilitySet> {
    struct Defaults;
    impl GraphicsPipelineHandler for Defaults {}

    let mut sets = Defaults.capabilities();
    if !decodes {
        for set in &mut sets {
            match set {
                CapabilitySet::V10_7 { flags } => *flags |= CapabilitiesV107Flags::AVC_DISABLED,
                CapabilitySet::V10_6 { flags }
                | CapabilitySet::V10_5 { flags }
                | CapabilitySet::V10_4 { flags } => *flags |= CapabilitiesV104Flags::AVC_DISABLED,
                CapabilitySet::V10_3 { flags } => *flags |= CapabilitiesV103Flags::AVC_DISABLED,
                CapabilitySet::V10_2 { flags } | CapabilitySet::V10 { flags } => {
                    *flags |= CapabilitiesV10Flags::AVC_DISABLED;
                }
                _ => {}
            }
        }
        // These two cannot say that H.264 is off.
        sets.retain(|set| !matches!(set, CapabilitySet::V10_1 | CapabilitySet::V8_1 { .. }));
    }
    sets
}

struct System {
    name: &'static str,
    decoder: Decoder,
    annex_b: Vec<u8>,
}

impl H264Decoder for System {
    fn decode(&mut self, data: &[u8]) -> DecoderResult<DecodedFrame> {
        Ok(self.decode_yuv420(data)?.to_rgba())
    }

    fn decode_yuv420(&mut self, data: &[u8]) -> DecoderResult<Yuv420Frame> {
        let mut picture = Yuv420Frame::default();
        self.decode_yuv420_into(data, &mut picture)?;
        Ok(picture)
    }

    fn decode_yuv420_into(&mut self, data: &[u8], out: &mut Yuv420Frame) -> DecoderResult<()> {
        // OpenH264 reads Annex B only.
        let data = if is_avc_format(data) {
            avc_to_annex_b_into(data, &mut self.annex_b);
            &self.annex_b
        } else {
            data
        };
        let yuv = self
            .decoder
            .decode(data)
            .map_err(|e| DecoderError::new("OpenH264 decode failed", e))?
            .ok_or_else(|| DecoderError::msg("OpenH264 returned no picture"))?;
        let (width, height) = yuv.dimensions();
        let (y_stride, u_stride, v_stride) = yuv.strides();
        let (Ok(width), Ok(height)) = (u16::try_from(width), u16::try_from(height)) else {
            return Err(DecoderError::msg("picture dimensions exceed 65535"));
        };
        if u_stride != v_stride {
            return Err(DecoderError::msg("chroma planes have different strides"));
        }
        out.refill(width, height, yuv.y(), y_stride, yuv.u(), yuv.v(), u_stride)
    }

    fn supports_yuv420(&self) -> bool {
        true
    }

    fn reset(&mut self) {
        match load(self.name).and_then(|(api, _)| open(api)) {
            Some(decoder) => self.decoder = decoder,
            None => tracing::warn!("the H.264 decoder could not start over"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// H.264 offered without a decoder gives a picture that never appears.
    #[test]
    fn without_a_decoder_no_offered_version_allows_h264() {
        let small = CapabilitiesV104Flags::SMALL_CACHE | CapabilitiesV104Flags::AVC_DISABLED;
        let old = CapabilitiesV10Flags::SMALL_CACHE | CapabilitiesV10Flags::AVC_DISABLED;
        let expected = vec![
            CapabilitySet::V10_7 {
                flags: CapabilitiesV107Flags::SMALL_CACHE | CapabilitiesV107Flags::AVC_DISABLED,
            },
            CapabilitySet::V10_6 { flags: small },
            CapabilitySet::V10_5 { flags: small },
            CapabilitySet::V10_4 { flags: small },
            CapabilitySet::V10_3 {
                flags: CapabilitiesV103Flags::AVC_DISABLED,
            },
            CapabilitySet::V10_2 { flags: old },
            CapabilitySet::V10 { flags: old },
            CapabilitySet::V8 {
                flags: ironrdp_egfx::pdu::CapabilitiesV8Flags::SMALL_CACHE,
            },
        ];
        assert_eq!(capabilities(false), expected);
    }
}
