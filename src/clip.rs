//! Putting what was copied there on the clipboard here, as text or a PNG picture.

use std::borrow::Cow;

use cosmic::iced::Task;
use cosmic::iced::clipboard::mime::AsMimeTypes;
use telescope_session::Copied;

const TEXT: &str = "text/plain;charset=utf-8";
const PNG: &str = "image/png";

struct Clip(Copied);

impl AsMimeTypes for Clip {
    fn available(&self) -> Cow<'static, [String]> {
        match &self.0 {
            Copied::Text(_) => vec![TEXT.to_string(), "UTF8_STRING".into(), "text/plain".into()],
            Copied::Picture(_) => vec![PNG.to_string()],
        }
        .into()
    }

    fn as_bytes(&self, _mime: &str) -> Option<Cow<'static, [u8]>> {
        Some(
            match &self.0 {
                Copied::Text(t) => t.clone().into_bytes(),
                Copied::Picture(p) => p.clone(),
            }
            .into(),
        )
    }
}

pub fn write<M: Send + 'static>(copied: Copied) -> Task<M> {
    cosmic::iced::clipboard::write_data(Clip(copied))
}
