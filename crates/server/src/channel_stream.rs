//! Shared mpsc-backed [`futures_core::Stream`] for streaming response
//! bodies (download fd chunks and SSE frames build the same channel
//! stream over their producer).

/// Stream items from an mpsc channel: the producer sends
/// `Ok(bytes)` chunks; `E` is the producer's fatal error type
/// (`std::io::Error` for downloads, `Infallible` for SSE).
pub(crate) struct ChannelStream<E> {
    pub(crate) rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, E>>,
}

impl<E> futures_core::Stream for ChannelStream<E> {
    type Item = Result<Vec<u8>, E>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}
