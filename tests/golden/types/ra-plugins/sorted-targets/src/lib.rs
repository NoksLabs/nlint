pub struct Task;
pub mod other {
    pub struct Option;
}

// The crate is named `abc`, so `abc::Task` sorts before `core::option::Option` in the type
// targets of a hover over a name (rust-analyzer sorts those by path).
pub fn sorted(task: Option<Task>, same_name: Option<other::Option>) {
    assert!(task.is_some());
    assert!(same_name.is_some());
    let _ = task.is_some();
}
