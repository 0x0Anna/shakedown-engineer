//! Requests on a thread of their own.

use std::future::Future;

use tokio::sync::oneshot;

/// A request on its way. Dropping it stops the request, and its callback is
/// then not called.
#[derive(Debug)]
pub struct Job {
    _stop: oneshot::Sender<()>,
}

/// Run `request` and call `done` on its thread with the result, or with what
/// went wrong as a sentence for the user.
pub fn run<T, F>(request: F, done: impl FnOnce(Result<T, String>) + Send + 'static) -> Job
where
    F: Future<Output = Result<T, String>> + Send + 'static,
{
    let (stop, mut stopped) = oneshot::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let result = match runtime {
            Err(e) => Some(Err(format!("The request could not be started: {e}"))),
            Ok(runtime) => runtime.block_on(async {
                tokio::select! {
                    _ = &mut stopped => None,
                    result = request => Some(result),
                }
            }),
        };
        // It may have been dropped while the answer was read.
        if let (Some(result), Err(oneshot::error::TryRecvError::Empty)) =
            (result, stopped.try_recv())
        {
            done(result);
        }
    });
    Job { _stop: stop }
}
