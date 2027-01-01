//! Text and pictures copied on either side. What is copied here is sent when it is pasted there; what is
//! copied there is fetched at once.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::CliprdrClient;
use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_core::impl_as_any;
use ironrdp_session::{ActiveStage, SessionResult};
use telescope_session::Copied;

use crate::link::lock;

/// The largest thing taken from the other computer.
const MOST: usize = 64 * 1024 * 1024;

/// What the channel asked for and the session thread has not done yet.
#[derive(Default)]
struct Todo {
    /// The channel wants the first list, which opens it.
    asked: bool,
    wanted: Option<ClipboardFormatId>,
    fetch: Option<ClipboardFormatId>,
    /// The formats asked for and not answered yet. Answers come in the order of the questions.
    owed: VecDeque<ClipboardFormatId>,
    arrived: Option<Copied>,
}

#[derive(Clone, Default)]
pub struct Clipboard {
    todo: Arc<Mutex<Todo>>,
    /// What was last copied here.
    ours: Option<Arc<Copied>>,
    /// The other computer has not heard of it yet.
    new: bool,
}

impl Clipboard {
    pub fn backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(Backend(Arc::clone(&self.todo)))
    }

    /// Something was copied here.
    pub fn copied(&mut self, copied: Copied) {
        self.ours = Some(Arc::new(copied));
        self.new = true;
    }

    /// The clipboard here holds nothing to share: the offer there is emptied.
    pub fn uncopied(&mut self) {
        self.new = self.ours.take().is_some() || self.new;
    }

    fn formats(&self) -> Vec<ClipboardFormat> {
        let format = |id| vec![ClipboardFormat::new(id)];
        match self.ours.as_deref() {
            Some(Copied::Text(_)) => format(ClipboardFormatId::CF_UNICODETEXT),
            Some(Copied::Picture(_)) => format(ClipboardFormatId::CF_DIBV5),
            None => Vec::new(),
        }
    }

    fn data(&self, format: ClipboardFormatId) -> OwnedFormatDataResponse {
        match self.ours.as_deref() {
            Some(Copied::Text(text)) if format == ClipboardFormatId::CF_UNICODETEXT => {
                // The clipboard there ends its lines with CR and LF.
                let text = local_lines(text).replace('\n', "\r\n");
                OwnedFormatDataResponse::new_unicode_string(&text)
            }
            Some(Copied::Picture(png)) if format == ClipboardFormatId::CF_DIBV5 => {
                ironrdp_cliprdr_format::bitmap::png_to_cf_dibv5(png).map_or_else(
                    |_| OwnedFormatDataResponse::new_error(),
                    OwnedFormatDataResponse::new_data,
                )
            }
            _ => OwnedFormatDataResponse::new_error(),
        }
    }

    /// Does what the channel is waiting for. Returns frames to send, and what was copied there.
    pub fn work(
        &mut self,
        stage: &mut ActiveStage,
    ) -> SessionResult<(Vec<Vec<u8>>, Option<Copied>)> {
        let mut frames = Vec::new();
        let (asked, wanted, fetch, arrived) = {
            let mut todo = lock(&self.todo);
            (
                std::mem::take(&mut todo.asked),
                todo.wanted.take(),
                todo.fetch.take(),
                todo.arrived.take(),
            )
        };
        if let Some(channel) = stage.get_svc_processor_mut::<CliprdrClient>() {
            let mut messages = Vec::new();
            // What was copied before the channel was ready waits for that.
            if asked || (self.new && channel.is_ready()) {
                self.new &= !channel.is_ready();
                messages.push(channel.initiate_copy(&self.formats()));
            }
            if let Some(format) = wanted {
                messages.push(channel.submit_format_data(self.data(format)));
            }
            if let Some(format) = fetch {
                let asked = channel.initiate_paste(format);
                if asked.is_ok() {
                    lock(&self.todo).owed.push_back(format);
                }
                messages.push(asked);
            }
            for message in messages {
                match message {
                    Ok(message) => frames.push(stage.process_svc_processor_messages(message)?),
                    Err(error) => tracing::warn!(%error, "clipboard"),
                }
            }
        }
        Ok((frames, arrived))
    }
}

struct Backend(Arc<Mutex<Todo>>);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backend")
    }
}

impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn max_message_size(&self) -> Option<usize> {
        Some(MOST)
    }

    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {
        lock(&self.0).asked = true;
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let has = |id| formats.iter().any(|f| f.id == id);
        let mut todo = lock(&self.0);
        todo.fetch = [
            ClipboardFormatId::CF_UNICODETEXT,
            ClipboardFormatId::CF_DIBV5,
            ClipboardFormatId::CF_DIB,
        ]
        .into_iter()
        .find(|id| has(*id));
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        lock(&self.0).wanted = Some(request.format);
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let mut todo = lock(&self.0);
        let Some(format) = todo.owed.pop_front() else {
            return;
        };
        if response.is_error() {
            return;
        }
        let data = response.data();
        todo.arrived = match format {
            ClipboardFormatId::CF_UNICODETEXT => {
                let text = response.to_unicode_string().ok();
                text.map(|t| Copied::Text(local_lines(&t)))
            }
            ClipboardFormatId::CF_DIBV5 => ironrdp_cliprdr_format::bitmap::dibv5_to_png(data)
                .ok()
                .map(Copied::Picture),
            _ => ironrdp_cliprdr_format::bitmap::dib_to_png(data)
                .ok()
                .map(Copied::Picture),
        };
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

/// Lines as they end here.
fn local_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_taken_back_is_not_given_out() {
        let mut clipboard = Clipboard::default();
        clipboard.copied(Copied::Text("hunter2".into()));
        clipboard.uncopied();
        assert!(clipboard.formats().is_empty());
        assert!(clipboard.data(ClipboardFormatId::CF_UNICODETEXT).is_error());
    }

    #[test]
    fn lines_end_as_each_side_writes_them() {
        let mut clipboard = Clipboard::default();
        clipboard.copied(Copied::Text("a\nb\r\nc".into()));
        let sent = clipboard.data(ClipboardFormatId::CF_UNICODETEXT);
        assert_eq!(sent.to_unicode_string().unwrap(), "a\r\nb\r\nc");

        lock(&clipboard.todo)
            .owed
            .push_back(ClipboardFormatId::CF_UNICODETEXT);
        let there = OwnedFormatDataResponse::new_unicode_string("a\r\nb");
        clipboard.backend().on_format_data_response(there);
        let arrived = lock(&clipboard.todo).arrived.take();
        assert!(matches!(arrived, Some(Copied::Text(text)) if text == "a\nb"));
    }
}
