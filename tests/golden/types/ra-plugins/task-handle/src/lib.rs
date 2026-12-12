pub mod exec;

pub async fn run() {
    exec::spawn(async {});
    let kept = exec::spawn(async { 1 });
    exec::spawn(async {}).detach();
    exec::task::other::spawn();
    kept.0;
}
