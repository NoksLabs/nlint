pub struct Task<T>(pub Option<T>);
impl<T> Task<T> { pub fn detach(self) {} }
/// Another type with the same name, which the rule must not confuse with `exec::Task`.
pub mod other { pub struct Task; pub fn spawn() -> Task { Task } }
