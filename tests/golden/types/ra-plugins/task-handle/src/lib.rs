pub mod exec;

pub async fn run() {
    exec::spawn(async {});
    let kept = exec::spawn(async { 1 });
    exec::spawn(async {}).detach();
    exec::task::other::spawn();
    exec::pair::spawn();
    exec::many::spawn();
    exec::lazy::spawn();
    kept.0;
}
