fn run(cx: &Cx) {
    exec::spawn(async {});
    let task = exec::spawn(async {});
    exec::spawn(async {}).detach();
    cx.spawn(async {});
    task.await;
}
