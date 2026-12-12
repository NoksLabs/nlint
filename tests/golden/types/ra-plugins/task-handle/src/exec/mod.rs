pub mod task;
pub use task::Task;
pub fn spawn<F: std::future::Future>(f: F) -> Task<F::Output> { let _ = f; Task(None) }
