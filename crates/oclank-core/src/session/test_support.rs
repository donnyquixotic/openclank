//! Dev-only fixtures for cross-crate tests.

/// A finite scripted provider stream for cross-crate ordinary-step tests.
pub fn event_stream(
    events: Vec<crate::provider::StreamEvent>,
) -> crate::provider::BoxStream<
    'static,
    Result<crate::provider::StreamEvent, crate::provider::ProviderError>,
> {
    struct Events(std::vec::IntoIter<crate::provider::StreamEvent>);
    impl futures_core::Stream for Events {
        type Item = Result<crate::provider::StreamEvent, crate::provider::ProviderError>;
        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.get_mut().0.next().map(Ok))
        }
    }
    Box::pin(Events(events.into_iter()))
}
