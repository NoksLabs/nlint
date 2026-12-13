pub mod task;
pub use task::Task;
pub fn spawn<F: std::future::Future>(f: F) -> Task<F::Output> { let _ = f; Task(None) }
/// Types that contain a `Task` without being one: `definition` is null for them.
pub mod pair { pub fn spawn() -> (super::Task<()>, u8) { (super::Task(None), 0) } }
pub mod many { pub fn spawn() -> [super::Task<()>; 1] { [super::Task(None)] } }
pub mod lazy { pub fn spawn() -> impl Fn() -> super::Task<()> { || super::Task(None) } }
